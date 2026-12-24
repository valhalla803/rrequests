use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyString, PyTuple};
use reqwest::multipart::{Form as MultipartForm, Part as MultipartPart};
use reqwest::{Certificate, Client, Identity, Proxy, redirect::Policy as RedirectPolicy};
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::errors::CoreError;
use crate::json::py_to_json_bytes;
use crate::request::{
    ClientCert, MultipartField, MultipartValue, ProxyConfig, RequestBody, RequestSpec, VerifyMode,
    parse_and_validate_url, parse_method,
};
use crate::response::{BodyState, NativeResponse, ResponseData, ResponseSlot};
use crate::runtime::{concurrency_semaphore, runtime};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ClientKey {
    verify: VerifyMode,
    proxies: ProxyConfig,
    cert: Option<ClientCert>,
    connect_timeout_ms: Option<u64>,
}

#[pyclass(name = "NativeClient")]
pub struct NativeClient {
    default_client: Client,
    clients: Arc<RwLock<HashMap<ClientKey, Client>>>,
}

#[pymethods]
impl NativeClient {
    #[new]
    pub fn new(py: Python<'_>) -> PyResult<Self> {
        let default_client = build_client(&ClientKey {
            verify: VerifyMode::Default,
            proxies: ProxyConfig::default(),
            cert: None,
            connect_timeout_ms: None,
        })
        .map_err(|e| e.into_py_err(py))?;

        Ok(Self {
            default_client,
            clients: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    #[pyo3(signature = (
        method,
        url,
        headers = None,
        body_bytes = None,
        form_fields = None,
        json_obj = None,
        multipart_fields = None,
        connect_timeout = None,
        read_timeout = None,
        allow_redirects = true,
        max_redirects = 30,
        stream = false,
        verify = None,
        proxies = None,
        cert = None,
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
        connect_timeout: Option<f64>,
        read_timeout: Option<f64>,
        allow_redirects: bool,
        max_redirects: usize,
        stream: bool,
        verify: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyDict>>,
        cert: Option<&Bound<'_, PyAny>>,
        auto_async: bool,
    ) -> PyResult<NativeResponse> {
        let parsed_method = parse_method(method).map_err(|e| e.into_py_err(py))?;
        let parsed_url = parse_and_validate_url(url).map_err(|e| e.into_py_err(py))?;

        let body = if let Some(mf) = multipart_fields {
            RequestBody::Multipart(extract_multipart(mf)?)
        } else if let Some(j) = json_obj {
            RequestBody::Json(py_to_json_bytes(j)?)
        } else if let Some(form) = form_fields {
            RequestBody::Form(form)
        } else if let Some(raw) = body_bytes {
            RequestBody::Raw(raw)
        } else {
            RequestBody::Empty
        };

        let verify_mode = extract_verify(verify)?;
        let proxy_cfg = extract_proxies(proxies)?;
        let client_cert = extract_cert(cert)?;

        let connect_dur = connect_timeout.map(Duration::from_secs_f64);
        let read_dur = read_timeout.map(Duration::from_secs_f64);

        let key = ClientKey {
            verify: verify_mode.clone(),
            proxies: proxy_cfg.clone(),
            cert: client_cert.clone(),
            connect_timeout_ms: connect_dur.map(|d| d.as_millis() as u64),
        };

        let client = self
            .get_or_build_client(&key)
            .map_err(|e| e.into_py_err(py))?;

        let spec = RequestSpec {
            method: parsed_method,
            url: parsed_url,
            headers: headers.unwrap_or_default(),
            body,
            read_timeout: read_dur,
            allow_redirects,
            max_redirects,
            stream,
        };

        if auto_async {
            let (tx, rx) = watch::channel(None);
            runtime().spawn(async move {
                let res = execute_request(client, spec).await;
                let _ = tx.send(Some(res));
            });
            return Ok(NativeResponse::from_slot(ResponseSlot::pending(rx)));
        }

        let res = py.detach(move || runtime().block_on(execute_request(client, spec)));
        let data = res.map_err(|e| e.into_py_err(py))?;
        Ok(NativeResponse::from_data(data))
    }

    pub fn close(&self) {
        if let Ok(mut map) = self.clients.write() {
            map.clear();
        }
    }
}

impl NativeClient {
    fn get_or_build_client(&self, key: &ClientKey) -> Result<Client, CoreError> {
        if key.verify == VerifyMode::Default
            && key.proxies.is_empty()
            && key.cert.is_none()
            && key.connect_timeout_ms.is_none()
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
        .pool_max_idle_per_host(64);

    if let Some(ms) = key.connect_timeout_ms {
        builder = builder.connect_timeout(Duration::from_millis(ms));
    }

    match &key.verify {
        VerifyMode::Default => {}
        VerifyMode::Insecure => {
            builder = builder.danger_accept_invalid_certs(true);
        }
        VerifyMode::CaBundle(path) => {
            let pem = fs::read(path)
                .map_err(|e| CoreError::Ssl(format!("Failed to read CA bundle '{path}': {e}")))?;
            let cert = Certificate::from_pem(&pem)
                .map_err(|e| CoreError::Ssl(format!("Invalid CA bundle '{path}': {e}")))?;
            builder = builder.add_root_certificate(cert);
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

async fn execute_request(client: Client, mut spec: RequestSpec) -> Result<Arc<ResponseData>, CoreError> {
    let sem = concurrency_semaphore();
    let _permit = sem
        .acquire_owned()
        .await
        .map_err(|_| CoreError::Request("Concurrency semaphore closed".to_owned()))?;

    let mut history: Vec<Arc<ResponseData>> = Vec::new();
    let mut hop_cookies: Vec<(String, String)> = Vec::new();

    for hop in 0..=spec.max_redirects {
        let started = Instant::now();
        let req_builder = build_reqwest_request(&client, &spec, &hop_cookies)?;

        let send_fut = req_builder.send();
        let resp = match spec.read_timeout {
            Some(dur) => tokio::time::timeout(dur, send_fut)
                .await
                .map_err(|_| CoreError::ReadTimeout("Request timed out".to_owned()))?
                .map_err(CoreError::from_reqwest)?,
            None => send_fut.await.map_err(CoreError::from_reqwest)?,
        };

        let status = resp.status();
        let status_code = status.as_u16();
        let reason = status.canonical_reason().unwrap_or("").to_owned();
        let final_url = resp.url().to_string();

        let mut headers = Vec::with_capacity(resp.headers().len());
        let mut set_cookies = Vec::new();
        for (name, value) in resp.headers().iter() {
            let val_str = String::from_utf8_lossy(value.as_bytes()).into_owned();
            if name == SET_COOKIE {
                if let Some((k, v)) = parse_simple_cookie_pair(&val_str) {
                    hop_cookies.retain(|(ek, _)| ek != &k);
                    hop_cookies.push((k, v));
                }
                set_cookies.push(val_str.clone());
            }
            headers.push((name.as_str().to_owned(), val_str));
        }

        let location = resp
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_owned());

        let is_redirect = matches!(status_code, 301 | 302 | 303 | 307 | 308) && location.is_some();

        if spec.allow_redirects && is_redirect {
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
                elapsed_secs: started.elapsed().as_secs_f64(),
                history: history.clone(),
                body: AsyncMutex::new(BodyState::Buffered(body_bytes)),
            });
            history.push(hop_data);

            let loc = location.expect("checked is_some above");
            let next_url = spec
                .url
                .join(&loc)
                .map_err(|e| CoreError::InvalidUrl(format!("Invalid redirect Location '{loc}': {e}")))?;

            let same_origin = spec.url.scheme() == next_url.scheme()
                && spec.url.host_str() == next_url.host_str()
                && spec.url.port_or_known_default() == next_url.port_or_known_default();

            if !same_origin {
                spec.headers
                    .retain(|(k, _)| !k.eq_ignore_ascii_case(AUTHORIZATION.as_str()));
            }

            if status_code == 303 && spec.method != Method::HEAD {
                spec.method = Method::GET;
                spec.body = RequestBody::Empty;
                strip_body_headers(&mut spec.headers);
            } else if matches!(status_code, 301 | 302) && spec.method == Method::POST {
                spec.method = Method::GET;
                spec.body = RequestBody::Empty;
                strip_body_headers(&mut spec.headers);
            }

            spec.url = next_url;
            continue;
        }

        let body_state = if spec.stream {
            BodyState::Streaming {
                response: Some(resp),
                leftover: Vec::new(),
                read_timeout: spec.read_timeout,
            }
        } else {
            let body_bytes: Bytes = match spec.read_timeout {
                Some(dur) => tokio::time::timeout(dur, resp.bytes())
                    .await
                    .map_err(|_| CoreError::ReadTimeout("Read timed out".to_owned()))?
                    .map_err(CoreError::from_reqwest)?,
                None => resp.bytes().await.map_err(CoreError::from_reqwest)?,
            };
            BodyState::Buffered(body_bytes)
        };

        return Ok(Arc::new(ResponseData {
            status_code,
            reason,
            url: final_url,
            headers,
            set_cookies,
            elapsed_secs: started.elapsed().as_secs_f64(),
            history,
            body: AsyncMutex::new(body_state),
        }));
    }

    Err(CoreError::TooManyRedirects(format!(
        "Exceeded {} redirects.",
        spec.max_redirects
    )))
}

fn build_reqwest_request(
    client: &Client,
    spec: &RequestSpec,
    hop_cookies: &[(String, String)],
) -> Result<reqwest::RequestBuilder, CoreError> {
    let mut header_map = HeaderMap::new();
    let mut has_content_type = false;

    for (name, value) in &spec.headers {
        let h_name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
            CoreError::InvalidHeader(format!("Invalid header name '{name}': {e}"))
        })?;
        let h_val = HeaderValue::from_str(value).map_err(|e| {
            CoreError::InvalidHeader(format!("Invalid header value for '{name}': {e}"))
        })?;
        if h_name == CONTENT_TYPE {
            has_content_type = true;
        }
        header_map.append(h_name, h_val);
    }

    if !hop_cookies.is_empty() {
        let mut combined = header_map
            .get(COOKIE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_owned())
            .unwrap_or_default();
        for (k, v) in hop_cookies {
            if !combined.is_empty() {
                combined.push_str("; ");
            }
            combined.push_str(k);
            combined.push('=');
            combined.push_str(v);
        }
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
        RequestBody::Multipart(fields) => {
            // Let reqwest generate the multipart boundary header.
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
                                    CoreError::InvalidHeader(format!("Invalid part header '{hk}': {e}"))
                                })?;
                                let val = HeaderValue::from_str(hv).map_err(|e| {
                                    CoreError::InvalidHeader(format!("Invalid part header value: {e}"))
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

fn strip_body_headers(headers: &mut Vec<(String, String)>) {
    headers.retain(|(k, _)| {
        !k.eq_ignore_ascii_case(CONTENT_LENGTH.as_str())
            && !k.eq_ignore_ascii_case(CONTENT_TYPE.as_str())
    });
}

fn parse_simple_cookie_pair(header: &str) -> Option<(String, String)> {
    let first = header.split(';').next()?.trim();
    let (k, v) = first.split_once('=')?;
    Some((k.trim().to_owned(), v.trim().to_owned()))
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
        return Ok(VerifyMode::CaBundle(s.to_str()?.to_owned()));
    }
    Ok(VerifyMode::Default)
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
        return Ok(Some(ClientCert::SinglePem(s.to_str()?.to_owned())));
    }
    if let Ok(tup) = v.cast::<PyTuple>() {
        if tup.len() == 2 {
            let cert_p: String = tup.get_item(0)?.extract()?;
            let key_p: String = tup.get_item(1)?.extract()?;
            return Ok(Some(ClientCert::CertAndKey(cert_p, key_p)));
        }
    }
    Ok(None)
}

fn extract_multipart(list: &Bound<'_, PyList>) -> PyResult<Vec<MultipartField>> {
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
