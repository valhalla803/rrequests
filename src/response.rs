use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use encoding_rs::Encoding;
use futures_util::future::join_all;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use http::HeaderMap;
use http::header::{CONTENT_TYPE, LOCATION};
use crate::errors::CoreError;
use crate::json::json_bytes_to_py;
use crate::runtime::{ready_asyncio_future, runtime, spawn_asyncio_future};

pub enum BodyState {
    Buffered(Bytes),
    Streaming {
        response: Option<reqwest::Response>,
        leftover: Vec<u8>,
        read_timeout: Option<Duration>,
    },
    Consumed,
}

pub struct ResponseData {
    pub status_code: u16,
    pub reason: &'static str,
    pub url: String,
    pub headers: HeaderMap,
    pub set_cookies: Vec<String>,
    pub elapsed_secs: f64,
    pub history: Vec<Arc<ResponseData>>,
    pub buffered: Option<Bytes>,
    pub stream_body: Option<AsyncMutex<BodyState>>,
    pub from_cache: bool,
}

impl ResponseData {
    pub fn header_pairs(&self) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(self.headers.len());
        for (name, value) in self.headers.iter() {
            let val_str = String::from_utf8_lossy(value.as_bytes()).into_owned();
            out.push((name.as_str().to_owned(), val_str));
        }
        out
    }

    pub fn header_encoding(&self) -> Option<String> {
        let ct = self.headers.get(CONTENT_TYPE)?.to_str().ok()?;

        for part in ct.split(';').skip(1) {
            let trimmed = part.trim();
            if let Some((key, val)) = trimmed.split_once('=')
                && key.trim().eq_ignore_ascii_case("charset")
            {
                let clean = val.trim().trim_matches(|c| c == '"' || c == '\'');
                if !clean.is_empty() {
                    return Some(clean.to_owned());
                }
            }
        }

        if ct.to_ascii_lowercase().starts_with("text/") {
            return Some("ISO-8859-1".to_owned());
        }
        None
    }

    #[inline]
    pub fn try_buffered_bytes(&self) -> Option<Bytes> {
        if let Some(ref b) = self.buffered {
            return Some(b.clone());
        }
        let mutex = self.stream_body.as_ref()?;
        let guard = mutex.try_lock().ok()?;
        match &*guard {
            BodyState::Buffered(b) => Some(b.clone()),
            _ => None,
        }
    }

    pub async fn read_all_bytes(&self) -> Result<Bytes, CoreError> {
        if let Some(ref b) = self.buffered {
            return Ok(b.clone());
        }
        let Some(ref mutex) = self.stream_body else {
            return Ok(Bytes::new());
        };
        let mut guard = mutex.lock().await;
        match &mut *guard {
            BodyState::Buffered(b) => Ok(b.clone()),
            BodyState::Consumed => Err(CoreError::StreamConsumed(
                "The content for this response was already consumed".to_owned(),
            )),
            BodyState::Streaming {
                response,
                leftover,
                read_timeout,
            } => {
                let mut acc = std::mem::take(leftover);
                if let Some(resp) = response.take() {
                    let fut = resp.bytes();
                    let rest = match *read_timeout {
                        Some(dur) => tokio::time::timeout(dur, fut)
                            .await
                            .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                            .map_err(CoreError::from_reqwest)?,
                        None => fut.await.map_err(CoreError::from_reqwest)?,
                    };
                    acc.extend_from_slice(&rest);
                }
                let bytes = Bytes::from(acc);
                *guard = BodyState::Buffered(bytes.clone());
                Ok(bytes)
            }
        }
    }

    pub async fn read_next_chunk(&self, chunk_size: usize) -> Result<Option<Bytes>, CoreError> {
        if let Some(ref b) = self.buffered {
            if b.is_empty() {
                return Ok(None);
            }
            return Ok(Some(b.clone()));
        }
        let Some(ref mutex) = self.stream_body else {
            return Ok(None);
        };
        let target = chunk_size.max(1);
        let mut guard = mutex.lock().await;

        match &mut *guard {
            BodyState::Consumed => Err(CoreError::StreamConsumed(
                "The content for this response was already consumed".to_owned(),
            )),
            BodyState::Buffered(buf) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                Ok(Some(buf.clone()))
            }
            BodyState::Streaming {
                response,
                leftover,
                read_timeout,
            } => {
                while leftover.len() < target {
                    let Some(resp) = response.as_mut() else {
                        break;
                    };
                    let next_fut = resp.chunk();
                    let next = match *read_timeout {
                        Some(dur) => tokio::time::timeout(dur, next_fut)
                            .await
                            .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                            .map_err(CoreError::from_reqwest)?,
                        None => next_fut.await.map_err(CoreError::from_reqwest)?,
                    };
                    match next {
                        Some(chunk) => leftover.extend_from_slice(&chunk),
                        None => {
                            *response = None;
                            break;
                        }
                    }
                }

                if leftover.is_empty() {
                    *guard = BodyState::Consumed;
                    return Ok(None);
                }

                let take = target.min(leftover.len());
                let out: Vec<u8> = leftover.drain(..take).collect();
                Ok(Some(Bytes::from(out)))
            }
        }
    }

    pub async fn close(&self) {
        if let Some(ref mutex) = self.stream_body {
            let mut guard = mutex.lock().await;
            if let BodyState::Streaming { response, .. } = &mut *guard {
                *response = None;
            }
        }
    }
}

