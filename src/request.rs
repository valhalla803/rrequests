use std::time::Duration;

use http::Method;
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
pub enum RequestBody {
    Empty,
    Raw(Vec<u8>),
    Form(Vec<(String, String)>),
    Json(Vec<u8>),
    Multipart(Vec<MultipartField>),
}

#[derive(Debug, Clone)]
pub struct RequestSpec {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: RequestBody,
    pub read_timeout: Option<Duration>,
    pub allow_redirects: bool,
    pub max_redirects: usize,
    pub stream: bool,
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
