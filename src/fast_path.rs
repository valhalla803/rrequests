use std::sync::{Arc, Mutex};

use http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE};
use http::{HeaderMap, HeaderName, HeaderValue};
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyDict, PyList, PyString, PyTuple};

use crate::auth::format_basic_auth;
use crate::errors::CoreError;
use crate::json::py_to_json_bytes;
use crate::request::{RequestBody, RequestSpec, RetryPolicy, parse_and_validate_url, parse_method};
use crate::structures::CaseInsensitiveDict;
use crate::utils::{append_query_params, get_auth_from_url, urldefragauth, validate_header_pair};

#[allow(clippy::too_many_arguments)]
pub fn build_fast_request_spec(
    py: Python<'_>,
    method: &str,
    url: &str,
    session_headers: Option<&Bound<'_, CaseInsensitiveDict>>,
    request_headers: Option<&Bound<'_, PyAny>>,
    session_params: Option<&Bound<'_, PyAny>>,
    request_params: Option<&Bound<'_, PyAny>>,
    data: Option<&Bound<'_, PyAny>>,
    json_obj: Option<&Bound<'_, PyAny>>,
    multipart_fields: Option<&Bound<'_, PyList>>,
    auth_pair: Option<(String, String)>,
    cookie_header: Option<String>,
    read_timeout: Option<std::time::Duration>,
    allow_redirects: bool,
    max_redirects: usize,
    stream: bool,
    retry: Option<RetryPolicy>,
) -> PyResult<RequestSpec> {
    let parsed_method = parse_method(method).map_err(|e| e.into_py_err(py))?;
    let mut parsed_url = parse_and_validate_url(url).map_err(|e| e.into_py_err(py))?;

    if let Some(sp) = session_params {
        append_query_params(&mut parsed_url, sp)?;
    }
    if let Some(rp) = request_params {
        append_query_params(&mut parsed_url, rp)?;
    }

    // Extract & strip embedded URL credentials (`http://user:pass@host`) without re-parsing.
    let effective_auth = if !parsed_url.username().is_empty() || parsed_url.password().is_some() {
        let url_str_before = parsed_url.as_str().to_owned();
        let url_auth = get_auth_from_url(&url_str_before);
        let stripped = urldefragauth(&url_str_before);
        if let Ok(clean_url) = url::Url::parse(&stripped) {
            parsed_url = clean_url;
        }
        auth_pair.or(Some(url_auth))
    } else {
        auth_pair
    };

    // Clone the pre-built HeaderMap directly from Session's CaseInsensitiveDict cache.
    let mut headers: HeaderMap = match session_headers {
        Some(sh) => sh.borrow().to_header_map(py)?,
        None => HeaderMap::new(),
    };

    if let Some(rh) = request_headers
        && !rh.is_none()
    {
        merge_headers_from_py(py, &mut headers, rh)?;
    }

    if let Some((user, pass)) = effective_auth {
        let auth_val = HeaderValue::from_str(&format_basic_auth(&user, &pass))
            .map_err(|e| CoreError::InvalidHeader(e.to_string()).into_py_err(py))?;
        headers.insert(AUTHORIZATION, auth_val);
    }

    if let Some(ch) = cookie_header
        && !ch.is_empty()
        && !headers.contains_key(COOKIE)
    {
        let cookie_val = HeaderValue::from_str(&ch)
            .map_err(|e| CoreError::InvalidHeader(e.to_string()).into_py_err(py))?;
        headers.insert(COOKIE, cookie_val);
    }

    let body = build_body_from_py(py, data, json_obj, multipart_fields, &mut headers)?;

    Ok(RequestSpec {
        method: parsed_method,
        url: parsed_url,
        headers,
        body,
        read_timeout,
        allow_redirects,
        max_redirects,
        stream,
        retry,
    })
}

fn insert_header_pair(
    py: Python<'_>,
    headers: &mut HeaderMap,
    name: &str,
    val: &str,
) -> PyResult<()> {
    validate_header_pair(name, val).map_err(|e| e.into_py_err(py))?;
    let h_name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
        CoreError::InvalidHeader(format!("Invalid header name '{name}': {e}")).into_py_err(py)
    })?;
    let h_val = HeaderValue::from_str(val).map_err(|e| {
        CoreError::InvalidHeader(format!("Invalid header value for '{name}': {e}")).into_py_err(py)
    })?;
    headers.insert(h_name, h_val);
    Ok(())
}

fn remove_header_ci(headers: &mut HeaderMap, name: &str) {
    if let Ok(h_name) = HeaderName::from_bytes(name.as_bytes()) {
        headers.remove(h_name);
    }
}

