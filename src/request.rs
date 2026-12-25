use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::Method;
use pyo3::prelude::*;
use url::Url;

use crate::errors::CoreError;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VerifyMode {
    Default,
    Insecure,
    CaBundle(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ProxyConfig {
    pub http: Option<String>,
    pub https: Option<String>,
    pub all: Option<String>,
}

impl ProxyConfig {
    pub fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.all.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClientCert {
    SinglePem(String),
    CertAndKey(String, String),
}

#[derive(Debug, Clone)]
pub struct MultipartField {
    pub name: String,
    pub value: MultipartValue,
}

#[derive(Debug, Clone)]
pub enum MultipartValue {
    Text(String),
    File {
        filename: Option<String>,
        bytes: Vec<u8>,
        content_type: Option<String>,
        headers: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub total: usize,
    pub connect: Option<usize>,
    pub read: Option<usize>,
    pub status: Option<usize>,
    pub status_forcelist: Vec<u16>,
    pub allowed_methods: Option<Vec<String>>,
    pub backoff_factor: f64,
    pub backoff_max: f64,
    pub respect_retry_after_header: bool,
    pub raise_on_status: bool,
}

impl RetryPolicy {
    pub fn method_allowed(&self, method: &Method) -> bool {
        match &self.allowed_methods {
            None => true,
            Some(list) => list.iter().any(|m| m.eq_ignore_ascii_case(method.as_str())),
        }
    }

    pub fn backoff_delay(&self, attempt: usize) -> Duration {
        if self.backoff_factor <= 0.0 || attempt == 0 {
            return Duration::ZERO;
        }
        // Standard urllib3 formula: backoff_factor * (2 ** (attempt - 1))
        let exp = (attempt.saturating_sub(1)).min(20) as u32;
        let secs = (self.backoff_factor * (1u64 << exp) as f64).min(self.backoff_max);
        Duration::from_secs_f64(secs.max(0.0))
    }
}

pub enum RequestBody {
    Empty,
    Raw(bytes::Bytes),
    Form(Vec<(String, String)>),
    Json(bytes::Bytes),
    Multipart(Vec<MultipartField>),
    /// Streaming Python iterator or file-like object, consumed once on demand.
    Stream(Arc<Mutex<Option<Py<PyAny>>>>),
}

impl RequestBody {
    pub fn is_stream(&self) -> bool {
        matches!(self, Self::Stream(_))
    }
}

pub struct RequestSpec {
    pub method: Method,
    pub url: Url,
    pub headers: http::HeaderMap,
    pub body: RequestBody,
    pub read_timeout: Option<Duration>,
    pub allow_redirects: bool,
    pub max_redirects: usize,
    pub stream: bool,
    pub retry: Option<RetryPolicy>,
}

pub fn parse_and_validate_url(raw: &str) -> Result<Url, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::MissingSchema(
            "Invalid URL '': No scheme supplied. Perhaps you meant https://?".to_owned(),
        ));
    }

    if !trimmed.contains("://") {
        return Err(CoreError::MissingSchema(format!(
            "Invalid URL '{trimmed}': No scheme supplied. Perhaps you meant https://{trimmed}?"
        )));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|e| CoreError::InvalidUrl(format!("Invalid URL '{trimmed}': {e}")))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(CoreError::InvalidSchema(format!(
                "No connection adapters were found for '{trimmed}' (unsupported scheme '{other}')"
            )));
        }
    }

    if parsed.host_str().is_none() {
        return Err(CoreError::InvalidUrl(format!(
            "Invalid URL '{trimmed}': No host supplied"
        )));
    }

    Ok(parsed)
}

pub fn parse_method(raw: &str) -> Result<Method, CoreError> {
    let upper = raw.trim().to_ascii_uppercase();
    Method::from_bytes(upper.as_bytes())
        .map_err(|_| CoreError::Request(format!("Invalid HTTP method: '{raw}'")))
}
