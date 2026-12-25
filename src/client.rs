use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::stream::{self, StreamExt};
use http::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, COOKIE, ETAG, IF_MODIFIED_SINCE,
    IF_NONE_MATCH, LAST_MODIFIED, LOCATION, RANGE, RETRY_AFTER, SET_COOKIE,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyString, PyTuple};
use reqwest::multipart::{Form as MultipartForm, Part as MultipartPart};
use reqwest::{Body, Certificate, Client, Identity, Proxy, redirect::Policy as RedirectPolicy};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::errors::CoreError;
use crate::json::py_to_json_bytes;
use crate::request::{
    ClientCert, MultipartField, MultipartValue, ProxyConfig, RequestBody, RequestSpec, RetryPolicy,
    VerifyMode, parse_and_validate_url, parse_method,
};
use crate::response::{BodyState, NativeResponse, ResponseData, ResponseSlot};
use crate::runtime::{concurrency_semaphore, ready_asyncio_future, runtime, spawn_asyncio_future};

const UPLOAD_CHUNK_SIZE: usize = 65_536;
const MAX_CACHE_ENTRIES: usize = 2048;

#[derive(Clone)]
struct CacheEntry {
    data: Arc<ResponseData>,
    expires_at: Instant,
    etag: Option<HeaderValue>,
    last_modified: Option<HeaderValue>,
}

type ResponseCache = Arc<RwLock<HashMap<(Method, String), CacheEntry>>>;

#[pyclass(name = "DownloadResult", module = "rrequests._core")]
pub struct DownloadResult {
    #[pyo3(get)]
    pub path: String,
    #[pyo3(get)]
    pub url: String,
    #[pyo3(get)]
    pub status_code: u16,
    #[pyo3(get)]
    pub bytes_written: u64,
    #[pyo3(get)]
    pub total_bytes: Option<u64>,
    #[pyo3(get)]
    pub resumed: bool,
    #[pyo3(get)]
    pub elapsed: f64,
}

