use std::net::Ipv4Addr;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};
use url::Url;

use crate::errors::CoreError;

const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
const SAFE_WITH_PERCENT: &[u8] = b"!#$%&'()*+,/:;=?@[]~";

pub fn is_unreserved(b: u8) -> bool {
    UNRESERVED.contains(&b)
}

#[pyfunction]
pub fn unquote_header_value(value: &str, is_filename: bool) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let inner = &value[1..value.len() - 1];
        if !is_filename || !inner.starts_with("\\\\") {
            return inner.replace("\\\\", "\\").replace("\\\"", "\"");
        }
        return inner.to_owned();
    }
    value.to_owned()
}

#[pyfunction]
pub fn parse_list_header(value: &str) -> Vec<String> {
    let mut result = Vec::new();
    for item in value.split(',') {
        let cleaned = item.trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.len() >= 2 && cleaned.starts_with('"') && cleaned.ends_with('"') {
            result.push(unquote_header_value(cleaned, false));
        } else {
            result.push(cleaned.to_owned());
        }
    }
    result
}

#[pyfunction]
pub fn parse_dict_header(py: Python<'_>, value: &str) -> PyResult<Py<PyDict>> {
    let dict = PyDict::new(py);
    let bytes = value.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut in_quotes = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
                in_quotes = !in_quotes;
            } else if !in_quotes && (b == b',' || b.is_ascii_whitespace()) {
                break;
            }
            i += 1;
        }
        let token = &value[start..i];
        if let Some((k, v)) = token.split_once('=') {
            dict.set_item(k.trim(), unquote_header_value(v.trim(), false))?;
        } else if !token.is_empty() {
            dict.set_item(token.trim(), py.None())?;
        }
    }
    Ok(dict.unbind())
}

#[pyfunction]
pub fn parse_header_links(py: Python<'_>, value: &str) -> PyResult<Py<PyList>> {
    let list = PyList::empty(py);
    let trimmed = value.trim_matches(|c: char| c == ' ' || c == '\'' || c == '"');
    if trimmed.is_empty() {
        return Ok(list.unbind());
    }

    let mut segment_start = 0;
    let bytes = trimmed.as_bytes();
    let mut segments: Vec<&str> = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b',' {
            let mut look = idx + 1;
            while look < bytes.len() && bytes[look] == b' ' {
                look += 1;
            }
            if look < bytes.len() && bytes[look] == b'<' {
                segments.push(&trimmed[segment_start..idx]);
                segment_start = look;
                idx = look;
                continue;
            }
        }
        idx += 1;
    }
    segments.push(&trimmed[segment_start..]);

    for seg in segments {
        let mut parts = seg.split(';');
        let Some(first) = parts.next() else {
            continue;
        };
        let url_str = first.trim_matches(|c: char| matches!(c, '<' | '>' | ' ' | '\'' | '"'));
        let entry = PyDict::new(py);
        entry.set_item("url", url_str)?;
        for param in parts {
            if let Some((k, v)) = param.split_once('=') {
                let key = k.trim_matches(|c: char| matches!(c, ' ' | '\'' | '"'));
                let val = v.trim_matches(|c: char| matches!(c, ' ' | '\'' | '"'));
                entry.set_item(key, val)?;
            }
        }
        list.append(entry)?;
    }

    Ok(list.unbind())
}

#[pyfunction]
pub fn requote_uri(uri: &str) -> String {
    let unquoted = unquote_unreserved(uri);
    let mut out = String::with_capacity(unquoted.len());
    for &b in unquoted.as_bytes() {
        if is_unreserved(b) || SAFE_WITH_PERCENT.contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0F));
        }
    }
    out
}

