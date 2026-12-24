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
        let qs = s.to_str()?;
        if !qs.is_empty() {
            let merged = match url.query() {
                Some(existing) if !existing.is_empty() => format!("{existing}&{qs}"),
                _ => qs.to_owned(),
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
        return Ok(s.to_str()?.to_owned());
    }
    if let Ok(b) = obj.cast::<pyo3::types::PyBytes>() {
        return Ok(String::from_utf8_lossy(b.as_bytes()).into_owned());
    }
    Ok(obj.str()?.to_str()?.to_owned())
}

pub fn validate_header_pair(name: &str, value: &str) -> Result<(), CoreError> {
    if name.contains('\r') || name.contains('\n') || value.contains('\r') || value.contains('\n') {
        return Err(CoreError::InvalidHeader(format!(
            "Invalid header value for '{name}'"
        )));
    }
    Ok(())
}