#[pymethods]
impl DownloadResult {
    fn __repr__(&self) -> String {
        format!(
            "<DownloadResult [{}] {} bytes -> {:?}{}>",
            self.status_code,
            self.bytes_written,
            self.path,
            if self.resumed { " (resumed)" } else { "" }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ClientKey {
    verify: VerifyMode,
    proxies: ProxyConfig,
    cert: Option<ClientCert>,
    connect_timeout_us: Option<u64>,
}

#[pyclass(name = "NativeClient")]
pub struct NativeClient {
    default_client: Client,
    clients: Arc<RwLock<HashMap<ClientKey, Client>>>,
    cache: ResponseCache,
}

#[pymethods]
impl NativeClient {
    #[new]
    pub fn new(py: Python<'_>) -> PyResult<Self> {
        let default_client = build_client(&ClientKey {
            verify: VerifyMode::Default,
            proxies: ProxyConfig::default(),
            cert: None,
            connect_timeout_us: None,
        })
        .map_err(|e| e.into_py_err(py))?;

        Ok(Self {
            default_client,
            clients: Arc::new(RwLock::new(HashMap::new())),
            cache: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    pub fn clear_cache(&self) {
        if let Ok(mut map) = self.cache.write() {
            map.clear();
        }
    }

    #[pyo3(signature = (
        method,
        url,
        headers = None,
        body_bytes = None,
        form_fields = None,
        json_obj = None,
        multipart_fields = None,
        stream_body = None,
        connect_timeout = None,
        read_timeout = None,
        allow_redirects = true,
        max_redirects = 30,
        stream = false,
        verify = None,
        proxies = None,
        cert = None,
        retry_policy = None,
        auto_async = false,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &self,
        py: Python<'_>,
        method: &str,
        url: &str,
        headers: Option<Vec<(String, String)>>,
        body_bytes: Option<Vec<u8>>,
        form_fields: Option<Vec<(String, String)>>,
        json_obj: Option<&Bound<'_, PyAny>>,
        multipart_fields: Option<&Bound<'_, PyList>>,
        stream_body: Option<&Bound<'_, PyAny>>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        stream: bool,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        auto_async: bool,
    ) -> PyResult<NativeResponse> {
        let parsed_method = parse_method(method).map_err(|e| e.into_py_err(py))?;
        let parsed_url = parse_and_validate_url(url).map_err(|e| e.into_py_err(py))?;

        let body = if let Some(mf) = multipart_fields {
            RequestBody::Multipart(extract_multipart_fields(mf)?)
        } else if let Some(j) = json_obj {
            RequestBody::Json(Bytes::from(py_to_json_bytes(j)?))
        } else if let Some(form) = form_fields {
            RequestBody::Form(form)
        } else if let Some(sb) = stream_body {
            RequestBody::Stream(Arc::new(Mutex::new(Some(sb.clone().unbind()))))
        } else if let Some(raw) = body_bytes {
            RequestBody::Raw(Bytes::from(raw))
        } else {
            RequestBody::Empty
        };

        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;

        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let key = ClientKey {
            verify: verify_mode,
            proxies: proxy_cfg,
            cert: client_cert,
            connect_timeout_us: connect_dur.map(|d| d.as_micros().min(u64::MAX as u128) as u64),
        };

        let client = self
            .get_or_build_client(&key)
            .map_err(|e| e.into_py_err(py))?;

        let mut header_map = HeaderMap::new();
        for (name, value) in headers.unwrap_or_default() {
            let h_name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
                CoreError::InvalidHeader(format!("Invalid header name '{name}': {e}"))
                    .into_py_err(py)
            })?;
            let h_val = HeaderValue::from_str(&value).map_err(|e| {
                CoreError::InvalidHeader(format!("Invalid header value for '{name}': {e}"))
                    .into_py_err(py)
            })?;
            header_map.append(h_name, h_val);
        }

        let spec = RequestSpec {
            method: parsed_method,
            url: parsed_url,
            headers: header_map,
            body,
            read_timeout: read_dur,
            allow_redirects,
            max_redirects,
            stream,
            retry,
        };

        if auto_async {
            let slot = ResponseSlot::pending();
            let slot_bg = slot.clone();
            let handle = runtime().spawn(async move {
                let res = execute_request(client, spec).await;
                slot_bg.complete(res);
            });
            slot.set_abort(handle.abort_handle());
            return Ok(NativeResponse::from_slot(slot));
        }

        let res = py.detach(move || runtime().block_on(execute_request(client, spec)));
        let data = res.map_err(|e| e.into_py_err(py))?;
        Ok(NativeResponse::from_data(data))
    }

    #[pyo3(signature = (
        method,
        url,
        session_headers = None,
        request_headers = None,
        session_params = None,
        request_params = None,
        data = None,
        json_obj = None,
        multipart_fields = None,
        auth_pair = None,
        cookie_header = None,
        connect_timeout = None,
        read_timeout = None,
        allow_redirects = true,
        max_redirects = 30,
        stream = false,
        verify = None,
        proxies = None,
        cert = None,
        retry_policy = None,
        auto_async = false,
        cache_ttl = None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn request_fast(
        &self,
        py: Python<'_>,
        method: &str,
        url: &str,
        session_headers: Option<&Bound<'_, crate::structures::CaseInsensitiveDict>>,
        request_headers: Option<&Bound<'_, PyAny>>,
        session_params: Option<&Bound<'_, PyAny>>,
        request_params: Option<&Bound<'_, PyAny>>,
        data: Option<&Bound<'_, PyAny>>,
        json_obj: Option<&Bound<'_, PyAny>>,
        multipart_fields: Option<&Bound<'_, PyList>>,
        auth_pair: Option<(String, String)>,
        cookie_header: Option<String>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        stream: bool,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        auto_async: bool,
        cache_ttl: Option<f64>,
    ) -> PyResult<NativeResponse> {
        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;

        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let mut spec = crate::fast_path::build_fast_request_spec(
            py,
            method,
            url,
            session_headers,
            request_headers,
            session_params,
            request_params,
            data,
            json_obj,
            multipart_fields,
            auth_pair,
            cookie_header,
            read_dur,
            allow_redirects,
            max_redirects,
            stream,
            retry,
        )?;

        let ttl_dur = cache_ttl.filter(|&t| t.is_finite() && t > 0.0).map(Duration::from_secs_f64);
        let cacheable_req = ttl_dur.is_some()
            && !stream
            && matches!(spec.method, Method::GET | Method::HEAD);

        let mut cache_ctx = None;
        if cacheable_req {
            let ttl = ttl_dur.unwrap();
            let cache_key = (spec.method.clone(), spec.url.as_str().to_owned());
            let stale_entry = {
                let guard = self.cache.read().expect("cache lock poisoned");
                if let Some(entry) = guard.get(&cache_key) {
                    if Instant::now() < entry.expires_at {
                        return Ok(NativeResponse::from_data(entry.data.clone()));
                    }
                    Some(entry.clone())
                } else {
                    None
                }
            };
            if let Some(ref stale) = stale_entry {
                if let Some(ref etag) = stale.etag
                    && !spec.headers.contains_key(IF_NONE_MATCH)
                {
                    spec.headers.insert(IF_NONE_MATCH, etag.clone());
                }
                if let Some(ref lm) = stale.last_modified
                    && !spec.headers.contains_key(IF_MODIFIED_SINCE)
                {
                    spec.headers.insert(IF_MODIFIED_SINCE, lm.clone());
                }
            }
            cache_ctx = Some((self.cache.clone(), cache_key, ttl, stale_entry));
        }

        let client = self.select_client(py, verify_mode, proxy_cfg, client_cert, connect_dur)?;

        if auto_async {
            let slot = ResponseSlot::pending();
            let slot_bg = slot.clone();
            let handle = runtime().spawn(async move {
                let res = match cache_ctx {
                    Some((cache, key, ttl, stale)) => {
                        execute_request_cached(client, spec, cache, key, ttl, stale).await
                    }
                    None => execute_request(client, spec).await,
                };
                slot_bg.complete(res);
            });
            slot.set_abort(handle.abort_handle());
            return Ok(NativeResponse::from_slot(slot));
        }

        let res = py.detach(move || {
            runtime().block_on(async move {
                match cache_ctx {
                    Some((cache, key, ttl, stale)) => {
                        execute_request_cached(client, spec, cache, key, ttl, stale).await
                    }
                    None => execute_request(client, spec).await,
                }
            })
        });
        let data = res.map_err(|e| e.into_py_err(py))?;
        Ok(NativeResponse::from_data(data))
    }

    pub fn close(&self) {
        if let Ok(mut map) = self.clients.write() {
            map.clear();
        }
        if let Ok(mut map) = self.cache.write() {
            map.clear();
        }
    }
}

impl NativeClient {
    fn select_client(
        &self,
        py: Python<'_>,
        verify_mode: VerifyMode,
        proxy_cfg: ProxyConfig,
        client_cert: Option<ClientCert>,
        connect_dur: Option<Duration>,
    ) -> PyResult<Client> {
        if verify_mode == VerifyMode::Default
            && proxy_cfg.is_empty()
            && client_cert.is_none()
            && connect_dur.is_none()
        {
            return Ok(self.default_client.clone());
        }
        let key = ClientKey {
            verify: verify_mode,
            proxies: proxy_cfg,
            cert: client_cert,
            connect_timeout_us: connect_dur.map(|d| d.as_micros().min(u64::MAX as u128) as u64),
        };
        self.get_or_build_client(&key)
            .map_err(|e| e.into_py_err(py))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_sync(
        &self,
        py: Python<'_>,
        url: &str,
        path: String,
        resume: bool,
        session_headers: Option<&Bound<'_, crate::structures::CaseInsensitiveDict>>,
        request_headers: Option<&Bound<'_, PyAny>>,
        session_params: Option<&Bound<'_, PyAny>>,
        request_params: Option<&Bound<'_, PyAny>>,
        auth_pair: Option<(String, String)>,
        cookie_header: Option<String>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        on_progress: Option<Py<PyAny>>,
    ) -> PyResult<DownloadResult> {
        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;
        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let spec = crate::fast_path::build_fast_request_spec(
            py,
            "GET",
            url,
            session_headers,
            request_headers,
            session_params,
            request_params,
            None,
            None,
            None,
            auth_pair,
            cookie_header,
            read_dur,
            allow_redirects,
            max_redirects,
            true,
            retry,
        )?;
        let client = self.select_client(py, verify_mode, proxy_cfg, client_cert, connect_dur)?;

        let res = py.detach(move || {
            runtime().block_on(execute_download(client, spec, path, resume, on_progress))
        });
        res.map_err(|e| e.into_py_err(py))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_async(
        &self,
        py: Python<'_>,
        url: &str,
        path: String,
        resume: bool,
        session_headers: Option<&Bound<'_, crate::structures::CaseInsensitiveDict>>,
        request_headers: Option<&Bound<'_, PyAny>>,
        session_params: Option<&Bound<'_, PyAny>>,
        request_params: Option<&Bound<'_, PyAny>>,
        auth_pair: Option<(String, String)>,
        cookie_header: Option<String>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        on_progress: Option<Py<PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;
        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let spec = crate::fast_path::build_fast_request_spec(
            py,
            "GET",
            url,
            session_headers,
            request_headers,
            session_params,
            request_params,
            None,
            None,
            None,
            auth_pair,
            cookie_header,
            read_dur,
            allow_redirects,
            max_redirects,
            true,
            retry,
        )?;
        let client = self.select_client(py, verify_mode, proxy_cfg, client_cert, connect_dur)?;

        spawn_asyncio_future(
            py,
            execute_download(client, spec, path, resume, on_progress),
            |py, result| Ok(Py::new(py, result)?.into_any()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn batch_fast_sync(
        &self,
        py: Python<'_>,
        method: &str,
        urls: &[String],
        session_headers: Option<&Bound<'_, crate::structures::CaseInsensitiveDict>>,
        request_headers: Option<&Bound<'_, PyAny>>,
        session_params: Option<&Bound<'_, PyAny>>,
        request_params: Option<&Bound<'_, PyAny>>,
        auth_pair: Option<(String, String)>,
        cookie_header: Option<String>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        concurrency: Option<usize>,
        cache_ttl: Option<f64>,
        return_exceptions: bool,
    ) -> PyResult<Vec<Result<NativeResponse, CoreError>>> {
        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;
        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let client = self.select_client(py, verify_mode, proxy_cfg, client_cert, connect_dur)?;
        let mut specs = Vec::with_capacity(urls.len());
        for url in urls {
            let spec = crate::fast_path::build_fast_request_spec(
                py,
                method,
                url,
                session_headers,
                request_headers,
                session_params,
                request_params,
                None,
                None,
                None,
                auth_pair.clone(),
                cookie_header.clone(),
                read_dur,
                allow_redirects,
                max_redirects,
                false,
                retry.clone(),
            )?;
            specs.push(spec);
        }

        let limit = concurrency.unwrap_or_else(crate::runtime::get_max_concurrency).max(1);
        let ttl_dur = cache_ttl.filter(|&t| t.is_finite() && t > 0.0).map(Duration::from_secs_f64);
        let cache = self.cache.clone();

        let results = py.detach(move || {
            runtime().block_on(execute_batch(client, specs, limit, cache, ttl_dur))
        });

        let mut out = Vec::with_capacity(results.len());
        for res in results {
            match res {
                Ok(data) => out.push(Ok(NativeResponse::from_data(data))),
                Err(e) => {
                    if return_exceptions {
                        out.push(Err(e));
                    } else {
                        return Err(e.into_py_err(py));
                    }
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn batch_fast_async(
        &self,
        py: Python<'_>,
        session_py: Py<PyAny>,
        method: &str,
        urls: Vec<String>,
        session_headers: Option<&Bound<'_, crate::structures::CaseInsensitiveDict>>,
        request_headers: Option<&Bound<'_, PyAny>>,
        session_params: Option<&Bound<'_, PyAny>>,
        request_params: Option<&Bound<'_, PyAny>>,
        auth_pair: Option<(String, String)>,
        cookie_header: Option<String>,
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        retry_policy: Option<&Bound<'_, PyDict>>,
        concurrency: Option<usize>,
        cache_ttl: Option<f64>,
        return_exceptions: bool,
    ) -> PyResult<Py<PyAny>> {
        if urls.is_empty() {
            let empty = PyList::empty(py).into_any().unbind();
            return ready_asyncio_future(py, Ok(empty));
        }

        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;
        let retry = extract_retry_policy(retry_policy)?;
        let connect_dur = validate_opt_timeout(connect_timeout)?;
        let read_dur = validate_opt_timeout(read_timeout)?;

        let client = self.select_client(py, verify_mode, proxy_cfg, client_cert, connect_dur)?;
        let mut specs = Vec::with_capacity(urls.len());
        for url in &urls {
            let spec = crate::fast_path::build_fast_request_spec(
                py,
                method,
                url,
                session_headers,
                request_headers,
                session_params,
                request_params,
                None,
                None,
                None,
                auth_pair.clone(),
                cookie_header.clone(),
                read_dur,
                allow_redirects,
                max_redirects,
                false,
                retry.clone(),
            )?;
            specs.push(spec);
        }

        let limit = concurrency.unwrap_or_else(crate::runtime::get_max_concurrency).max(1);
        let ttl_dur = cache_ttl.filter(|&t| t.is_finite() && t > 0.0).map(Duration::from_secs_f64);
        let cache = self.cache.clone();
        let method_upper = method.to_ascii_uppercase();

        spawn_asyncio_future(
            py,
            async move {
                let results = execute_batch(client, specs, limit, cache, ttl_dur).await;
                Ok(results)
            },
            move |py, results| {
                let mut py_items: Vec<Py<PyAny>> = Vec::with_capacity(results.len());
                for (res, url) in results.into_iter().zip(urls) {
                    match res {
                        Ok(data) => {
                            let native_py = Py::new(py, NativeResponse::from_data(data))?;
                            let resp = crate::models::Response::from_fast(
                                native_py.clone_ref(py),
                                Some(session_py.clone_ref(py)),
                                method_upper.clone(),
                                url,
                                true,
                            );
                            if native_py.bind(py).borrow().has_set_cookies(py)? {
                                resp.sync_session_cookies_inner(py)?;
                            }
                            py_items.push(Py::new(py, resp)?.into_any());
                        }
                        Err(e) => {
                            if return_exceptions {
                                let py_err = e.into_py_err(py);
                                py_items.push(py_err.into_value(py).into_any());
                            } else {
                                return Err(e.into_py_err(py));
                            }
                        }
                    }
                }
                Ok(PyList::new(py, py_items)?.into_any().unbind())
            },
        )
    }

    fn get_or_build_client(&self, key: &ClientKey) -> Result<Client, CoreError> {
        if key.verify == VerifyMode::Default
            && key.proxies.is_empty()
            && key.cert.is_none()
            && key.connect_timeout_us.is_none()
        {
            return Ok(self.default_client.clone());
        }

        if let Some(existing) = self
            .clients
            .read()
            .expect("client cache lock poisoned")
            .get(key)
        {
            return Ok(existing.clone());
        }

        let built = build_client(key)?;
        self.clients
            .write()
            .expect("client cache lock poisoned")
            .insert(key.clone(), built.clone());
        Ok(built)
    }
}

fn build_client(key: &ClientKey) -> Result<Client, CoreError> {
    let mut builder = Client::builder()
        .redirect(RedirectPolicy::none())
        .tcp_nodelay(true)
        .pool_max_idle_per_host(128);

    if let Some(us) = key.connect_timeout_us {
        builder = builder.connect_timeout(Duration::from_micros(us));
    }

    match &key.verify {
        VerifyMode::Default => {}
        VerifyMode::Insecure => {
            builder = builder.danger_accept_invalid_certs(true);
        }
        VerifyMode::CaBundle(path) => {
            let pem = fs::read(path)
                .map_err(|e| CoreError::Ssl(format!("Failed to read CA bundle '{path}': {e}")))?;
            let certs = Certificate::from_pem_bundle(&pem)
                .map_err(|e| CoreError::Ssl(format!("Invalid CA bundle '{path}': {e}")))?;
            for cert in certs {
                builder = builder.add_root_certificate(cert);
            }
        }
    }

    if let Some(all) = &key.proxies.all {
        let proxy = Proxy::all(all)
            .map_err(|e| CoreError::InvalidProxyUrl(format!("Invalid proxy URL '{all}': {e}")))?;
        builder = builder.proxy(proxy);
    } else {
        if let Some(http_p) = &key.proxies.http {
            let proxy = Proxy::http(http_p).map_err(|e| {
                CoreError::InvalidProxyUrl(format!("Invalid HTTP proxy URL '{http_p}': {e}"))
            })?;
            builder = builder.proxy(proxy);
        }
        if let Some(https_p) = &key.proxies.https {
            let proxy = Proxy::https(https_p).map_err(|e| {
                CoreError::InvalidProxyUrl(format!("Invalid HTTPS proxy URL '{https_p}': {e}"))
            })?;
            builder = builder.proxy(proxy);
        }
    }

    if let Some(cert) = &key.cert {
        let pem_bytes = match cert {
            ClientCert::SinglePem(path) => fs::read(path)
                .map_err(|e| CoreError::Ssl(format!("Failed to read client cert '{path}': {e}")))?,
            ClientCert::CertAndKey(cert_path, key_path) => {
                let mut combined = fs::read(cert_path).map_err(|e| {
                    CoreError::Ssl(format!("Failed to read client cert '{cert_path}': {e}"))
                })?;
                if !combined.ends_with(b"\n") {
                    combined.push(b'\n');
                }
                let key_bytes = fs::read(key_path).map_err(|e| {
                    CoreError::Ssl(format!("Failed to read client key '{key_path}': {e}"))
                })?;
                combined.extend_from_slice(&key_bytes);
                combined
            }
        };
        let identity = Identity::from_pem(&pem_bytes)
            .map_err(|e| CoreError::Ssl(format!("Invalid client certificate/key PEM: {e}")))?;
        builder = builder.identity(identity);
    }

    builder.build().map_err(CoreError::from_reqwest)
}

async fn send_with_retries(
    client: &Client,
    spec: &RequestSpec,
    hop_cookies: &[(String, String)],
) -> Result<(reqwest::Response, f64), CoreError> {
    let policy = spec.retry.as_ref();
    let mut attempts: usize = 0;
    let mut connect_attempts: usize = 0;
    let mut read_attempts: usize = 0;
    let mut status_attempts: usize = 0;

    loop {
        let started = Instant::now();
        let req_builder = build_reqwest_request(client, spec, hop_cookies)?;
        let send_fut = req_builder.send();

        let send_result: Result<reqwest::Response, CoreError> = match spec.read_timeout {
            Some(dur) => match tokio::time::timeout(dur, send_fut).await {
                Ok(inner) => inner.map_err(CoreError::from_reqwest),
                Err(_) => Err(CoreError::ReadTimeout("Request timed out".to_owned())),
            },
            None => send_fut.await.map_err(CoreError::from_reqwest),
        };

        let Some(p) = policy else {
            let resp = send_result?;
            return Ok((resp, started.elapsed().as_secs_f64()));
        };

        match send_result {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let should_retry_status =
                    p.status_forcelist.contains(&code) && p.method_allowed(&spec.method);

                if !should_retry_status {
                    return Ok((resp, started.elapsed().as_secs_f64()));
                }

                let status_cap = p.status.unwrap_or(p.total);
                if attempts >= p.total || status_attempts >= status_cap || spec.body.is_stream() {
                    if p.raise_on_status {
                        return Err(CoreError::Retry(format!(
                            "Max retries exceeded with url: {} (too many {} error responses)",
                            spec.url, code
                        )));
                    }
                    return Ok((resp, started.elapsed().as_secs_f64()));
                }

                let delay = retry_after_delay(&resp, p).unwrap_or_else(|| p.backoff_delay(attempts + 1));
                drop(resp);
                attempts += 1;
                status_attempts += 1;
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }
            Err(err) => {
                if spec.body.is_stream() || !p.method_allowed(&spec.method) {
                    return Err(err);
                }

                let is_connect_err = matches!(
                    err,
                    CoreError::Connection(_) | CoreError::ConnectTimeout(_) | CoreError::Proxy(_)
                );
                let is_read_err = matches!(err, CoreError::ReadTimeout(_) | CoreError::Timeout(_));

                let allowed = if is_connect_err {
                    let cap = p.connect.unwrap_or(p.total);
                    connect_attempts < cap
                } else if is_read_err {
                    let cap = p.read.unwrap_or(p.total);
                    read_attempts < cap
                } else {
                    false
                };

                if !allowed || attempts >= p.total {
                    return Err(err);
                }

                if is_connect_err {
                    connect_attempts += 1;
                } else {
                    read_attempts += 1;
                }
                attempts += 1;

                let delay = p.backoff_delay(attempts);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }
}

fn retry_after_delay(resp: &reqwest::Response, policy: &RetryPolicy) -> Option<Duration> {
    if !policy.respect_retry_after_header {
        return None;
    }
    let val = resp.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = val.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return Some(Duration::from_secs_f64(secs.min(policy.backoff_max)));
    }
    None
}

async fn execute_request_cached(
    client: Client,
    spec: RequestSpec,
    cache: ResponseCache,
    key: (Method, String),
    ttl: Duration,
    stale: Option<CacheEntry>,
) -> Result<Arc<ResponseData>, CoreError> {
    let data = execute_request(client, spec).await?;

    if data.status_code == 304
        && let Some(mut entry) = stale
    {
        entry.expires_at = Instant::now() + ttl;
        if let Some(etag) = data.headers.get(ETAG) {
            entry.etag = Some(etag.clone());
        }
        if let Some(lm) = data.headers.get(LAST_MODIFIED) {
            entry.last_modified = Some(lm.clone());
        }
        let cached = entry.data.clone();
        if let Ok(mut map) = cache.write() {
            map.insert(key, entry);
        }
        return Ok(cached);
    }

    if matches!(data.status_code, 200 | 203 | 204 | 206 | 300 | 301 | 404 | 410)
        && let Some(ref buffered) = data.buffered
    {
        let cached_data = Arc::new(ResponseData {
            status_code: data.status_code,
            reason: data.reason,
            url: data.url.clone(),
            headers: data.headers.clone(),
            set_cookies: data.set_cookies.clone(),
            elapsed_secs: 0.0,
            history: data.history.clone(),
            buffered: Some(buffered.clone()),
            stream_body: None,
            from_cache: true,
        });
        let entry = CacheEntry {
            data: cached_data,
            expires_at: Instant::now() + ttl,
            etag: data.headers.get(ETAG).cloned(),
            last_modified: data.headers.get(LAST_MODIFIED).cloned(),
        };
        if let Ok(mut map) = cache.write() {
            if map.len() >= MAX_CACHE_ENTRIES {
                let now = Instant::now();
                map.retain(|_, v| v.expires_at > now);
                if map.len() >= MAX_CACHE_ENTRIES {
                    map.clear();
                }
            }
            map.insert(key, entry);
        }
    }

    Ok(data)
}

async fn execute_batch(
    client: Client,
    specs: Vec<RequestSpec>,
    concurrency: usize,
    cache: ResponseCache,
    ttl_dur: Option<Duration>,
) -> Vec<Result<Arc<ResponseData>, CoreError>> {
    let total = specs.len();
    let mut results: Vec<Option<Result<Arc<ResponseData>, CoreError>>> =
        (0..total).map(|_| None).collect();

    let mut futs = stream::iter(specs.into_iter().enumerate().map(|(idx, mut spec)| {
        let client = client.clone();
        let cache = cache.clone();
        async move {
            if let Some(ttl) = ttl_dur
                && matches!(spec.method, Method::GET | Method::HEAD)
            {
                let key = (spec.method.clone(), spec.url.as_str().to_owned());
                let stale = {
                    let guard = cache.read().expect("cache lock poisoned");
                    if let Some(entry) = guard.get(&key) {
                        if Instant::now() < entry.expires_at {
                            return (idx, Ok(entry.data.clone()));
                        }
                        Some(entry.clone())
                    } else {
                        None
                    }
                };
                if let Some(ref s) = stale {
                    if let Some(ref etag) = s.etag
                        && !spec.headers.contains_key(IF_NONE_MATCH)
                    {
                        spec.headers.insert(IF_NONE_MATCH, etag.clone());
                    }
                    if let Some(ref lm) = s.last_modified
                        && !spec.headers.contains_key(IF_MODIFIED_SINCE)
                    {
                        spec.headers.insert(IF_MODIFIED_SINCE, lm.clone());
                    }
                }
                let res = execute_request_cached(client, spec, cache, key, ttl, stale).await;
                return (idx, res);
            }
            let res = execute_request(client, spec).await;
            (idx, res)
        }
    }))
    .buffer_unordered(concurrency);

    while let Some((idx, res)) = futs.next().await {
        results[idx] = Some(res);
    }

    results
        .into_iter()
        .map(|opt| opt.unwrap_or_else(|| Err(CoreError::Request("Batch task dropped".to_owned()))))
        .collect()
}

async fn execute_download(
    client: Client,
    mut spec: RequestSpec,
    path: String,
    resume: bool,
    on_progress: Option<Py<PyAny>>,
) -> Result<DownloadResult, CoreError> {
    let started = Instant::now();
    let existing_size: u64 = if resume {
        tokio::fs::metadata(&path)
            .await
            .map(|m| m.len())
            .unwrap_or(0)
    } else {
        0
    };

    if resume && existing_size > 0 && !spec.headers.contains_key(RANGE) {
        let range_val = HeaderValue::from_str(&format!("bytes={existing_size}-"))
            .map_err(|e| CoreError::InvalidHeader(e.to_string()))?;
        spec.headers.insert(RANGE, range_val);
    }

    let sem = concurrency_semaphore();
    let _permit = sem
        .acquire_owned()
        .await
        .map_err(|_| CoreError::Request("Concurrency semaphore closed".to_owned()))?;

    let mut resp_opt: Option<reqwest::Response> = None;
    for hop in 0..=spec.max_redirects {
        let (resp, _) = send_with_retries(&client, &spec, &[]).await?;
        let status_code = resp.status().as_u16();
        let is_redirect = matches!(status_code, 301 | 302 | 303 | 307 | 308);
        if spec.allow_redirects
            && is_redirect
            && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
        {
            if hop >= spec.max_redirects {
                return Err(CoreError::TooManyRedirects(format!(
                    "Exceeded {} redirects.",
                    spec.max_redirects
                )));
            }
            let next_url = spec.url.join(loc).map_err(|e| {
                CoreError::InvalidUrl(format!("Invalid redirect Location '{loc}': {e}"))
            })?;
            if url_origin(&spec.url) != url_origin(&next_url) {
                spec.headers.remove(AUTHORIZATION);
                spec.headers.remove(COOKIE);
            }
            spec.url = next_url;
            continue;
        }
        resp_opt = Some(resp);
        break;
    }

    let mut resp = resp_opt.ok_or_else(|| {
        CoreError::TooManyRedirects(format!("Exceeded {} redirects.", spec.max_redirects))
    })?;

    let status_code = resp.status().as_u16();
    let final_url = resp.url().to_string();

    if resume && existing_size > 0 && status_code == 416 {
        return Ok(DownloadResult {
            path,
            url: final_url,
            status_code,
            bytes_written: existing_size,
            total_bytes: Some(existing_size),
            resumed: true,
            elapsed: started.elapsed().as_secs_f64(),
        });
    }

    if status_code >= 400 {
        return Err(CoreError::Request(format!(
            "HTTP {status_code} error downloading {final_url}"
        )));
    }

    let resumed = resume && existing_size > 0 && status_code == 206;
    let total_bytes: Option<u64> = if resumed {
        resp.headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit('/').next())
            .and_then(|n| n.parse::<u64>().ok())
            .or_else(|| resp.content_length().map(|c| c + existing_size))
    } else {
        resp.content_length()
    };

    if let Some(parent) = std::path::Path::new(&path).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = tokio::fs::create_dir_all(parent).await;
    }

    let file = if resumed {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
            .map_err(|e| CoreError::Request(format!("Failed to open '{path}': {e}")))?
    } else {
        tokio::fs::File::create(&path)
            .await
            .map_err(|e| CoreError::Request(format!("Failed to create '{path}': {e}")))?
    };

    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut written: u64 = if resumed { existing_size } else { 0 };

    loop {
        let chunk_opt = match spec.read_timeout {
            Some(dur) => tokio::time::timeout(dur, resp.chunk())
                .await
                .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                .map_err(CoreError::from_reqwest)?,
            None => resp.chunk().await.map_err(CoreError::from_reqwest)?,
        };
        let Some(chunk) = chunk_opt else {
            break;
        };
        writer
            .write_all(&chunk)
            .await
            .map_err(|e| CoreError::Request(format!("Failed writing '{path}': {e}")))?;
        written += chunk.len() as u64;
        if let Some(ref cb) = on_progress {
            let cb_res: Result<(), CoreError> = Python::attach(|py| {
                cb.bind(py)
                    .call1((written, total_bytes))
                    .map(|_| ())
                    .map_err(|e| CoreError::Request(e.to_string()))
            });
            cb_res?;
        }
    }

    writer
        .flush()
        .await
        .map_err(|e| CoreError::Request(format!("Failed flushing '{path}': {e}")))?;

    Ok(DownloadResult {
        path,
        url: final_url,
        status_code,
        bytes_written: written,
        total_bytes,
        resumed,
        elapsed: started.elapsed().as_secs_f64(),
    })
}

async fn execute_request(client: Client, mut spec: RequestSpec) -> Result<Arc<ResponseData>, CoreError> {
    let sem = concurrency_semaphore();
    let _permit = sem
        .acquire_owned()
        .await
        .map_err(|_| CoreError::Request("Concurrency semaphore closed".to_owned()))?;

    let mut history: Vec<Arc<ResponseData>> = Vec::new();
    let mut hop_cookies: Vec<(String, String, String)> = Vec::new();

    for hop in 0..=spec.max_redirects {
        let hop_started = Instant::now();
        let applicable_cookies: Vec<(String, String)> = if hop_cookies.is_empty() {
            Vec::new()
        } else {
            let current_origin = url_origin(&spec.url);
            hop_cookies
                .iter()
                .filter(|(origin, _, _)| origin == &current_origin)
                .map(|(_, k, v)| (k.clone(), v.clone()))
                .collect()
        };

        let (mut resp, _send_elapsed) = send_with_retries(&client, &spec, &applicable_cookies).await?;

        let status = resp.status();
        let status_code = status.as_u16();
        let reason = status.canonical_reason().unwrap_or("");
        let final_url = resp.url().to_string();

        let headers = std::mem::take(resp.headers_mut());
        let mut set_cookies = Vec::new();
        if headers.contains_key(SET_COOKIE) {
            let current_origin = url_origin(&spec.url);
            for value in headers.get_all(SET_COOKIE) {
                let val_str = String::from_utf8_lossy(value.as_bytes()).into_owned();
                if let Some((k, v)) = parse_simple_cookie_pair(&val_str) {
                    hop_cookies.retain(|(orig, ek, _)| !(orig == &current_origin && ek == &k));
                    hop_cookies.push((current_origin.clone(), k, v));
                }
                set_cookies.push(val_str);
            }
        }

        let location = if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            headers
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_owned())
        } else {
            None
        };

        if spec.allow_redirects
            && let Some(loc) = location
        {
            if hop >= spec.max_redirects {
                return Err(CoreError::TooManyRedirects(format!(
                    "Exceeded {} redirects.",
                    spec.max_redirects
                )));
            }

            let body_bytes = match spec.read_timeout {
                Some(dur) => tokio::time::timeout(dur, resp.bytes())
                    .await
                    .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                    .map_err(CoreError::from_reqwest)?,
                None => resp.bytes().await.map_err(CoreError::from_reqwest)?,
            };

            let hop_data = Arc::new(ResponseData {
                status_code,
                reason,
                url: final_url,
                headers,
                set_cookies,
                elapsed_secs: hop_started.elapsed().as_secs_f64(),
                history: history.clone(),
                buffered: Some(body_bytes),
                stream_body: None,
                from_cache: false,
            });
            history.push(hop_data);

            let next_url = spec
                .url
                .join(&loc)
                .map_err(|e| CoreError::InvalidUrl(format!("Invalid redirect Location '{loc}': {e}")))?;

            let same_origin = url_origin(&spec.url) == url_origin(&next_url);

            if !same_origin {
                spec.headers.remove(AUTHORIZATION);
                spec.headers.remove(COOKIE);
            }

            let should_switch_to_get = (status_code == 303 && spec.method != Method::HEAD)
                || (matches!(status_code, 301 | 302) && spec.method == Method::POST);
            if should_switch_to_get {
                spec.method = Method::GET;
                spec.body = RequestBody::Empty;
                strip_body_headers(&mut spec.headers);
            } else if spec.body.is_stream() {
                return Err(CoreError::UnrewindableBody(
                    "Unable to rewind streaming request body for redirect".to_owned(),
                ));
            }

            spec.url = next_url;
            continue;
        }

        let (buffered, stream_body) = if spec.stream {
            (
                None,
                Some(AsyncMutex::new(BodyState::Streaming {
                    response: Some(resp),
                    leftover: Vec::new(),
                    read_timeout: spec.read_timeout,
                })),
            )
        } else {
            let body_bytes: Bytes = match spec.read_timeout {
                Some(dur) => tokio::time::timeout(dur, resp.bytes())
                    .await
                    .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                    .map_err(CoreError::from_reqwest)?,
                None => resp.bytes().await.map_err(CoreError::from_reqwest)?,
            };
            (Some(body_bytes), None)
        };

        return Ok(Arc::new(ResponseData {
            status_code,
            reason,
            url: final_url,
            headers,
            set_cookies,
            elapsed_secs: hop_started.elapsed().as_secs_f64(),
            history,
            buffered,
            stream_body,
            from_cache: false,
        }));
    }

    Err(CoreError::TooManyRedirects(format!(
        "Exceeded {} redirects.",
        spec.max_redirects
    )))
}

fn url_origin(url: &url::Url) -> String {
    format!(
        "{}://{}:{:?}",
        url.scheme(),
        url.host_str().unwrap_or(""),
        url.port_or_known_default()
    )
}

fn build_reqwest_request(
    client: &Client,
    spec: &RequestSpec,
    hop_cookies: &[(String, String)],
) -> Result<reqwest::RequestBuilder, CoreError> {
    let mut header_map = spec.headers.clone();
    let has_content_type = header_map.contains_key(CONTENT_TYPE);

    if !hop_cookies.is_empty() {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if let Some(existing) = header_map.get(COOKIE).and_then(|v| v.to_str().ok()) {
            for part in existing.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    pairs.push((k.trim().to_owned(), v.trim().to_owned()));
                }
            }
        }
        for (k, v) in hop_cookies {
            pairs.retain(|(ek, _)| ek != k);
            pairs.push((k.clone(), v.clone()));
        }
        let combined: String = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if let Ok(hv) = HeaderValue::from_str(&combined) {
            header_map.insert(COOKIE, hv);
        }
    }

    let mut req = client.request(spec.method.clone(), spec.url.clone());

    match &spec.body {
        RequestBody::Empty => {}
        RequestBody::Raw(bytes) => {
            req = req.body(bytes.clone());
        }
        RequestBody::Form(pairs) => {
            req = req.form(pairs);
        }
        RequestBody::Json(bytes) => {
            if !has_content_type {
                header_map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            }
            req = req.body(bytes.clone());
        }
        RequestBody::Stream(slot) => {
            let py_obj = slot
                .lock()
                .expect("stream body lock poisoned")
                .take()
                .ok_or_else(|| {
                    CoreError::UnrewindableBody(
                        "Streaming request body was already consumed".to_owned(),
                    )
                })?;
            req = req.body(py_stream_to_body(py_obj));
        }
        RequestBody::Multipart(fields) => {
            header_map.remove(CONTENT_TYPE);
            let mut form = MultipartForm::new();
            for field in fields {
                match &field.value {
                    MultipartValue::Text(text) => {
                        form = form.text(field.name.clone(), text.clone());
                    }
                    MultipartValue::File {
                        filename,
                        bytes,
                        content_type,
                        headers,
                    } => {
                        let mut part = MultipartPart::bytes(bytes.clone());
                        if let Some(fname) = filename {
                            part = part.file_name(fname.clone());
                        }
                        if let Some(ct) = content_type {
                            part = part.mime_str(ct).map_err(|e| {
                                CoreError::InvalidHeader(format!(
                                    "Invalid multipart content-type '{ct}': {e}"
                                ))
                            })?;
                        }
                        if !headers.is_empty() {
                            let mut part_headers = HeaderMap::new();
                            for (hk, hv) in headers {
                                let name = HeaderName::from_bytes(hk.as_bytes()).map_err(|e| {
                                    CoreError::InvalidHeader(format!(
                                        "Invalid part header '{hk}': {e}"
                                    ))
                                })?;
                                let val = HeaderValue::from_str(hv).map_err(|e| {
                                    CoreError::InvalidHeader(format!(
                                        "Invalid part header value: {e}"
                                    ))
                                })?;
                                part_headers.append(name, val);
                            }
                            part = part.headers(part_headers);
                        }
                        form = form.part(field.name.clone(), part);
                    }
                }
            }
            req = req.multipart(form);
        }
    }

    Ok(req.headers(header_map))
}

/// Streams chunks from a Python file-like object or iterator into a backpressured reqwest Body.
fn py_stream_to_body(source: Py<PyAny>) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);

    tokio::task::spawn_blocking(move || {
        let is_file_like = Python::attach(|py| source.bind(py).hasattr("read").unwrap_or(false));

        let iter_handle: Result<Py<PyAny>, std::io::Error> = if is_file_like {
            Ok(source)
        } else {
            Python::attach(|py| {
                source
                    .bind(py)
                    .try_iter()
                    .map(|it| it.into_any().unbind())
                    .map_err(|e| std::io::Error::other(e.to_string()))
            })
        };

        let handle = match iter_handle {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        };

        loop {
            let next_chunk: Result<Option<Bytes>, std::io::Error> = Python::attach(|py| {
                let obj = handle.bind(py);
                let item = if is_file_like {
                    match obj.call_method1("read", (UPLOAD_CHUNK_SIZE,)) {
                        Ok(val) => Some(val),
                        Err(e) => return Err(std::io::Error::other(e.to_string())),
                    }
                } else {
                    match obj.call_method0("__next__") {
                        Ok(val) => Some(val),
                        Err(e) if e.is_instance_of::<pyo3::exceptions::PyStopIteration>(py) => None,
                        Err(e) => return Err(std::io::Error::other(e.to_string())),
                    }
                };

                let Some(val) = item else {
                    return Ok(None);
                };

                let bytes = if let Ok(b) = val.cast::<PyBytes>() {
                    b.as_bytes().to_vec()
                } else if let Ok(s) = val.cast::<PyString>() {
                    s.to_cow()
                        .map_err(|e| std::io::Error::other(e.to_string()))?
                        .as_bytes()
                        .to_vec()
                } else {
                    val.extract::<Vec<u8>>()
                        .map_err(|e| std::io::Error::other(e.to_string()))?
                };

                if bytes.is_empty() && is_file_like {
                    return Ok(None);
                }
                Ok(Some(Bytes::from(bytes)))
            });

            match next_chunk {
                Ok(Some(b)) if b.is_empty() => continue,
                Ok(Some(b)) => {
                    if tx.blocking_send(Ok(b)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Body::wrap_stream(stream)
}

fn strip_body_headers(headers: &mut HeaderMap) {
    headers.remove(CONTENT_LENGTH);
    headers.remove(CONTENT_TYPE);
    headers.remove(http::header::TRANSFER_ENCODING);
}

fn parse_simple_cookie_pair(header: &str) -> Option<(String, String)> {
    let first = header.split(';').next()?.trim();
    let (k, v) = first.split_once('=')?;
    Some((k.trim().to_owned(), v.trim().to_owned()))
}

fn validate_opt_timeout(timeout: Option<f64>) -> PyResult<Option<Duration>> {
    match timeout {
        None => Ok(None),
        Some(secs) => {
            if !secs.is_finite() || secs < 0.0 {
                return Err(pyo3::exceptions::PyValueError::new_err(
                    "timeout must be a non-negative finite number",
                ));
            }
            Ok(Some(Duration::from_secs_f64(secs)))
        }
    }
}

fn extract_verify(obj: Option<&Bound<'_, PyAny>>) -> PyResult<VerifyMode> {
    let Some(v) = obj else {
        return Ok(VerifyMode::Default);
    };
    if v.is_none() {
        return Ok(VerifyMode::Default);
    }
    if let Ok(b) = v.extract::<bool>() {
        return Ok(if b {
            VerifyMode::Default
        } else {
            VerifyMode::Insecure
        });
    }
    if let Ok(s) = v.cast::<PyString>() {
        return Ok(VerifyMode::CaBundle(s.to_cow()?.into_owned()));
    }
    Err(pyo3::exceptions::PyTypeError::new_err(
        "verify must be a bool or a path to a CA bundle",
    ))
}

fn extract_proxies(dict: Option<&Bound<'_, PyDict>>) -> PyResult<ProxyConfig> {
    let Some(d) = dict else {
        return Ok(ProxyConfig::default());
    };
    let mut cfg = ProxyConfig::default();
    for (k, v) in d.iter() {
        if v.is_none() {
            continue;
        }
        let key = k.extract::<String>()?.to_ascii_lowercase();
        let val = v.extract::<String>()?;
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "all" | "all://" => cfg.all = Some(val),
            "http" | "http://" => cfg.http = Some(val),
            "https" | "https://" => cfg.https = Some(val),
            _ => {}
        }
    }
    Ok(cfg)
}

fn extract_cert(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Option<ClientCert>> {
    let Some(v) = obj else {
        return Ok(None);
    };
    if v.is_none() {
        return Ok(None);
    }
    if let Ok(s) = v.cast::<PyString>() {
        return Ok(Some(ClientCert::SinglePem(s.to_cow()?.into_owned())));
    }
    if let Ok(tup) = v.cast::<PyTuple>() {
        if tup.len() == 2 {
            let cert_p: String = tup.get_item(0)?.extract()?;
            let key_p: String = tup.get_item(1)?.extract()?;
            return Ok(Some(ClientCert::CertAndKey(cert_p, key_p)));
        }
        return Err(pyo3::exceptions::PyValueError::new_err(
            "cert tuple must contain exactly (cert_path, key_path)",
        ));
    }
    Err(pyo3::exceptions::PyTypeError::new_err(
        "cert must be a PEM file path or a (cert_path, key_path) tuple",
    ))
}

fn extract_retry_policy(dict: Option<&Bound<'_, PyDict>>) -> PyResult<Option<RetryPolicy>> {
    let Some(d) = dict else {
        return Ok(None);
    };

    let total: usize = d
        .get_item("total")?
        .and_then(|v| v.extract().ok())
        .unwrap_or(0);
    if total == 0 {
        return Ok(None);
    }

    let connect: Option<usize> = d.get_item("connect")?.and_then(|v| v.extract().ok());
    let read: Option<usize> = d.get_item("read")?.and_then(|v| v.extract().ok());
    let status: Option<usize> = d.get_item("status")?.and_then(|v| v.extract().ok());
    let status_forcelist: Vec<u16> = d
        .get_item("status_forcelist")?
        .and_then(|v| v.extract().ok())
        .unwrap_or_default();
    let allowed_methods: Option<Vec<String>> = d
        .get_item("allowed_methods")?
        .and_then(|v| v.extract().ok());
    let backoff_factor: f64 = d
        .get_item("backoff_factor")?
        .and_then(|v| v.extract().ok())
        .unwrap_or(0.0);
    let backoff_max: f64 = d
        .get_item("backoff_max")?
        .and_then(|v| v.extract().ok())
        .unwrap_or(120.0);
    let respect_retry_after_header: bool = d
        .get_item("respect_retry_after_header")?
        .and_then(|v| v.extract().ok())
        .unwrap_or(true);
    let raise_on_status: bool = d
        .get_item("raise_on_status")?
        .and_then(|v| v.extract().ok())
        .unwrap_or(true);

    Ok(Some(RetryPolicy {
        total,
        connect,
        read,
        status,
        status_forcelist,
        allowed_methods,
        backoff_factor,
        backoff_max,
        respect_retry_after_header,
        raise_on_status,
    }))
}

pub(crate) fn extract_multipart_fields(list: &Bound<'_, PyList>) -> PyResult<Vec<MultipartField>> {
    let mut out = Vec::with_capacity(list.len());
    for item in list.iter() {
        let tup = item.cast::<PyTuple>()?;
        let kind: String = tup.get_item(0)?.extract()?;
        let name: String = tup.get_item(1)?.extract()?;
        if kind == "text" {
            let val: String = tup.get_item(2)?.extract()?;
            out.push(MultipartField {
                name,
                value: MultipartValue::Text(val),
            });
        } else {
            let filename: Option<String> = tup.get_item(2)?.extract()?;
            let bytes = tup.get_item(3)?.cast::<PyBytes>()?.as_bytes().to_vec();
            let content_type: Option<String> = tup.get_item(4)?.extract()?;
            let headers: Vec<(String, String)> = tup.get_item(5)?.extract()?;
            out.push(MultipartField {
                name,
                value: MultipartValue::File {
                    filename,
                    bytes,
                    content_type,
                    headers,
                },
            });
        }
    }
    Ok(out)
}