pub struct ResponseSlot {
    result: OnceLock<Result<Arc<ResponseData>, CoreError>>,
    notify: Notify,
    abort: Mutex<Option<tokio::task::AbortHandle>>,
}

impl ResponseSlot {
    pub fn ready(result: Result<Arc<ResponseData>, CoreError>) -> Arc<Self> {
        let cell = OnceLock::new();
        let _ = cell.set(result);
        Arc::new(Self {
            result: cell,
            notify: Notify::new(),
            abort: Mutex::new(None),
        })
    }

    pub fn pending() -> Arc<Self> {
        Arc::new(Self {
            result: OnceLock::new(),
            notify: Notify::new(),
            abort: Mutex::new(None),
        })
    }

    pub fn set_abort(&self, handle: tokio::task::AbortHandle) {
        if self.result.get().is_none()
            && let Ok(mut g) = self.abort.lock()
        {
            *g = Some(handle);
        }
    }

    pub fn complete(&self, res: Result<Arc<ResponseData>, CoreError>) {
        let _ = self.result.set(res);
        if let Ok(mut g) = self.abort.lock() {
            *g = None;
        }
        self.notify.notify_waiters();
    }

    #[inline]
    pub fn is_ready(&self) -> bool {
        self.result.get().is_some()
    }

    pub fn abort_if_pending(&self) {
        if self.result.get().is_none()
            && let Ok(mut g) = self.abort.lock()
            && let Some(handle) = g.take()
        {
            handle.abort();
            let _ = self.result.set(Err(CoreError::Request(
                "Background HTTP task cancelled".to_owned(),
            )));
            self.notify.notify_waiters();
        }
    }

    #[inline]
    pub fn result_ref(&self) -> Option<&Result<Arc<ResponseData>, CoreError>> {
        self.result.get()
    }

    #[inline]
    pub fn try_get_ready(&self) -> Option<Result<Arc<ResponseData>, CoreError>> {
        self.result.get().cloned()
    }

    pub async fn wait(&self) -> Result<Arc<ResponseData>, CoreError> {
        loop {
            if let Some(res) = self.result.get() {
                return res.clone();
            }
            let notified = self.notify.notified();
            if let Some(res) = self.result.get() {
                return res.clone();
            }
            notified.await;
        }
    }
}

#[pyclass(name = "NativeResponse")]
pub struct NativeResponse {
    slot: Arc<ResponseSlot>,
}

impl NativeResponse {
    pub fn from_slot(slot: Arc<ResponseSlot>) -> Self {
        Self { slot }
    }

    pub fn from_data(data: Arc<ResponseData>) -> Self {
        Self {
            slot: ResponseSlot::ready(Ok(data)),
        }
    }

    #[inline]
    fn resolve_data(&self, py: Python<'_>) -> PyResult<Arc<ResponseData>> {
        if let Some(res) = self.slot.try_get_ready() {
            return res.map_err(|e| e.into_py_err(py));
        }
        let slot = self.slot.clone();
        let res = py.detach(move || runtime().block_on(slot.wait()));
        res.map_err(|e| e.into_py_err(py))
    }

    pub fn slot(&self) -> Arc<ResponseSlot> {
        self.slot.clone()
    }
}

#[pymethods]
impl NativeResponse {
    #[getter]
    pub fn is_ready(&self) -> bool {
        self.slot.is_ready()
    }