fn merge_headers_from_py(
    py: Python<'_>,
    headers: &mut HeaderMap,
    obj: &Bound<'_, PyAny>,
) -> PyResult<()> {
    if let Ok(ci) = obj.extract::<PyRef<'_, CaseInsensitiveDict>>() {
        let extra = ci.to_header_map(py)?;
        for (k, v) in extra.iter() {
            headers.insert(k.clone(), v.clone());
        }
        return Ok(());
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        for (k, v) in dict.iter() {
            let name = header_token_to_str(py, &k)?;
            if v.is_none() {
                remove_header_ci(headers, &name);
            } else {
                let val = header_token_to_str(py, &v)?;
                insert_header_pair(py, headers, &name, &val)?;
            }
        }
        return Ok(());
    }
    if obj.hasattr("items")? {
        for pair in obj.call_method0("items")?.try_iter()? {
            let pair = pair?;
            let tup = pair.cast::<PyTuple>()?;
            let name = header_token_to_str(py, &tup.get_item(0)?)?;
            let val_obj = tup.get_item(1)?;
            if val_obj.is_none() {
                remove_header_ci(headers, &name);
            } else {
                let val = header_token_to_str(py, &val_obj)?;
                insert_header_pair(py, headers, &name, &val)?;
            }
        }
    }
    Ok(())
}

fn header_token_to_str(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(s.to_cow()?.into_owned());
    }
    if let Ok(b) = obj.cast::<PyBytes>() {
        return Ok(b.as_bytes().iter().map(|&c| c as char).collect());
    }
    Err(CoreError::InvalidHeader(format!(
        "Header value must be str or bytes, not {}",
        obj.get_type().name()?
    ))
    .into_py_err(py))
}

fn build_body_from_py(
    _py: Python<'_>,
    data: Option<&Bound<'_, PyAny>>,
    json_obj: Option<&Bound<'_, PyAny>>,
    multipart_fields: Option<&Bound<'_, PyList>>,
    headers: &mut HeaderMap,
) -> PyResult<RequestBody> {
    let data_is_empty = match data {
        None => true,
        Some(d) if d.is_none() => true,
        Some(d) => {
            if let Ok(dict) = d.cast::<PyDict>() {
                dict.is_empty()
            } else if let Ok(list) = d.cast::<PyList>() {
                list.is_empty()
            } else {
                false
            }
        }
    };

    if data_is_empty
        && let Some(j) = json_obj
        && !j.is_none()
    {
        if !headers.contains_key(CONTENT_TYPE) {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        return Ok(RequestBody::Json(bytes::Bytes::from(py_to_json_bytes(j)?)));
    }

    if let Some(mf) = multipart_fields {
        return Ok(RequestBody::Multipart(crate::client::extract_multipart_fields(mf)?));
    }

    let Some(d) = data else {
        return Ok(RequestBody::Empty);
    };
    if d.is_none() || data_is_empty {
        return Ok(RequestBody::Empty);
    }

    if let Ok(b) = d.cast::<PyBytes>() {
        return Ok(RequestBody::Raw(bytes::Bytes::copy_from_slice(b.as_bytes())));
    }
    if let Ok(ba) = d.cast::<PyByteArray>() {
        return Ok(RequestBody::Raw(bytes::Bytes::from(ba.to_vec())));
    }
    if let Ok(s) = d.cast::<PyString>() {
        return Ok(RequestBody::Raw(bytes::Bytes::copy_from_slice(
            s.to_cow()?.as_bytes(),
        )));
    }
    if d.hasattr("read")? {
        return Ok(RequestBody::Stream(Arc::new(Mutex::new(Some(
            d.clone().unbind(),
        )))));
    }
    if let Ok(dict) = d.cast::<PyDict>() {
        let mut pairs = Vec::with_capacity(dict.len());
        for (k, v) in dict.iter() {
            collect_form_pairs(&k, &v, &mut pairs)?;
        }
        return Ok(RequestBody::Form(pairs));
    }
    if d.is_instance_of::<PyList>() || d.is_instance_of::<PyTuple>() {
        let mut pairs = Vec::new();
        for item in d.try_iter()? {
            let item = item?;
            let mut it = item.try_iter()?;
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                collect_form_pairs(&k?, &v?, &mut pairs)?;
            }
        }
        return Ok(RequestBody::Form(pairs));
    }
    if d.hasattr("__iter__")? {
        return Ok(RequestBody::Stream(Arc::new(Mutex::new(Some(
            d.clone().unbind(),
        )))));
    }

    Ok(RequestBody::Raw(bytes::Bytes::copy_from_slice(
        d.str()?.to_cow()?.as_bytes(),
    )))
}

fn collect_form_pairs(
    k: &Bound<'_, PyAny>,
    v: &Bound<'_, PyAny>,
    out: &mut Vec<(String, String)>,
) -> PyResult<()> {
    if v.is_none() {
        return Ok(());
    }
    let key = k.str()?.to_cow()?.into_owned();
    if v.is_instance_of::<PyString>() || v.is_instance_of::<PyBytes>() {
        let val = if let Ok(s) = v.cast::<PyString>() {
            s.to_cow()?.into_owned()
        } else {
            String::from_utf8_lossy(v.cast::<PyBytes>()?.as_bytes()).into_owned()
        };
        out.push((key, val));
    } else if let Ok(iter) = v.try_iter() {
        for elem in iter {
            let elem = elem?;
            if !elem.is_none() {
                out.push((key.clone(), elem.str()?.to_cow()?.into_owned()));
            }
        }
    } else {
        out.push((key, v.str()?.to_cow()?.into_owned()));
    }
    Ok(())
}