#[pyfunction]
pub fn unquote_unreserved(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            let ch = (hi << 4) | lo;
            if is_unreserved(ch) {
                out.push(ch);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_upper(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        _ => (b'A' + (v - 10)) as char,
    }
}

#[pyfunction]
pub fn get_auth_from_url(url: &str) -> (String, String) {
    let Ok(parsed) = Url::parse(url) else {
        return (String::new(), String::new());
    };
    let user = percent_decode(parsed.username());
    let pass = parsed.password().map(percent_decode).unwrap_or_default();
    (user, pass)
}

#[pyfunction]
pub fn urldefragauth(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_owned();
    };
    parsed.set_fragment(None);
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.into()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[pyfunction]
pub fn is_ipv4_address(ip: &str) -> bool {
    ip.parse::<Ipv4Addr>().is_ok()
}

#[pyfunction]
pub fn is_valid_cidr(net: &str) -> bool {
    let Some((ip, mask)) = net.split_once('/') else {
        return false;
    };
    ip.parse::<Ipv4Addr>().is_ok() && mask.parse::<u8>().is_ok_and(|m| m <= 32)
}

#[pyfunction]
pub fn address_in_network(ip: &str, net: &str) -> bool {
    let Ok(addr) = ip.parse::<Ipv4Addr>() else {
        return false;
    };
    let Some((net_ip, mask_str)) = net.split_once('/') else {
        return false;
    };
    let Ok(network) = net_ip.parse::<Ipv4Addr>() else {
        return false;
    };
    let Ok(prefix) = mask_str.parse::<u32>() else {
        return false;
    };
    if prefix > 32 {
        return false;
    }
    let mask = if prefix == 0 {
        0u32
    } else {
        !0u32 << (32 - prefix)
    };
    (u32::from(addr) & mask) == (u32::from(network) & mask)
}

#[pyfunction]
#[pyo3(signature = (url, no_proxy = None))]
pub fn should_bypass_proxies(url: &str, no_proxy: Option<&str>) -> bool {
    let env_val;
    let raw = match no_proxy {
        Some(v) => v,
        None => {
            env_val = std::env::var("no_proxy")
                .or_else(|_| std::env::var("NO_PROXY"))
                .unwrap_or_default();
            &env_val
        }
    };
    if raw.is_empty() {
        return false;
    }
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lower = host.to_ascii_lowercase();

    for entry in raw.split(',') {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        if e == "*" {
            return true;
        }
        if is_valid_cidr(&e) && is_ipv4_address(&host_lower) && address_in_network(&host_lower, &e) {
            return true;
        }
        let stripped = e.trim_start_matches('.');
        if host_lower == stripped || host_lower.ends_with(&format!(".{stripped}")) {
            return true;
        }
    }
    false
}

#[pyfunction]
pub fn select_proxy(url: &str, proxies: Option<&Bound<'_, PyDict>>) -> PyResult<Option<String>> {
    let Some(map) = proxies else {
        return Ok(None);
    };
    let Ok(parsed) = Url::parse(url) else {
        return Ok(None);
    };
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.host_str().unwrap_or("");

    let keys = [
        format!("{scheme}://{host}"),
        scheme,
        format!("all://{host}"),
        "all".to_owned(),
    ];
    for key in &keys {
        if let Some(val) = map.get_item(key)?
            && !val.is_none()
        {
            return Ok(Some(val.extract::<String>()?));
        }
    }
    Ok(None)
}

pub fn append_query_params(url: &mut Url, params: &Bound<'_, PyAny>) -> PyResult<()> {
    if params.is_none() {
        return Ok(());
    }
    if let Ok(s) = params.cast::<PyString>() {
        let qs = s.to_cow()?;
        if !qs.is_empty() {
            let merged = match url.query() {
                Some(existing) if !existing.is_empty() => format!("{existing}&{qs}"),
                _ => qs.into_owned(),
            };
            url.set_query(Some(&merged));
        }
        return Ok(());
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Ok(dict) = params.cast::<PyDict>() {
        for (k, v) in dict.iter() {
            collect_param_value(&k, &v, &mut pairs)?;
        }
    } else {
        for item in params.try_iter()? {
            let item = item?;
            let mut it = item.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                collect_param_value(&k?, &v?, &mut pairs)?;
            }
        }
    }

    if !pairs.is_empty() {
        let mut ser = url.query_pairs_mut();
        for (k, v) in pairs {
            ser.append_pair(&k, &v);
        }
    }
    Ok(())
}

fn collect_param_value(
    k: &Bound<'_, PyAny>,
    v: &Bound<'_, PyAny>,
    out: &mut Vec<(String, String)>,
) -> PyResult<()> {
    if v.is_none() {
        return Ok(());
    }
    let key = py_to_str(k)?;
    if v.is_instance_of::<PyString>() || v.is_instance_of::<pyo3::types::PyBytes>() {
        out.push((key, py_to_str(v)?));
    } else if let Ok(iter) = v.try_iter() {
        for elem in iter {
            let elem = elem?;
            if !elem.is_none() {
                out.push((key.clone(), py_to_str(&elem)?));
            }
        }
    } else {
        out.push((key, py_to_str(v)?));
    }
    Ok(())
}

fn py_to_str(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(s.to_cow()?.into_owned());
    }
    if let Ok(b) = obj.cast::<pyo3::types::PyBytes>() {
        return Ok(String::from_utf8_lossy(b.as_bytes()).into_owned());
    }
    Ok(obj.str()?.to_cow()?.into_owned())
}