    pub fn resolve(&self, py: Python<'_>) -> PyResult<()> {
        let _ = self.resolve_data(py)?;
        Ok(())
    }

    pub fn resolve_async(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(res) = self.slot.try_get_ready() {
            return ready_asyncio_future(py, res.map(|_| py.None()));
        }
        let slot = self.slot.clone();
        spawn_asyncio_future(
            py,
            async move {
                let _ = slot.wait().await?;
                Ok(())
            },
            |py, ()| Ok(py.None()),
        )
    }

    #[getter]
    pub fn status_code(&self, py: Python<'_>) -> PyResult<u16> {
        Ok(self.resolve_data(py)?.status_code)
    }

    #[getter]
    pub fn reason(&self, py: Python<'_>) -> PyResult<String> {
        Ok(self.resolve_data(py)?.reason.to_owned())
    }

    #[getter]
    pub fn url(&self, py: Python<'_>) -> PyResult<String> {
        Ok(self.resolve_data(py)?.url.clone())
    }

    #[getter]
    pub fn headers(&self, py: Python<'_>) -> PyResult<Vec<(String, String)>> {
        Ok(self.resolve_data(py)?.header_pairs())
    }

    pub fn headers_dict(
        &self,
        py: Python<'_>,
    ) -> PyResult<crate::structures::CaseInsensitiveDict> {
        let data = self.resolve_data(py)?;
        let pairs = data.header_pairs();
        crate::structures::CaseInsensitiveDict::from_string_pairs(py, &pairs)
    }

    #[getter]
    pub fn set_cookies(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        Ok(self.resolve_data(py)?.set_cookies.clone())
    }

    pub fn has_set_cookies(&self, py: Python<'_>) -> PyResult<bool> {
        if let Some(Ok(data)) = self.slot.result_ref() {
            if !data.set_cookies.is_empty() {
                return Ok(true);
            }
            return Ok(data.history.iter().any(|h| !h.set_cookies.is_empty()));
        }
        let data = self.resolve_data(py)?;
        if !data.set_cookies.is_empty() {
            return Ok(true);
        }
        Ok(data.history.iter().any(|h| !h.set_cookies.is_empty()))
    }

    pub fn all_set_cookies(&self, py: Python<'_>) -> PyResult<Vec<(String, Vec<String>)>> {
        let data = self.resolve_data(py)?;
        let mut out = Vec::new();
        for h in &data.history {
            if !h.set_cookies.is_empty() {
                out.push((h.url.clone(), h.set_cookies.clone()));
            }
        }
        if !data.set_cookies.is_empty() {
            out.push((data.url.clone(), data.set_cookies.clone()));
        }
        Ok(out)
    }

    #[getter]
    pub fn ok(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(self.resolve_data(py)?.status_code < 400)
    }

    #[getter]
    pub fn is_redirect(&self, py: Python<'_>) -> PyResult<bool> {
        let data = self.resolve_data(py)?;
        let has_loc = data.headers.contains_key(LOCATION);
        Ok(has_loc && matches!(data.status_code, 301 | 302 | 303 | 307 | 308))
    }

    #[getter]
    pub fn is_permanent_redirect(&self, py: Python<'_>) -> PyResult<bool> {
        let data = self.resolve_data(py)?;
        let has_loc = data.headers.contains_key(LOCATION);
        Ok(has_loc && matches!(data.status_code, 301 | 308))
    }

    #[getter]
    pub fn elapsed_secs(&self, py: Python<'_>) -> PyResult<f64> {
        Ok(self.resolve_data(py)?.elapsed_secs)
    }

    #[getter]
    pub fn history(&self, py: Python<'_>) -> PyResult<Vec<NativeResponse>> {
        let data = self.resolve_data(py)?;
        Ok(data
            .history
            .iter()
            .map(|h| NativeResponse::from_data(h.clone()))
            .collect())
    }

    #[getter]
    pub fn header_encoding(&self, py: Python<'_>) -> PyResult<Option<String>> {
        Ok(self.resolve_data(py)?.header_encoding())
    }

