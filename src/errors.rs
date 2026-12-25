use std::error::Error as StdError;
use pyo3::prelude::*;

#[derive(Debug, Clone)]
pub enum CoreError {
    Connection(String),
    ConnectTimeout(String),
    ReadTimeout(String),
    Timeout(String),
    Ssl(String),
    Proxy(String),
    TooManyRedirects(String),
    MissingSchema(String),
    InvalidSchema(String),
    InvalidUrl(String),
    InvalidHeader(String),
    InvalidProxyUrl(String),
    ChunkedEncoding(String),
    ContentDecoding(String),
    StreamConsumed(String),
    Retry(String),
    UnrewindableBody(String),
    JsonDecode {
        msg: String,
        doc: String,
        pos: usize,
    },
    Request(String),
}

impl CoreError {
    pub fn from_reqwest(err: reqwest::Error) -> Self {
        let causes = error_cause_chain(&err);
        let message = causes.join(": ");
        let lower = message.to_lowercase();

        if err.is_redirect() {
            return Self::TooManyRedirects(message);
        }
        if err.is_timeout() {
            if err.is_connect() || lower.contains("connect") {
                return Self::ConnectTimeout(message);
            }
            return Self::ReadTimeout(message);
        }
        if lower.contains("proxy") {
            return Self::Proxy(message);
        }
        if lower.contains("certificate")
            || lower.contains("tls")
            || lower.contains("ssl")
            || lower.contains("handshake")
            || lower.contains("invalidpeer")
        {
            return Self::Ssl(message);
        }
        if err.is_decode() {
            return Self::ContentDecoding(message);
        }
        if err.is_body() {
            return Self::ChunkedEncoding(message);
        }
        if err.is_connect() {
            return Self::Connection(message);
        }
        if err.is_builder() {
            return Self::InvalidUrl(message);
        }
        Self::Connection(message)
    }

    pub fn into_py_err(self, py: Python<'_>) -> PyErr {
        let exc_mod = match py.import("rrequests.exceptions") {
            Ok(m) => m,
            Err(e) => return e,
        };

        let (cls_name, msg) = match self {
            Self::Connection(m) => ("ConnectionError", m),
            Self::ConnectTimeout(m) => ("ConnectTimeout", m),
            Self::ReadTimeout(m) => ("ReadTimeout", m),
            Self::Timeout(m) => ("Timeout", m),
            Self::Ssl(m) => ("SSLError", m),
            Self::Proxy(m) => ("ProxyError", m),
            Self::TooManyRedirects(m) => ("TooManyRedirects", m),
            Self::MissingSchema(m) => ("MissingSchema", m),
            Self::InvalidSchema(m) => ("InvalidSchema", m),
            Self::InvalidUrl(m) => ("InvalidURL", m),
            Self::InvalidHeader(m) => ("InvalidHeader", m),
            Self::InvalidProxyUrl(m) => ("InvalidProxyURL", m),
            Self::ChunkedEncoding(m) => ("ChunkedEncodingError", m),
            Self::ContentDecoding(m) => ("ContentDecodingError", m),
            Self::StreamConsumed(m) => ("StreamConsumedError", m),
            Self::Retry(m) => ("RetryError", m),
            Self::UnrewindableBody(m) => ("UnrewindableBodyError", m),
            Self::Request(m) => ("RequestException", m),
            Self::JsonDecode { msg, doc, pos } => {
                if let Ok(cls) = exc_mod.getattr("JSONDecodeError")
                    && let Ok(inst) = cls.call1((msg.as_str(), doc.as_str(), pos))
                {
                    return PyErr::from_value(inst);
                }
                return pyo3::exceptions::PyValueError::new_err(msg);
            }
        };

        // Split chained Rust causes (`a: b: c`) into structured headline + causes list
        let parts: Vec<&str> = msg.split(": ").collect();
        let (headline, causes): (&str, Vec<&str>) = if parts.len() > 2 {
            (parts[0], parts[1..].to_vec())
        } else {
            (msg.as_str(), Vec::new())
        };

        let kw = pyo3::types::PyDict::new(py);
        if !causes.is_empty() {
            let _ = kw.set_item("causes", causes);
        }
        // Extract URL if present in reqwest's `for url (...)` format
        if let Some(start) = msg.find("for url (")
            && let Some(end_rel) = msg[start + 9..].find(')')
        {
            let extracted_url = &msg[start + 9..start + 9 + end_rel];
            if !extracted_url.is_empty() {
                let _ = kw.set_item("url", extracted_url);
            }
        }

        match exc_mod.getattr(cls_name) {
            Ok(cls) => match cls.call((headline,), Some(&kw)) {
                Ok(inst) => PyErr::from_value(inst),
                Err(e) => e,
            },
            Err(e) => e,
        }
    }
}

impl From<CoreError> for PyErr {
    fn from(err: CoreError) -> Self {
        Python::attach(|py| err.into_py_err(py))
    }
}

fn error_cause_chain(err: &dyn StdError) -> Vec<String> {
    let mut parts = vec![err.to_string()];
    let mut current = err.source();
    while let Some(src) = current {
        let s = src.to_string();
        if !parts.last().is_some_and(|p| p.contains(&s)) {
            parts.push(s);
        }
        current = src.source();
    }
    parts
}