pub fn validate_header_pair(name: &str, value: &str) -> Result<(), CoreError> {
    if name.contains('\r') || name.contains('\n') || value.contains('\r') || value.contains('\n') {
        return Err(CoreError::InvalidHeader(format!(
            "Invalid header value for '{name}'"
        )));
    }
    Ok(())
}

use std::collections::HashMap;

#[pyfunction]
#[pyo3(signature = (name="rrequests"))]
pub fn default_user_agent(name: &str) -> String {
    format!("{name}/{}", env!("CARGO_PKG_VERSION"))
}

#[pyfunction]
pub fn default_headers(py: Python<'_>) -> PyResult<crate::structures::CaseInsensitiveDict> {
    crate::structures::CaseInsensitiveDict::from_string_pairs(
        py,
        &[
            ("User-Agent".to_owned(), default_user_agent("rrequests")),
            ("Accept-Encoding".to_owned(), "gzip, deflate, br".to_owned()),
            ("Accept".to_owned(), "*/*".to_owned()),
            ("Connection".to_owned(), "keep-alive".to_owned()),
        ],
    )
}

#[pyfunction]
pub fn get_encoding_from_headers(
    py: Python<'_>,
    headers: &Bound<'_, PyAny>,
) -> PyResult<Option<String>> {
    let mut content_type: Option<String> = None;
    if let Ok(cid) = headers.extract::<PyRef<'_, crate::structures::CaseInsensitiveDict>>() {
        content_type = cid.get_ci(py, "content-type");
    } else if let Ok(items) = headers.call_method0("items") {
        for item in items.try_iter()? {
            let (k, v): (String, String) = item?.extract()?;
            if k.eq_ignore_ascii_case("content-type") {
                content_type = Some(v);
                break;
            }
        }
    }
    let Some(ct) = content_type else {
        return Ok(None);
    };
    let mut parts = ct.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    for param in parts {
        if let Some((k, v)) = param.split_once('=')
            && k.trim().eq_ignore_ascii_case("charset")
        {
            return Ok(Some(
                v.trim().trim_matches(|c| c == '\'' || c == '"').to_owned(),
            ));
        }
    }
    if mime.starts_with("text/") {
        return Ok(Some("ISO-8859-1".to_owned()));
    }
    if mime.contains("application/json") {
        return Ok(Some("utf-8".to_owned()));
    }
    Ok(None)
}

#[pyfunction]
pub fn prepend_scheme_if_needed(url: &str, new_scheme: &str) -> String {
    if url.contains("://") {
        return url.to_owned();
    }
    format!("{new_scheme}://{}", url.trim_start_matches('/'))
}