    #[getter]
    pub fn apparent_encoding(&self, py: Python<'_>) -> PyResult<String> {
        let data = self.resolve_data(py)?;
        let detected = py
            .detach(move || {
                runtime().block_on(async move {
                    let bytes = data.read_all_bytes().await?;
                    let mut detector = chardetng::EncodingDetector::new();
                    detector.feed(&bytes, true);
                    let enc = detector.guess(None, true);
                    Ok::<String, CoreError>(enc.name().to_owned())
                })
            })
            .map_err(|e| e.into_py_err(py))?;
        Ok(detected)
    }

    #[getter]
    #[allow(clippy::wrong_self_convention)]
    pub fn from_cache(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(self.resolve_data(py)?.from_cache)
    }

    pub fn is_buffered(&self, py: Python<'_>) -> PyResult<bool> {
        let data = self.resolve_data(py)?;
        if data.buffered.is_some() {
            return Ok(true);
        }
        let Some(ref mutex) = data.stream_body else {
            return Ok(false);
        };
        if let Ok(g) = mutex.try_lock() {
            return Ok(matches!(*g, BodyState::Buffered(_)));
        }
        let data_clone = data.clone();
        let buffered = py.detach(move || {
            runtime().block_on(async move {
                match &data_clone.stream_body {
                    Some(m) => matches!(*m.lock().await, BodyState::Buffered(_)),
                    None => false,
                }
            })
        });
        Ok(buffered)
    }

    pub fn content(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        let data = self.resolve_data(py)?;
        if let Some(bytes) = data.try_buffered_bytes() {
            return Ok(PyBytes::new(py, &bytes).unbind());
        }
        let bytes = py
            .detach(move || runtime().block_on(data.read_all_bytes()))
            .map_err(|e| e.into_py_err(py))?;
        Ok(PyBytes::new(py, &bytes).unbind())
    }

    pub fn aread(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let slot = self.slot.clone();
        spawn_asyncio_future(
            py,
            async move {
                let data = slot.wait().await?;
                data.read_all_bytes().await
            },
            |py, bytes| Ok(PyBytes::new(py, &bytes).into_any().unbind()),
        )
    }

    #[pyo3(signature = (encoding = None))]
    pub fn text(&self, py: Python<'_>, encoding: Option<&str>) -> PyResult<String> {
        let data = self.resolve_data(py)?;
        if let Some(bytes) = data.try_buffered_bytes() {
            let enc_name = encoding
                .map(str::to_owned)
                .or_else(|| data.header_encoding())
                .unwrap_or_else(|| "utf-8".to_owned());
            return Ok(decode_bytes(&bytes, &enc_name));
        }
        let override_enc = encoding.map(|s| s.to_owned());
        let decoded = py
            .detach(move || {
                runtime().block_on(async move {
                    let bytes = data.read_all_bytes().await?;
                    let enc_name = override_enc
                        .or_else(|| data.header_encoding())
                        .unwrap_or_else(|| "utf-8".to_owned());
                    Ok::<String, CoreError>(decode_bytes(&bytes, &enc_name))
                })
            })
            .map_err(|e| e.into_py_err(py))?;
        Ok(decoded)
    }

    #[pyo3(signature = (encoding = None))]
    pub fn atext(&self, py: Python<'_>, encoding: Option<&str>) -> PyResult<Py<PyAny>> {
        let slot = self.slot.clone();
        let override_enc = encoding.map(|s| s.to_owned());
        spawn_asyncio_future(
            py,
            async move {
                let data = slot.wait().await?;
                let bytes = data.read_all_bytes().await?;
                let enc_name = override_enc
                    .or_else(|| data.header_encoding())
                    .unwrap_or_else(|| "utf-8".to_owned());
                Ok(decode_bytes(&bytes, &enc_name))
            },
            |py, text| Ok(text.into_pyobject(py)?.into_any().unbind()),
        )
    }

    pub fn json(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let data = self.resolve_data(py)?;
        if let Some(bytes) = data.try_buffered_bytes() {
            return json_bytes_to_py(py, &bytes);
        }
        let bytes = py
            .detach(move || runtime().block_on(data.read_all_bytes()))
            .map_err(|e| e.into_py_err(py))?;
        json_bytes_to_py(py, &bytes)
    }

    pub fn ajson(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let slot = self.slot.clone();
        spawn_asyncio_future(
            py,
            async move {
                let data = slot.wait().await?;
                data.read_all_bytes().await
            },
            |py, bytes| json_bytes_to_py(py, &bytes),
        )
    }

