use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest as _, Md5};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub fn format_basic_auth(username: &str, password: &str) -> String {
    let combined = format!("{username}:{password}");
    format!("Basic {}", STANDARD.encode(combined.as_bytes()))
}

#[pyfunction]
pub fn basic_auth_header(username: &str, password: &str) -> String {
    format_basic_auth(username, password)
}

fn hash_hex(algorithm: &str, input: &str) -> String {
    if algorithm.starts_with("SHA-256") {
        hex::encode(Sha256::digest(input.as_bytes()))
    } else if algorithm.starts_with("SHA-512") {
        hex::encode(Sha512::digest(input.as_bytes()))
    } else if algorithm.starts_with("SHA") {
        hex::encode(Sha1::digest(input.as_bytes()))
    } else {
        hex::encode(Md5::digest(input.as_bytes()))
    }
}

#[pyfunction]
pub fn build_digest_header(
    username: &str,
    password: &str,
    method: &str,
    url: &str,
    challenge: &Bound<'_, PyDict>,
    nonce_count: u32,
) -> PyResult<Option<String>> {
    let realm: Option<String> = challenge.get_item("realm")?.and_then(|v| v.extract().ok());
    let nonce: Option<String> = challenge.get_item("nonce")?.and_then(|v| v.extract().ok());
    let qop: Option<String> = challenge.get_item("qop")?.and_then(|v| v.extract().ok());
    let opaque: Option<String> = challenge.get_item("opaque")?.and_then(|v| v.extract().ok());
    let algorithm = challenge
        .get_item("algorithm")?
        .and_then(|v| v.extract::<String>().ok())
        .unwrap_or_else(|| "MD5".to_owned())
        .to_ascii_uppercase();

    let (Some(realm), Some(nonce)) = (realm, nonce) else {
        return Ok(None);
    };

    let path = match Url::parse(url) {
        Ok(parsed) => {
            let p = if parsed.path().is_empty() {
                "/"
            } else {
                parsed.path()
            };
            match parsed.query() {
                Some(q) => format!("{p}?{q}"),
                None => p.to_owned(),
            }
        }
        Err(_) => "/".to_owned(),
    };

    let mut ha1 = hash_hex(&algorithm, &format!("{username}:{realm}:{password}"));
    let ha2 = hash_hex(&algorithm, &format!("{method}:{path}"));

    let nc = format!("{nonce_count:08x}");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let cnonce_full = hex::encode(Sha1::digest(format!("{nc}:{nonce}:{nanos}").as_bytes()));
    let cnonce = &cnonce_full[..16];

    if algorithm.ends_with("-SESS") {
        ha1 = hash_hex(&algorithm, &format!("{ha1}:{nonce}:{cnonce}"));
    }

    let respdig = if qop.as_deref().is_none_or(|s| s.is_empty()) {
        hash_hex(&algorithm, &format!("{ha1}:{nonce}:{ha2}"))
    } else {
        hash_hex(&algorithm, &format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))
    };

    let mut header = format!(
        "username=\"{username}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{path}\", response=\"{respdig}\""
    );
    if let Some(op) = opaque
        && !op.is_empty()
    {
        header.push_str(&format!(", opaque=\"{op}\""));
    }
    if !algorithm.is_empty() {
        header.push_str(&format!(", algorithm=\"{algorithm}\""));
    }
    if qop.as_deref().is_some_and(|s| !s.is_empty()) {
        header.push_str(&format!(", qop=\"auth\", nc={nc}, cnonce=\"{cnonce}\""));
    }

    Ok(Some(format!("Digest {header}")))
}

use pyo3::exceptions::PyNotImplementedError;
use pyo3::types::PyBytes;

fn to_latin1(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(b) = obj.cast::<PyBytes>() {
        Ok(b.as_bytes().iter().map(|&c| c as char).collect())
    } else {
        Ok(obj.str()?.to_cow()?.into_owned())
    }
}

#[pyclass(subclass, module = "rrequests.auth")]
#[derive(Default)]
pub struct AuthBase;

#[pymethods]
impl AuthBase {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn new(_args: &Bound<'_, pyo3::types::PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self
    }

    fn __call__(&self, _r: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        Err(PyNotImplementedError::new_err("Auth hooks must be callable."))
    }
}

#[pyclass(extends = AuthBase, subclass, module = "rrequests.auth")]
pub struct HTTPBasicAuth {
    #[pyo3(get, set)]
    pub username: Py<PyAny>,
    #[pyo3(get, set)]
    pub password: Py<PyAny>,
}

#[pymethods]
impl HTTPBasicAuth {
    #[new]
    pub fn new(username: Py<PyAny>, password: Py<PyAny>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(AuthBase).add_subclass(Self { username, password })
    }

    fn __eq__(&self, py: Python<'_>, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        if let Ok(other_ref) = other.extract::<PyRef<'_, HTTPBasicAuth>>() {
            let u_eq = self.username.bind(py).eq(other_ref.username.bind(py))?;
            let p_eq = self.password.bind(py).eq(other_ref.password.bind(py))?;
            Ok(u_eq && p_eq)
        } else {
            Ok(false)
        }
    }

    fn __call__(&self, py: Python<'_>, r: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let u = to_latin1(self.username.bind(py))?;
        let p = to_latin1(self.password.bind(py))?;
        let hdr = format_basic_auth(&u, &p);
        r.getattr("headers")?.set_item("Authorization", hdr)?;
        Ok(r.clone().unbind())
    }
}

#[pyclass(extends = HTTPBasicAuth, subclass, module = "rrequests.auth")]
pub struct HTTPProxyAuth;

#[pymethods]
impl HTTPProxyAuth {
    #[new]
    pub fn new(username: Py<PyAny>, password: Py<PyAny>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(AuthBase)
            .add_subclass(HTTPBasicAuth { username, password })
            .add_subclass(Self)
    }

    fn __call__(slf: PyRef<'_, Self>, py: Python<'_>, r: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let base = slf.as_ref();
        let u = to_latin1(base.username.bind(py))?;
        let p = to_latin1(base.password.bind(py))?;
        let hdr = format_basic_auth(&u, &p);
        r.getattr("headers")?.set_item("Proxy-Authorization", hdr)?;
        Ok(r.clone().unbind())
    }
}