#[pyfunction]
pub fn check_header_validity(header: &Bound<'_, PyAny>) -> PyResult<()> {
    let mut it = header.try_iter()?;
    let name = it
        .next()
        .ok_or_else(|| pyo3::exceptions::PyValueError::new_err("Expected 2-tuple"))??;
    let value = it
        .next()
        .ok_or_else(|| pyo3::exceptions::PyValueError::new_err("Expected 2-tuple"))??;

    let s_name = if let Ok(s) = name.cast::<PyString>() {
        s.to_cow()?.into_owned()
    } else if let Ok(b) = name.cast::<pyo3::types::PyBytes>() {
        b.as_bytes().iter().map(|&c| c as char).collect()
    } else {
        let ty = name.get_type().name()?;
        return Err(CoreError::InvalidHeader(format!(
            "Header name must be str or bytes, not {ty}"
        ))
        .into());
    };

    let s_val = if let Ok(s) = value.cast::<PyString>() {
        s.to_cow()?.into_owned()
    } else if let Ok(b) = value.cast::<pyo3::types::PyBytes>() {
        b.as_bytes().iter().map(|&c| c as char).collect()
    } else {
        let ty = value.get_type().name()?;
        return Err(CoreError::InvalidHeader(format!(
            "Header value must be str or bytes, not {ty}"
        ))
        .into());
    };

    validate_header_pair(&s_name, &s_val).map_err(Into::into)
}

#[pyfunction]
#[pyo3(signature = (url, no_proxy=None))]
pub fn get_environ_proxies(url: &str, no_proxy: Option<&str>) -> HashMap<String, String> {
    if should_bypass_proxies(url, no_proxy) {
        return HashMap::new();
    }
    let mut proxies = HashMap::new();
    for scheme in ["http", "https", "all"] {
        let lower = format!("{scheme}_proxy");
        let upper = format!("{}_PROXY", scheme.to_ascii_uppercase());
        if let Ok(val) = std::env::var(&lower).or_else(|_| std::env::var(&upper))
            && !val.is_empty()
        {
            proxies.insert(scheme.to_owned(), val);
        }
    }
    proxies
}

#[pyfunction]
#[pyo3(signature = (request_proxies, session_proxies, url, trust_env=true))]
pub fn resolve_proxies(
    request_proxies: Option<&Bound<'_, PyAny>>,
    session_proxies: Option<&Bound<'_, PyAny>>,
    url: &str,
    trust_env: bool,
) -> PyResult<HashMap<String, String>> {
    let mut merged: HashMap<String, String> = if trust_env {
        get_environ_proxies(url, None)
    } else {
        HashMap::new()
    };

    for src in [session_proxies, request_proxies].into_iter().flatten() {
        if !src.is_none()
            && let Ok(items) = src.call_method0("items")
        {
            for item in items.try_iter()? {
                let (k, v): (String, Option<String>) = item?.extract()?;
                if let Some(val) = v {
                    merged.insert(k, val);
                } else {
                    merged.remove(&k);
                }
            }
        }
    }

    let no_proxy = merged.get("no_proxy").cloned();
    if !merged.is_empty() && should_bypass_proxies(url, no_proxy.as_deref()) {
        return Ok(HashMap::new());
    }

    merged.retain(|k, v| !k.eq_ignore_ascii_case("no_proxy") && !v.is_empty());
    Ok(merged)
}