    #[pyo3(signature = (chunk_size = 8192))]
    pub fn next_chunk(&self, py: Python<'_>, chunk_size: usize) -> PyResult<Option<Py<PyBytes>>> {
        let data = self.resolve_data(py)?;
        let chunk = py
            .detach(move || runtime().block_on(data.read_next_chunk(chunk_size)))
            .map_err(|e| e.into_py_err(py))?;
        Ok(chunk.map(|b| PyBytes::new(py, &b).unbind()))
    }

    #[pyo3(signature = (chunk_size = 8192))]
    pub fn anext_chunk(&self, py: Python<'_>, chunk_size: usize) -> PyResult<Py<PyAny>> {
        let slot = self.slot.clone();
        spawn_asyncio_future(
            py,
            async move {
                let data = slot.wait().await?;
                data.read_next_chunk(chunk_size).await
            },
            |py, chunk| match chunk {
                Some(b) => Ok(PyBytes::new(py, &b).into_any().unbind()),
                None => Ok(py.None()),
            },
        )
    }

    pub fn close(&self, py: Python<'_>) -> PyResult<()> {
        if !self.slot.is_ready() {
            self.slot.abort_if_pending();
            return Ok(());
        }
        if let Ok(data) = self.resolve_data(py) {
            py.detach(move || {
                runtime().block_on(data.close());
            });
        }
        Ok(())
    }
}

fn decode_bytes(bytes: &[u8], encoding_name: &str) -> String {
    if let Some(enc) = Encoding::for_label(encoding_name.as_bytes()) {
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Waits in parallel for a list of `NativeResponse` objects to complete in Rust,
/// releasing the Python GIL while waiting.
#[pyfunction]
#[pyo3(signature = (responses, timeout = None))]
pub fn wait_responses(
    py: Python<'_>,
    responses: Vec<PyRef<'_, NativeResponse>>,
    timeout: Option<f64>,
) -> PyResult<()> {
    let slots: Vec<Arc<ResponseSlot>> = responses.iter().map(|r| r.slot()).collect();
    let timeout_dur = match timeout {
        Some(secs) => {
            if !secs.is_finite() || secs < 0.0 {
                return Err(pyo3::exceptions::PyValueError::new_err(
                    "timeout must be a non-negative finite number",
                ));
            }
            Some(Duration::from_secs_f64(secs))
        }
        None => None,
    };

    let outcome: Result<(), CoreError> = py.detach(move || {
        runtime().block_on(async move {
            let all = async {
                let futs = slots.iter().map(|s| s.wait());
                let results = join_all(futs).await;
                for res in results {
                    res?;
                }
                Ok::<(), CoreError>(())
            };

            match timeout_dur {
                Some(dur) => tokio::time::timeout(dur, all)
                    .await
                    .map_err(|_| CoreError::Timeout("Timed out waiting for responses".to_owned()))?,
                None => all.await,
            }
        })
    });

    outcome.map_err(|e| e.into_py_err(py))
}

/// Resolves a batch of `Response` objects in a single Tokio task + single `asyncio.Future`,
/// eliminating per-response coroutine/Future/GIL-acquisition overhead in `rrequests.gather()`.
#[pyfunction]
pub fn gather_responses_async(
    py: Python<'_>,
    responses: Vec<Py<crate::models::Response>>,
) -> PyResult<Py<PyAny>> {
    let mut pending_slots: Vec<Arc<ResponseSlot>> = Vec::new();
    for r in &responses {
        let rb = r.bind(py).borrow();
        if let Some(ref native) = rb._native {
            let slot = native.bind(py).borrow().slot();
            if !slot.is_ready() {
                pending_slots.push(slot);
            }
        }
    }

    if pending_slots.is_empty() {
        for r in &responses {
            crate::models::Response::ensure_resolved_sync_pub(r.bind(py), py, true)?;
        }
        let py_list = pyo3::types::PyList::new(py, responses)?.into_any().unbind();
        return ready_asyncio_future(py, Ok(py_list));
    }

    spawn_asyncio_future(
        py,
        async move {
            let results = join_all(pending_slots.iter().map(|s| s.wait())).await;
            for res in results {
                res?;
            }
            Ok(())
        },
        move |py, ()| {
            for r in &responses {
                crate::models::Response::ensure_resolved_sync_pub(r.bind(py), py, true)?;
            }
            Ok(pyo3::types::PyList::new(py, responses)?.into_any().unbind())
        },
    )
}