#[pyfunction]
pub fn normalize_target_proxies<'py>(
    py: Python<'py>,
    url: &str,
    proxies: Option<HashMap<String, String>>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    let Some(proxies) = proxies else {
        return Ok(None);
    };
    if proxies.is_empty() {
        return Ok(None);
    }
    let tmp = PyDict::new(py);
    for (k, v) in &proxies {
        tmp.set_item(k, v)?;
    }
    let selected = select_proxy(url, Some(&tmp))?;
    let scheme = Url::parse(url)
        .ok()
        .map(|u| u.scheme().to_ascii_lowercase())
        .unwrap_or_default();
    let out = PyDict::new(py);
    for (k, v) in &proxies {
        let lk = k.to_ascii_lowercase();
        if matches!(
            lk.as_str(),
            "http" | "https" | "all" | "http://" | "https://" | "all://"
        ) {
            out.set_item(lk.trim_end_matches([':', '/']), v)?;
        }
    }
    if let Some(sel) = selected
        && (scheme == "http" || scheme == "https")
    {
        out.set_item(scheme, sel)?;
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

#[pyfunction]
pub fn has_proxy_env() -> bool {
    const KEYS: &[&str] = &[
        "http_proxy",
        "HTTP_PROXY",
        "https_proxy",
        "HTTPS_PROXY",
        "all_proxy",
        "ALL_PROXY",
    ];
    KEYS.iter().any(|k| std::env::var_os(k).is_some())
}

#[pyfunction]
pub fn split_timeout(timeout: &Bound<'_, PyAny>) -> PyResult<(Option<f64>, Option<f64>)> {
    if timeout.is_none() {
        return Ok((None, None));
    }
    if let Ok(t) = timeout.cast::<pyo3::types::PyTuple>() {
        if t.len() != 2 {
            return Err(pyo3::exceptions::PyValueError::new_err(
                "timeout tuple must be (connect_timeout, read_timeout)",
            ));
        }
        let c = t.get_item(0)?;
        let r = t.get_item(1)?;
        let cf = if c.is_none() {
            None
        } else {
            Some(c.extract::<f64>()?)
        };
        let rf = if r.is_none() {
            None
        } else {
            Some(r.extract::<f64>()?)
        };
        return Ok((cf, rf));
    }
    let val = timeout.extract::<f64>()?;
    Ok((Some(val), Some(val)))
}

#[pyfunction]
pub fn to_key_val_list<'py>(
    py: Python<'py>,
    value: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    if value.is_none() {
        return Ok(None);
    }
    if value.is_instance_of::<PyString>()
        || value.is_instance_of::<pyo3::types::PyBytes>()
        || value.is_instance_of::<pyo3::types::PyBool>()
        || value.is_instance_of::<pyo3::types::PyInt>()
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "cannot encode objects that are not 2-tuples",
        ));
    }
    if let Ok(items) = value.call_method0("items") {
        let out = PyList::empty(py);
        for item in items.try_iter()? {
            out.append(item?)?;
        }
        return Ok(Some(out));
    }
    let out = PyList::empty(py);
    for item in value.try_iter()? {
        out.append(item?)?;
    }
    Ok(Some(out))
}

#[pyfunction]
pub fn from_key_val_list<'py>(
    py: Python<'py>,
    value: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if value.is_none() {
        return Ok(None);
    }
    if value.is_instance_of::<PyString>()
        || value.is_instance_of::<pyo3::types::PyBytes>()
        || value.is_instance_of::<pyo3::types::PyBool>()
        || value.is_instance_of::<pyo3::types::PyInt>()
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "cannot encode objects that are not 2-tuples",
        ));
    }
    let out = PyDict::new(py);
    if let Ok(items) = value.call_method0("items") {
        for item in items.try_iter()? {
            let pair = item?;
            let mut it = pair.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                out.set_item(k?, v?)?;
            }
        }
    } else {
        for item in value.try_iter()? {
            let pair = item?;
            let mut it = pair.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                out.set_item(k?, v?)?;
            }
        }
    }
    Ok(Some(out))
}

#[pyfunction]
pub fn guess_filename(obj: &Bound<'_, PyAny>) -> Option<String> {
    let name = obj.getattr("name").ok()?.extract::<String>().ok()?;
    if name.is_empty() || (name.starts_with('<') && name.ends_with('>')) {
        return None;
    }
    std::path::Path::new(&name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
}

#[pyfunction]
pub fn encode_params(data: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(s) = data.cast::<PyString>() {
        return Ok(s.to_cow()?.into_owned());
    }
    if let Ok(b) = data.cast::<pyo3::types::PyBytes>() {
        return Ok(String::from_utf8_lossy(b.as_bytes()).into_owned());
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Ok(items) = data.call_method0("items") {
        for item in items.try_iter()? {
            let pair = item?;
            let mut it = pair.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                collect_param_value(&k?, &v?, &mut pairs)?;
            }
        }
    } else {
        for item in data.try_iter()? {
            let pair = item?;
            let mut it = pair.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                collect_param_value(&k?, &v?, &mut pairs)?;
            }
        }
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(&k, &v);
    }
    Ok(ser.finish())
}

#[pyfunction]
#[pyo3(signature = (request_setting, session_setting, dict_class=None))]
pub fn merge_setting<'py>(
    py: Python<'py>,
    request_setting: &Bound<'py, PyAny>,
    session_setting: &Bound<'py, PyAny>,
    dict_class: Option<&Bound<'py, PyAny>>,
) -> PyResult<Py<PyAny>> {
    if session_setting.is_none() {
        return Ok(request_setting.clone().unbind());
    }
    if request_setting.is_none() {
        return Ok(session_setting.clone().unbind());
    }

    let collections_abc = py.import("collections.abc")?;
    let mapping = collections_abc.getattr("Mapping")?;
    if !session_setting.is_instance(&mapping)? || !request_setting.is_instance(&mapping)? {
        return Ok(request_setting.clone().unbind());
    }

    let cls = match dict_class {
        Some(c) if !c.is_none() => c.clone(),
        _ => py.import("collections")?.getattr("OrderedDict")?,
    };
    let s_list = to_key_val_list(py, session_setting)?
        .map(|l| l.into_any())
        .unwrap_or_else(|| PyList::empty(py).into_any());
    let r_list = to_key_val_list(py, request_setting)?
        .map(|l| l.into_any())
        .unwrap_or_else(|| PyList::empty(py).into_any());

    let merged = cls.call1((s_list,))?;
    merged.call_method1("update", (r_list,))?;

    let mut to_del: Vec<Py<PyAny>> = Vec::new();
    for item in merged.call_method0("items")?.try_iter()? {
        let pair = item?;
        let mut it = pair.try_iter()?;
        if let (Some(k), Some(v)) = (it.next(), it.next())
            && v?.is_none()
        {
            to_del.push(k?.unbind());
        }
    }
    for k in to_del {
        merged.del_item(k.bind(py))?;
    }
    Ok(merged.unbind())
}

#[pyfunction]
#[pyo3(signature = (request_hooks, session_hooks, dict_class=None))]
pub fn merge_hooks<'py>(
    py: Python<'py>,
    request_hooks: Option<&Bound<'py, PyAny>>,
    session_hooks: Option<&Bound<'py, PyAny>>,
    dict_class: Option<&Bound<'py, PyAny>>,
) -> PyResult<Py<PyAny>> {
    let has_session = match session_hooks {
        Some(h) if !h.is_none() => h
            .call_method0("values")
            .ok()
            .and_then(|vals| {
                for v in vals.try_iter().ok()? {
                    if v.ok()?.is_truthy().ok()? {
                        return Some(true);
                    }
                }
                Some(false)
            })
            .unwrap_or(false),
        _ => false,
    };
    let has_request = match request_hooks {
        Some(h) if !h.is_none() => h
            .call_method0("values")
            .ok()
            .and_then(|vals| {
                for v in vals.try_iter().ok()? {
                    if v.ok()?.is_truthy().ok()? {
                        return Some(true);
                    }
                }
                Some(false)
            })
            .unwrap_or(false),
        _ => false,
    };

    if !has_session {
        return Ok(request_hooks
            .filter(|h| !h.is_none())
            .map(|h| h.clone().unbind())
            .unwrap_or_else(|| PyDict::new(py).into_any().unbind()));
    }
    if !has_request {
        return Ok(session_hooks.unwrap().clone().unbind());
    }

    let cls = match dict_class {
        Some(c) if !c.is_none() => c.clone(),
        _ => py.import("collections")?.getattr("OrderedDict")?,
    };
    let merged = cls.call0()?;
    let sh = session_hooks.unwrap();
    let rh = request_hooks.unwrap();

    let mut keys: Vec<String> = Vec::new();
    for src in [sh, rh] {
        for k in src.try_iter()? {
            let ks: String = k?.extract()?;
            if !keys.contains(&ks) {
                keys.push(ks);
            }
        }
    }
    for key in keys {
        let combined = PyList::empty(py);
        for src in [sh, rh] {
            if let Ok(val) = src.call_method1("get", (&key,))
                && !val.is_none()
            {
                if val.is_callable() {
                    combined.append(val)?;
                } else if let Ok(it) = val.try_iter() {
                    for elem in it {
                        combined.append(elem?)?;
                    }
                }
            }
        }
        merged.set_item(key, combined)?;
    }
    Ok(merged.unbind())
}

