use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyDict, PyList, PyString, PyTuple};
use url::Url;

use crate::auth::HTTPBasicAuth;
use crate::errors::CoreError;
use crate::json::{json_dumps, json_loads};
use crate::response::NativeResponse;
use crate::structures::CaseInsensitiveDict;
use crate::utils::{
    check_header_validity, encode_params, get_auth_from_url, guess_filename, parse_header_links,
    requote_uri, to_key_val_list, urldefragauth,
};

const REDIRECT_STATI: &[u16] = &[301, 302, 303, 307, 308];

fn default_hooks_dict<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("response", PyList::empty(py))?;
    Ok(d)
}

fn register_hook_on(
    hooks: &Bound<'_, PyDict>,
    event: &str,
    hook: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let Some(entry) = hooks.get_item(event)? else {
        return Err(PyValueError::new_err(format!(
            "Unsupported event specified, with event name \"{event}\""
        )));
    };
    let list = entry.cast::<PyList>()?;
    if hook.is_callable() {
        list.append(hook)?;
    } else if let Ok(it) = hook.try_iter() {
        for h in it {
            let h = h?;
            if h.is_callable() {
                list.append(h)?;
            }
        }
    }
    Ok(())
}

fn deregister_hook_on(hooks: &Bound<'_, PyDict>, event: &str, hook: &Bound<'_, PyAny>) -> bool {
    let Ok(Some(entry)) = hooks.get_item(event) else {
        return false;
    };
    entry.call_method1("remove", (hook,)).is_ok()
}

fn read_file_bytes<'py>(py: Python<'py>, fileobj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
    if let Ok(b) = fileobj.cast::<PyBytes>() {
        return Ok(b.clone());
    }
    if let Ok(ba) = fileobj.cast::<PyByteArray>() {
        return Ok(PyBytes::new(py, unsafe { ba.as_bytes() }));
    }
    if let Ok(s) = fileobj.cast::<PyString>() {
        return Ok(PyBytes::new(py, s.to_cow()?.as_bytes()));
    }
    if let Ok(read_fn) = fileobj.getattr("read") {
        let raw = read_fn.call0()?;
        if let Ok(s) = raw.cast::<PyString>() {
            return Ok(PyBytes::new(py, s.to_cow()?.as_bytes()));
        }
        if let Ok(b) = raw.cast::<PyBytes>() {
            return Ok(b.clone());
        }
        let b_type = py.get_type::<PyBytes>();
        let converted = b_type.call1((raw,))?;
        return Ok(converted.cast::<PyBytes>()?.clone());
    }
    let s = fileobj.str()?;
    Ok(PyBytes::new(py, s.to_cow()?.as_bytes()))
}

fn encode_multipart_fields<'py>(
    py: Python<'py>,
    files: &Bound<'py, PyAny>,
    data: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyList>> {
    let fields = PyList::empty(py);
    if let Some(d) = data
        && !d.is_none()
        && d.is_truthy()?
    {
        if d.is_instance_of::<PyString>() || d.is_instance_of::<PyBytes>() {
            return Err(PyValueError::new_err(
                "Data must not be a string or bytes when uploading files.",
            ));
        }
        if let Some(kvs) = to_key_val_list(py, d)? {
            for item in kvs.iter() {
                let mut it = item.try_iter()?;
                let (Some(k), Some(vs)) = (it.next(), it.next()) else {
                    continue;
                };
                let k_str = k?.str()?.to_cow()?.into_owned();
                let vs = vs?;
                if vs.is_instance_of::<PyString>()
                    || vs.is_instance_of::<PyBytes>()
                    || vs.try_iter().is_err()
                {
                    if !vs.is_none() {
                        fields.append(("text", k_str, vs.str()?.to_cow()?.into_owned()))?;
                    }
                } else {
                    for v in vs.try_iter()? {
                        let v = v?;
                        if !v.is_none() {
                            fields.append(("text", k_str.clone(), v.str()?.to_cow()?.into_owned()))?;
                        }
                    }
                }
            }
        }
    }

    if let Some(fkvs) = to_key_val_list(py, files)? {
        for item in fkvs.iter() {
            let mut it = item.try_iter()?;
            let (Some(k), Some(v)) = (it.next(), it.next()) else {
                continue;
            };
            let k_str = k?.str()?.to_cow()?.into_owned();
            let v = v?;

            let filename: Option<String>;
            let mut content_type: Option<String> = None;
            let mut part_headers: Vec<(String, String)> = Vec::new();
            let fileobj: Bound<'py, PyAny>;

            if v.is_instance_of::<PyTuple>() || v.is_instance_of::<PyList>() {
                let len = v.len()?;
                if len == 2 {
                    let fn_obj = v.get_item(0)?;
                    filename = if fn_obj.is_none() {
                        None
                    } else {
                        Some(fn_obj.str()?.to_cow()?.into_owned())
                    };
                    fileobj = v.get_item(1)?;
                } else if len == 3 {
                    let fn_obj = v.get_item(0)?;
                    filename = if fn_obj.is_none() {
                        None
                    } else {
                        Some(fn_obj.str()?.to_cow()?.into_owned())
                    };
                    fileobj = v.get_item(1)?;
                    let ct_obj = v.get_item(2)?;
                    content_type = if ct_obj.is_none() {
                        None
                    } else {
                        Some(ct_obj.str()?.to_cow()?.into_owned())
                    };
                } else if len == 4 {
                    let fn_obj = v.get_item(0)?;
                    filename = if fn_obj.is_none() {
                        None
                    } else {
                        Some(fn_obj.str()?.to_cow()?.into_owned())
                    };
                    fileobj = v.get_item(1)?;
                    let ct_obj = v.get_item(2)?;
                    content_type = if ct_obj.is_none() {
                        None
                    } else {
                        Some(ct_obj.str()?.to_cow()?.into_owned())
                    };
                    let hdrs_obj = v.get_item(3)?;
                    if !hdrs_obj.is_none() && hdrs_obj.is_truthy()? {
                        for h_item in hdrs_obj.call_method0("items")?.try_iter()? {
                            let h_pair = h_item?;
                            let mut hit = h_pair.try_iter()?;
                            if let (Some(hk), Some(hv)) = (hit.next(), hit.next()) {
                                part_headers.push((
                                    hk?.str()?.to_cow()?.into_owned(),
                                    hv?.str()?.to_cow()?.into_owned(),
                                ));
                            }
                        }
                    }
                } else {
                    return Err(PyValueError::new_err(format!(
                        "Invalid file tuple length for field '{k_str}'"
                    )));
                }
            } else {
                fileobj = v;
                filename = Some(guess_filename(&fileobj).unwrap_or_else(|| k_str.clone()));
            }

            let payload = read_file_bytes(py, &fileobj)?;
            let tup = (
                "file",
                k_str,
                filename,
                payload,
                content_type,
                part_headers,
            );
            fields.append(tup)?;
        }
    }

    Ok(fields)
}

#[pyclass(subclass, module = "rrequests.models")]
pub struct Request {
    #[pyo3(get, set)]
    pub method: Option<String>,
    #[pyo3(get, set)]
    pub url: Option<String>,
    #[pyo3(get, set)]
    pub headers: Py<PyDict>,
    #[pyo3(get, set)]
    pub files: Py<PyAny>,
    #[pyo3(get, set)]
    pub data: Py<PyAny>,
    #[pyo3(get, set)]
    pub json: Py<PyAny>,
    #[pyo3(get, set)]
    pub params: Py<PyAny>,
    #[pyo3(get, set)]
    pub auth: Py<PyAny>,
    #[pyo3(get, set)]
    pub cookies: Py<PyAny>,
    #[pyo3(get, set)]
    pub hooks: Py<PyDict>,
}

#[pymethods]
impl Request {
    #[new]
    #[pyo3(signature = (
        method=None,
        url=None,
        headers=None,
        files=None,
        data=None,
        params=None,
        auth=None,
        cookies=None,
        hooks=None,
        json=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        py: Python<'_>,
        method: Option<String>,
        url: Option<String>,
        headers: Option<&Bound<'_, PyAny>>,
        files: Option<Py<PyAny>>,
        data: Option<Py<PyAny>>,
        params: Option<Py<PyAny>>,
        auth: Option<Py<PyAny>>,
        cookies: Option<Py<PyAny>>,
        hooks: Option<&Bound<'_, PyAny>>,
        json: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let h_dict = default_hooks_dict(py)?;
        if let Some(hk) = hooks
            && !hk.is_none()
        {
            for item in hk.call_method0("items")?.try_iter()? {
                let pair = item?;
                let mut it = pair.try_iter()?;
                if let (Some(k), Some(v)) = (it.next(), it.next()) {
                    let ks: String = k?.extract()?;
                    register_hook_on(&h_dict, &ks, &v?)?;
                }
            }
        }

        let hdrs = PyDict::new(py);
        if let Some(h) = headers
            && !h.is_none()
        {
            for item in h.call_method0("items")?.try_iter()? {
                let pair = item?;
                let mut it = pair.try_iter()?;
                if let (Some(k), Some(v)) = (it.next(), it.next()) {
                    hdrs.set_item(k?, v?)?;
                }
            }
        }

        Ok(Self {
            method,
            url,
            headers: hdrs.unbind(),
            files: files.unwrap_or_else(|| py.None()),
            data: data.unwrap_or_else(|| PyList::empty(py).into_any().unbind()),
            json: json.unwrap_or_else(|| py.None()),
            params: params.unwrap_or_else(|| PyDict::new(py).into_any().unbind()),
            auth: auth.unwrap_or_else(|| py.None()),
            cookies: cookies.unwrap_or_else(|| py.None()),
            hooks: h_dict.unbind(),
        })
    }

    fn __repr__(&self) -> String {
        match &self.method {
            Some(m) => format!("<Request [{m}]>"),
            None => "<Request [None]>".to_owned(),
        }
    }

    fn register_hook(&self, py: Python<'_>, event: &str, hook: &Bound<'_, PyAny>) -> PyResult<()> {
        register_hook_on(self.hooks.bind(py), event, hook)
    }

    fn deregister_hook(&self, py: Python<'_>, event: &str, hook: &Bound<'_, PyAny>) -> bool {
        deregister_hook_on(self.hooks.bind(py), event, hook)
    }

    pub fn prepare(&self, py: Python<'_>) -> PyResult<Py<PreparedRequest>> {
        let p = Py::new(py, PreparedRequest::new(py)?)?;
        let url_py = match &self.url {
            Some(u) => Some(u.into_pyobject(py)?.into_any()),
            None => None,
        };
        PreparedRequest::prepare(
            p.bind(py),
            py,
            self.method.as_deref(),
            url_py.as_ref(),
            Some(self.headers.bind(py).as_any()),
            Some(self.files.bind(py)),
            Some(self.data.bind(py)),
            Some(self.params.bind(py)),
            Some(self.auth.bind(py)),
            Some(self.cookies.bind(py)),
            Some(self.hooks.bind(py).as_any()),
            Some(self.json.bind(py)),
        )?;
        Ok(p)
    }
}

#[pyclass(subclass, module = "rrequests.models")]
pub struct PreparedRequest {
    #[pyo3(get, set)]
    pub method: Option<String>,
    #[pyo3(get, set)]
    pub url: Option<String>,
    #[pyo3(get, set)]
    pub headers: Py<CaseInsensitiveDict>,
    #[pyo3(get, set)]
    pub _cookies: Py<PyAny>,
    #[pyo3(get, set)]
    pub body: Py<PyAny>,
    #[pyo3(get, set)]
    pub hooks: Py<PyDict>,
    #[pyo3(get, set)]
    pub _body_position: Option<i64>,
    #[pyo3(get, set)]
    pub _native_body_bytes: Option<Py<PyBytes>>,
    #[pyo3(get, set)]
    pub _native_form_fields: Option<Vec<(String, String)>>,
    #[pyo3(get, set)]
    pub _native_multipart: Option<Py<PyList>>,
    #[pyo3(get, set)]
    pub _native_stream_body: Option<Py<PyAny>>,
}

#[pymethods]
impl PreparedRequest {
    #[new]
    pub fn new(py: Python<'_>) -> PyResult<Self> {
        Ok(Self {
            method: None,
            url: None,
            headers: Py::new(py, CaseInsensitiveDict::empty())?,
            _cookies: py.None(),
            body: py.None(),
            hooks: default_hooks_dict(py)?.unbind(),
            _body_position: None,
            _native_body_bytes: None,
            _native_form_fields: None,
            _native_multipart: None,
            _native_stream_body: None,
        })
    }

    #[pyo3(signature = (
        method=None,
        url=None,
        headers=None,
        files=None,
        data=None,
        params=None,
        auth=None,
        cookies=None,
        hooks=None,
        json=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        method: Option<&str>,
        url: Option<&Bound<'_, PyAny>>,
        headers: Option<&Bound<'_, PyAny>>,
        files: Option<&Bound<'_, PyAny>>,
        data: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        hooks: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        {
            let mut m = slf.borrow_mut();
            m.prepare_method(method);
            m.prepare_url(url, params)?;
            m.prepare_headers(py, headers)?;
            m.prepare_cookies(py, cookies)?;
            m.prepare_body(py, data, files, json)?;
            m.prepare_hooks(py, hooks)?;
        }
        let url_str = url.and_then(|u| u.extract::<String>().ok());
        Self::prepare_auth(slf, py, auth, url_str.as_deref())?;
        Ok(())
    }

    fn __repr__(&self) -> String {
        match &self.method {
            Some(m) => format!("<PreparedRequest [{m}]>"),
            None => "<PreparedRequest [None]>".to_owned(),
        }
    }

    pub fn copy(&self, py: Python<'_>) -> PyResult<Self> {
        let new_hdrs = Py::new(py, self.headers.bind(py).borrow().clone_dict(py))?;
        let new_cookies = if self._cookies.is_none(py) {
            py.None()
        } else {
            self._cookies.bind(py).call_method0("copy")?.unbind()
        };
        let new_hooks = PyDict::new(py);
        for (k, v) in self.hooks.bind(py).iter() {
            let lst = PyList::empty(py);
            for elem in v.try_iter()? {
                lst.append(elem?)?;
            }
            new_hooks.set_item(k, lst)?;
        }
        Ok(Self {
            method: self.method.clone(),
            url: self.url.clone(),
            headers: new_hdrs,
            _cookies: new_cookies,
            body: self.body.clone_ref(py),
            hooks: new_hooks.unbind(),
            _body_position: self._body_position,
            _native_body_bytes: self._native_body_bytes.as_ref().map(|b| b.clone_ref(py)),
            _native_form_fields: self._native_form_fields.clone(),
            _native_multipart: self
                ._native_multipart
                .as_ref()
                .map(|m| PyList::new(py, m.bind(py).iter()).map(|l| l.unbind()))
                .transpose()?,
            _native_stream_body: self._native_stream_body.as_ref().map(|s| s.clone_ref(py)),
        })
    }

    #[getter]
    pub fn path_url(&self) -> String {
        let Some(ref u) = self.url else {
            return "/".to_owned();
        };
        match Url::parse(u) {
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
        }
    }

    pub fn prepare_method(&mut self, method: Option<&str>) {
        self.method = method.map(|m| m.to_ascii_uppercase());
    }

    #[pyo3(signature = (url, params=None))]
    pub fn prepare_url(
        &mut self,
        url: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let Some(u_obj) = url else {
            return Ok(());
        };
        if u_obj.is_none() {
            return Ok(());
        }
        let raw = if let Ok(b) = u_obj.cast::<PyBytes>() {
            String::from_utf8_lossy(b.as_bytes()).into_owned()
        } else {
            u_obj.str()?.to_cow()?.into_owned()
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CoreError::MissingSchema("Invalid URL '': No scheme supplied.".to_owned()).into());
        }
        if !trimmed.contains("://") {
            return Err(CoreError::MissingSchema(format!(
                "Invalid URL '{trimmed}': No scheme supplied. Perhaps you meant https://{trimmed}?"
            ))
            .into());
        }
        let mut parsed = Url::parse(trimmed)
            .map_err(|_| CoreError::InvalidUrl(format!("Invalid URL '{trimmed}'")))?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(CoreError::InvalidSchema(format!(
                "No connection adapters were found for '{trimmed}'"
            ))
            .into());
        }
        if parsed.host_str().is_none() {
            return Err(
                CoreError::InvalidUrl(format!("Invalid URL '{trimmed}': No host supplied")).into(),
            );
        }

        if let Some(p) = params
            && !p.is_none()
            && p.is_truthy()?
        {
            let enc = encode_params(p)?;
            if !enc.is_empty() {
                let merged = match parsed.query() {
                    Some(existing) if !existing.is_empty() => format!("{existing}&{enc}"),
                    _ => enc,
                };
                parsed.set_query(Some(&merged));
            }
        }
        self.url = Some(requote_uri(parsed.as_str()));
        Ok(())
    }

    pub fn prepare_headers(
        &mut self,
        py: Python<'_>,
        headers: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let cid = CaseInsensitiveDict::empty();
        if let Some(h) = headers
            && !h.is_none()
        {
            for item in h.call_method0("items")?.try_iter()? {
                let pair = item?;
                let mut it = pair.try_iter()?;
                let (Some(name), Some(value)) = (it.next(), it.next()) else {
                    continue;
                };
                let name = name?;
                let value = value?;
                if value.is_none() {
                    continue;
                }
                let check_tup = PyTuple::new(py, [&name, &value])?;
                check_header_validity(check_tup.as_any())?;
                let s_name = if let Ok(b) = name.cast::<PyBytes>() {
                    b.as_bytes().iter().map(|&c| c as char).collect()
                } else {
                    name.str()?.to_cow()?.into_owned()
                };
                let s_val = if let Ok(b) = value.cast::<PyBytes>() {
                    b.as_bytes().iter().map(|&c| c as char).collect()
                } else {
                    value.str()?.to_cow()?.into_owned()
                };
                cid.insert_pair(py, s_name, s_val)?;
            }
        }
        self.headers = Py::new(py, cid)?;
        Ok(())
    }

    #[pyo3(signature = (data, files, json=None))]
    pub fn prepare_body(
        &mut self,
        py: Python<'_>,
        data: Option<&Bound<'_, PyAny>>,
        files: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        self._native_body_bytes = None;
        self._native_form_fields = None;
        self._native_multipart = None;
        self._native_stream_body = None;
        self.body = py.None();

        let has_data = match data {
            Some(d) if !d.is_none() => d.is_truthy()?,
            _ => false,
        };
        let has_json = matches!(json, Some(j) if !j.is_none());

        if !has_data && has_json {
            let encoded = json_dumps(py, json.unwrap())?;
            {
                let hdrs = self.headers.bind(py).borrow();
                if hdrs.get_ci(py, "content-type").is_none() {
                    hdrs.insert_pair(py, "Content-Type".to_owned(), "application/json".to_owned())?;
                }
            }
            self.body = encoded.clone_ref(py).into_any();
            self._native_body_bytes = Some(encoded);
            return Ok(());
        }

        if let Some(f) = files
            && !f.is_none()
            && f.is_truthy()?
        {
            let mp = encode_multipart_fields(py, f, data)?;
            self._native_multipart = Some(mp.unbind());
            return Ok(());
        }

        let Some(d) = data else {
            return Ok(());
        };
        if d.is_none() {
            return Ok(());
        }
        if (d.is_instance_of::<PyList>() || d.is_instance_of::<PyDict>()) && d.len()? == 0 {
            return Ok(());
        }

        if let Ok(b) = d.cast::<PyBytes>() {
            let owned = b.clone().unbind();
            self.body = owned.clone_ref(py).into_any();
            self._native_body_bytes = Some(owned);
        } else if let Ok(ba) = d.cast::<PyByteArray>() {
            let b = PyBytes::new(py, unsafe { ba.as_bytes() }).unbind();
            self.body = b.clone_ref(py).into_any();
            self._native_body_bytes = Some(b);
        } else if let Ok(s) = d.cast::<PyString>() {
            let b = PyBytes::new(py, s.to_cow()?.as_bytes()).unbind();
            self.body = b.clone_ref(py).into_any();
            self._native_body_bytes = Some(b);
        } else if d.hasattr("read")? {
            self.body = d.clone().unbind();
            self._native_stream_body = Some(d.clone().unbind());
        } else if d.is_instance_of::<PyDict>()
            || d.is_instance_of::<PyList>()
            || d.is_instance_of::<PyTuple>()
            || d.hasattr("items")?
        {
            let mut pairs: Vec<(String, String)> = Vec::new();
            let iter_src = if let Ok(items) = d.call_method0("items") {
                items
            } else {
                d.clone()
            };
            for item in iter_src.try_iter()? {
                let pair = item?;
                let mut it = pair.try_iter()?;
                let (Some(k), Some(vs)) = (it.next(), it.next()) else {
                    continue;
                };
                let k_str = k?.str()?.to_cow()?.into_owned();
                let vs = vs?;
                if vs.is_none() {
                    continue;
                }
                if vs.is_instance_of::<PyString>()
                    || vs.is_instance_of::<PyBytes>()
                    || vs.try_iter().is_err()
                {
                    pairs.push((k_str, vs.str()?.to_cow()?.into_owned()));
                } else {
                    for v in vs.try_iter()? {
                        let v = v?;
                        if !v.is_none() {
                            pairs.push((k_str.clone(), v.str()?.to_cow()?.into_owned()));
                        }
                    }
                }
            }
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in &pairs {
                ser.append_pair(k, v);
            }
            let encoded = ser.finish();
            self._native_form_fields = Some(pairs);
            self.body = encoded.into_pyobject(py)?.into_any().unbind();
            {
                let hdrs = self.headers.bind(py).borrow();
                if hdrs.get_ci(py, "content-type").is_none() {
                    hdrs.insert_pair(
                        py,
                        "Content-Type".to_owned(),
                        "application/x-www-form-urlencoded".to_owned(),
                    )?;
                }
            }
        } else if d.try_iter().is_ok() {
            self.body = d.clone().unbind();
            self._native_stream_body = Some(d.clone().unbind());
        } else {
            let s = d.str()?;
            let b = PyBytes::new(py, s.to_cow()?.as_bytes()).unbind();
            self.body = b.clone_ref(py).into_any();
            self._native_body_bytes = Some(b);
        }

        Ok(())
    }

    #[pyo3(signature = (auth, url=""))]
    pub fn prepare_auth(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        auth: Option<&Bound<'_, PyAny>>,
        url: Option<&str>,
    ) -> PyResult<()> {
        let (has_url_auth, url_u, url_p) = {
            let mut m = slf.borrow_mut();
            let target = m.url.as_deref().or(url).unwrap_or("");
            let (u, p) = get_auth_from_url(target);
            let has = !u.is_empty() || !p.is_empty();
            if has && let Some(ref cur) = m.url {
                m.url = Some(urldefragauth(cur));
            }
            (has, u, p)
        };

        let eff_auth: Option<Py<PyAny>> = match auth {
            Some(a) if !a.is_none() => Some(a.clone().unbind()),
            _ if has_url_auth => {
                let u_py = url_u.into_pyobject(py)?.into_any().unbind();
                let p_py = url_p.into_pyobject(py)?.into_any().unbind();
                let ba = Py::new(py, HTTPBasicAuth::new(u_py, p_py))?;
                Some(ba.into_any())
            }
            _ => None,
        };

        let Some(auth_obj) = eff_auth else {
            return Ok(());
        };
        let bound_auth = auth_obj.bind(py);
        let callable: Bound<'_, PyAny> = if let Ok(tup) = bound_auth.cast::<PyTuple>()
            && tup.len() == 2
        {
            let u = tup.get_item(0)?.unbind();
            let p = tup.get_item(1)?.unbind();
            Py::new(py, HTTPBasicAuth::new(u, p))?.into_bound(py).into_any()
        } else {
            bound_auth.clone()
        };

        let _res = callable.call1((slf,))?;
        Ok(())
    }

    pub fn prepare_cookies(
        &mut self,
        py: Python<'_>,
        cookies: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let cookies_mod = py.import("rrequests.cookies")?;
        let jar_cls = cookies_mod.getattr("RequestsCookieJar")?;
        let jar: Bound<'_, PyAny> = match cookies {
            Some(c) if !c.is_none() => {
                if c.is_instance(&jar_cls)? {
                    c.clone()
                } else if c.is_truthy()? {
                    cookies_mod.call_method1("merge_cookies", (jar_cls.call0()?, c))?
                } else {
                    jar_cls.call0()?
                }
            }
            _ => jar_cls.call0()?
        };
        self._cookies = jar.clone().unbind();

        if let Some(ref url) = self.url
            && jar.is_truthy()?
        {
            let hdr_obj = cookies_mod.call_method1("build_cookie_header", (&jar, url))?;
            if let Ok(hdr) = hdr_obj.extract::<String>()
                && !hdr.is_empty()
            {
                let hdrs = self.headers.bind(py).borrow();
                if hdrs.get_ci(py, "cookie").is_none() {
                    hdrs.insert_pair(py, "Cookie".to_owned(), hdr)?;
                }
            }
        }
        Ok(())
    }

    pub fn prepare_hooks(
        &mut self,
        py: Python<'_>,
        hooks: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        if let Some(hk) = hooks
            && !hk.is_none()
        {
            for item in hk.call_method0("items")?.try_iter()? {
                let pair = item?;
                let mut it = pair.try_iter()?;
                if let (Some(k), Some(v)) = (it.next(), it.next()) {
                    let ks: String = k?.extract()?;
                    register_hook_on(self.hooks.bind(py), &ks, &v?)?;
                }
            }
        }
        Ok(())
    }

    fn register_hook(&self, py: Python<'_>, event: &str, hook: &Bound<'_, PyAny>) -> PyResult<()> {
        register_hook_on(self.hooks.bind(py), event, hook)
    }

    fn deregister_hook(&self, py: Python<'_>, event: &str, hook: &Bound<'_, PyAny>) -> bool {
        deregister_hook_on(self.hooks.bind(py), event, hook)
    }

    fn __getstate__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("method", &self.method)?;
        d.set_item("url", &self.url)?;
        d.set_item("headers", self.headers.bind(py))?;
        d.set_item("_cookies", self._cookies.bind(py))?;
        d.set_item("body", self.body.bind(py))?;
        d.set_item("_body_position", self._body_position)?;
        Ok(d)
    }

    fn __setstate__(&mut self, py: Python<'_>, state: &Bound<'_, PyDict>) -> PyResult<()> {
        if let Some(v) = state.get_item("method")? {
            self.method = v.extract()?;
        }
        if let Some(v) = state.get_item("url")? {
            self.url = v.extract()?;
        }
        if let Some(v) = state.get_item("headers")?
            && let Ok(cid) = v.cast::<CaseInsensitiveDict>()
        {
            self.headers = cid.clone().unbind();
        }
        if let Some(v) = state.get_item("_cookies")? {
            self._cookies = v.unbind();
        }
        if let Some(v) = state.get_item("body")? {
            self.body = v.unbind();
        }
        if let Some(v) = state.get_item("_body_position")? {
            self._body_position = v.extract()?;
        }
        self.hooks = default_hooks_dict(py)?.unbind();
        self._native_body_bytes = None;
        self._native_form_fields = None;
        self._native_multipart = None;
        self._native_stream_body = None;
        Ok(())
    }
}

#[pyclass(subclass, module = "rrequests.models")]
pub struct Response {
    #[pyo3(get, set)]
    pub _native: Option<Py<NativeResponse>>,
    pub _request: Option<Py<PyAny>>,
    #[pyo3(get, set)]
    pub _fast_method: Option<String>,
    #[pyo3(get, set)]
    pub _fast_url: Option<String>,
    #[pyo3(get, set)]
    pub _session: Option<Py<PyAny>>,
    #[pyo3(get, set)]
    pub _hooks: Option<Py<PyAny>>,
    #[pyo3(get, set)]
    pub _send_kwargs: Option<Py<PyDict>>,
    #[pyo3(get, set)]
    pub _resolved: bool,
    pub _status_override: Option<u16>,
    pub _reason_override: Option<String>,
    pub _url_override: Option<String>,
    pub _headers_cache: Option<Py<CaseInsensitiveDict>>,
    pub _cookies_cache: Option<Py<PyAny>>,
    pub _elapsed_cache: Option<Py<PyAny>>,
    #[pyo3(get, set)]
    pub _history_cache: Option<Py<PyList>>,
    pub _encoding_override: Option<String>,
    pub _encoding_set: bool,
    pub _content_cache: Option<Py<PyBytes>>,
    #[pyo3(get, set)]
    pub _content_consumed: bool,
    pub _raw_stream: Option<Py<PyAny>>,
    pub _json_dot_cache: Option<Py<PyAny>>,
}

impl Response {
    pub fn from_fast(
        native: Py<NativeResponse>,
        session: Option<Py<PyAny>>,
        fast_method: String,
        fast_url: String,
        resolved: bool,
    ) -> Self {
        Self {
            _native: Some(native),
            _request: None,
            _fast_method: Some(fast_method),
            _fast_url: Some(fast_url),
            _session: session,
            _hooks: None,
            _send_kwargs: None,
            _resolved: resolved,
            _status_override: None,
            _reason_override: None,
            _url_override: None,
            _headers_cache: None,
            _cookies_cache: None,
            _elapsed_cache: None,
            _history_cache: None,
            _encoding_override: None,
            _encoding_set: false,
            _content_cache: None,
            _content_consumed: false,
            _raw_stream: None,
            _json_dot_cache: None,
        }
    }

    pub fn sync_session_cookies_inner(&self, py: Python<'_>) -> PyResult<()> {
        let (Some(native), Some(session)) = (&self._native, &self._session) else {
            return Ok(());
        };
        let n_ref = native.bind(py).borrow();
        if n_ref.has_set_cookies(py)? {
            let all_sc = n_ref.all_set_cookies(py)?;
            drop(n_ref);
            let cookies_mod = py.import("rrequests.cookies")?;
            let jar = session.bind(py).getattr("cookies")?;
            for (hop_url, hdrs) in all_sc {
                cookies_mod.call_method1("apply_set_cookie_headers", (&jar, hdrs, hop_url))?;
            }
        }
        Ok(())
    }

    pub fn sync_metadata_no_hooks(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<()> {
        Self::ensure_resolved_sync(slf, py, false)
    }

    pub fn ensure_resolved_sync_pub(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        run_hooks: bool,
    ) -> PyResult<()> {
        Self::ensure_resolved_sync(slf, py, run_hooks)
    }

    fn ensure_resolved_sync(slf: &Bound<'_, Self>, py: Python<'_>, run_hooks: bool) -> PyResult<()> {
        let (need, native_opt) = {
            let r = slf.borrow();
            if r._resolved || r._native.is_none() {
                (false, None)
            } else {
                (true, r._native.as_ref().map(|n| n.clone_ref(py)))
            }
        };
        if !need {
            return Ok(());
        }
        if let Some(native) = native_opt {
            native.bind(py).borrow().resolve(py)?;
        }
        let hooks_and_kw: Option<(Py<PyAny>, Option<Py<PyDict>>)> = {
            let mut r = slf.borrow_mut();
            r.sync_session_cookies_inner(py)?;
            r._resolved = true;
            if run_hooks {
                r._hooks
                    .take()
                    .map(|h| (h, r._send_kwargs.as_ref().map(|k| k.clone_ref(py))))
            } else {
                None
            }
        };
        if let Some((hooks, kw_opt)) = hooks_and_kw {
            let hooks_mod = py.import("rrequests.hooks")?;
            let dispatch = hooks_mod.getattr("dispatch_hook")?;
            if let Some(kw) = kw_opt {
                dispatch.call(("response", hooks, slf), Some(kw.bind(py)))?;
            } else {
                dispatch.call1(("response", hooks, slf))?;
            }
        }
        Ok(())
    }
}

#[pymethods]
impl Response {
    #[new]
    #[pyo3(signature = (
        native=None,
        request=None,
        session=None,
        hooks=None,
        send_kwargs=None,
        *,
        fast_method=None,
        fast_url=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        native: Option<Py<NativeResponse>>,
        request: Option<Py<PyAny>>,
        session: Option<Py<PyAny>>,
        hooks: Option<Py<PyAny>>,
        send_kwargs: Option<Py<PyDict>>,
        fast_method: Option<String>,
        fast_url: Option<String>,
    ) -> Self {
        let resolved = native.is_none();
        Self {
            _native: native,
            _request: request,
            _fast_method: fast_method,
            _fast_url: fast_url,
            _session: session,
            _hooks: hooks,
            _send_kwargs: send_kwargs,
            _resolved: resolved,
            _status_override: None,
            _reason_override: None,
            _url_override: None,
            _headers_cache: None,
            _cookies_cache: None,
            _elapsed_cache: None,
            _history_cache: None,
            _encoding_override: None,
            _encoding_set: false,
            _content_cache: None,
            _content_consumed: false,
            _raw_stream: None,
            _json_dot_cache: None,
        }
    }

    #[getter]
    fn request(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if self._request.is_none()
            && let Some(ref url) = self._fast_url
        {
            let mut p = PreparedRequest::new(py)?;
            p.method = Some(
                self._fast_method
                    .clone()
                    .unwrap_or_else(|| "GET".to_owned()),
            );
            p.url = Some(url.clone());
            self._request = Some(Py::new(py, p)?.into_any());
        }
        Ok(self
            ._request
            .as_ref()
            .map(|r| r.clone_ref(py))
            .unwrap_or_else(|| py.None()))
    }

    #[setter]
    fn set_request(&mut self, value: Option<Py<PyAny>>) {
        self._request = value;
    }

    fn _sync_session_cookies(&self, py: Python<'_>) -> PyResult<()> {
        self.sync_session_cookies_inner(py)
    }

    #[pyo3(signature = (*, run_hooks=true))]
    fn _sync_metadata(slf: &Bound<'_, Self>, py: Python<'_>, run_hooks: bool) -> PyResult<()> {
        Self::ensure_resolved_sync(slf, py, run_hooks)
    }

    fn _snapshot(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<Self>> {
        let status = Self::status_code(slf, py)?;
        let reason = Self::reason(slf, py)?;
        let url = Self::url(slf, py)?;
        let headers = Self::headers(slf, py)?;
        let headers_copy = Py::new(py, headers.bind(py).borrow().clone_dict(py))?;
        let cookies = Self::cookies(slf, py)?;
        let cookies_copy = cookies.bind(py).call_method0("copy")?.unbind();
        let elapsed = Self::elapsed(slf, py)?;
        let history = Self::history(slf, py)?;
        let history_copy = PyList::new(py, history.bind(py).iter())?.unbind();
        let encoding = Self::encoding(slf, py)?;
        let content = Self::content(slf, py)?;
        let req = slf.borrow_mut().request(py)?;

        let snap = Self {
            _native: None,
            _request: if req.is_none(py) { None } else { Some(req) },
            _fast_method: None,
            _fast_url: None,
            _session: None,
            _hooks: None,
            _send_kwargs: None,
            _resolved: true,
            _status_override: Some(status),
            _reason_override: Some(reason),
            _url_override: Some(url),
            _headers_cache: Some(headers_copy),
            _cookies_cache: Some(cookies_copy),
            _elapsed_cache: Some(elapsed),
            _history_cache: Some(history_copy),
            _encoding_override: encoding,
            _encoding_set: true,
            _content_cache: Some(content),
            _content_consumed: true,
            _raw_stream: None,
            _json_dot_cache: None,
        };
        Py::new(py, snap)
    }

    fn _adopt(&mut self, py: Python<'_>, other: &Bound<'_, Self>) {
        let o = other.borrow();
        self._native = o._native.as_ref().map(|x| x.clone_ref(py));
        self._request = o._request.as_ref().map(|x| x.clone_ref(py));
        self._fast_method = o._fast_method.clone();
        self._fast_url = o._fast_url.clone();
        self._session = o._session.as_ref().map(|x| x.clone_ref(py));
        self._hooks = o._hooks.as_ref().map(|x| x.clone_ref(py));
        self._send_kwargs = o._send_kwargs.as_ref().map(|x| x.clone_ref(py));
        self._resolved = o._resolved;
        self._status_override = o._status_override;
        self._reason_override = o._reason_override.clone();
        self._url_override = o._url_override.clone();
        self._headers_cache = o._headers_cache.as_ref().map(|x| x.clone_ref(py));
        self._cookies_cache = o._cookies_cache.as_ref().map(|x| x.clone_ref(py));
        self._elapsed_cache = o._elapsed_cache.as_ref().map(|x| x.clone_ref(py));
        self._history_cache = o._history_cache.as_ref().map(|x| x.clone_ref(py));
        self._encoding_override = o._encoding_override.clone();
        self._encoding_set = o._encoding_set;
        self._content_cache = o._content_cache.as_ref().map(|x| x.clone_ref(py));
        self._content_consumed = o._content_consumed;
        self._raw_stream = None;
        self._json_dot_cache = None;
    }

    fn __getstate__<'py>(slf: &Bound<'py, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        Self::ensure_resolved_sync(slf, py, true)?;
        let consumed = slf.borrow()._content_consumed;
        let content = if !consumed {
            Self::content(slf, py)?
        } else {
            slf.borrow()
                ._content_cache
                .as_ref()
                .map(|b| b.clone_ref(py))
                .unwrap_or_else(|| PyBytes::new(py, b"").unbind())
        };
        let d = PyDict::new(py);
        d.set_item("_status_override", Self::status_code(slf, py)?)?;
        d.set_item("_reason_override", Self::reason(slf, py)?)?;
        d.set_item("_url_override", Self::url(slf, py)?)?;
        d.set_item("_headers_cache", Self::headers(slf, py)?)?;
        d.set_item("_cookies_cache", Self::cookies(slf, py)?)?;
        d.set_item("_elapsed_cache", Self::elapsed(slf, py)?)?;
        d.set_item("_history_cache", Self::history(slf, py)?)?;
        d.set_item("_encoding_override", Self::encoding(slf, py)?)?;
        d.set_item("_content_cache", content)?;
        d.set_item("_request", slf.borrow_mut().request(py)?)?;
        Ok(d)
    }

    fn __setstate__(&mut self, state: &Bound<'_, PyDict>) -> PyResult<()> {
        self._native = None;
        self._fast_method = None;
        self._fast_url = None;
        self._session = None;
        self._hooks = None;
        self._send_kwargs = None;
        self._raw_stream = None;
        self._json_dot_cache = None;
        self._resolved = true;
        self._encoding_set = true;
        self._content_consumed = true;

        if let Some(v) = state.get_item("_status_override")? {
            self._status_override = v.extract()?;
        }
        if let Some(v) = state.get_item("_reason_override")? {
            self._reason_override = v.extract()?;
        }
        if let Some(v) = state.get_item("_url_override")? {
            self._url_override = v.extract()?;
        }
        if let Some(v) = state.get_item("_headers_cache")?
            && let Ok(cid) = v.cast::<CaseInsensitiveDict>()
        {
            self._headers_cache = Some(cid.clone().unbind());
        }
        if let Some(v) = state.get_item("_cookies_cache")? {
            self._cookies_cache = Some(v.unbind());
        }
        if let Some(v) = state.get_item("_elapsed_cache")? {
            self._elapsed_cache = Some(v.unbind());
        }
        if let Some(v) = state.get_item("_history_cache")?
            && let Ok(l) = v.cast::<PyList>()
        {
            self._history_cache = Some(l.clone().unbind());
        }
        if let Some(v) = state.get_item("_encoding_override")? {
            self._encoding_override = v.extract()?;
        }
        if let Some(v) = state.get_item("_content_cache")?
            && let Ok(b) = v.cast::<PyBytes>()
        {
            self._content_cache = Some(b.clone().unbind());
        }
        if let Some(v) = state.get_item("_request")? {
            self._request = if v.is_none() { None } else { Some(v.unbind()) };
        }
        Ok(())
    }

    #[getter]
    fn is_ready(&self, py: Python<'_>) -> bool {
        match &self._native {
            None => true,
            Some(n) => n.bind(py).borrow().is_ready(),
        }
    }

    #[getter]
    fn from_cache(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<bool> {
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().from_cache(py),
            None => Ok(false),
        }
    }

    fn __await__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        static AWAIT_FN: std::sync::OnceLock<Py<PyAny>> = std::sync::OnceLock::new();
        let func = if let Some(f) = AWAIT_FN.get() {
            f.bind(py).clone()
        } else {
            let f = py.import("rrequests.models")?.getattr("_await_response")?;
            let _ = AWAIT_FN.set(f.clone().unbind());
            f
        };
        let coro = func.call1((slf,))?;
        Ok(coro.call_method0("__await__")?.unbind())
    }

    fn __repr__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<String> {
        {
            let r = slf.borrow();
            if let Some(ref n) = r._native
                && !r._resolved
                && !n.bind(py).borrow().is_ready()
            {
                return Ok("<Response [pending]>".to_owned());
            }
        }
        let code = Self::status_code(slf, py)?;
        Ok(format!("<Response [{code}]>"))
    }

    fn __bool__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<bool> {
        Self::ok(slf, py)
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> PyResult<()> {
        self.close(py)
    }

    fn __aenter__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod.call_method1("_await_response", (slf,))?.unbind())
    }

    #[pyo3(signature = (*_args))]
    fn __aexit__(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        _args: &Bound<'_, PyTuple>,
    ) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod.call_method1("_aexit_response", (slf,))?.unbind())
    }

    fn __iter__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Self::iter_content(slf, py, Some(128), false)
    }

    #[getter]
    fn raw(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(ref rs) = slf.borrow()._raw_stream {
            return Ok(rs.clone_ref(py));
        }
        let models_mod = py.import("rrequests.models")?;
        let raw_obj = models_mod.call_method1("RawStream", (slf,))?.unbind();
        slf.borrow_mut()._raw_stream = Some(raw_obj.clone_ref(py));
        Ok(raw_obj)
    }

    #[getter]
    pub fn status_code(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<u16> {
        if let Some(code) = slf.borrow()._status_override {
            return Ok(code);
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().status_code(py),
            None => Ok(0),
        }
    }

    #[setter]
    fn set_status_code(&mut self, value: u16) {
        self._status_override = Some(value);
    }

    #[getter]
    pub fn reason(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<String> {
        if let Some(ref reason) = slf.borrow()._reason_override {
            return Ok(reason.clone());
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().reason(py),
            None => Ok(String::new()),
        }
    }

    #[setter]
    fn set_reason(&mut self, value: String) {
        self._reason_override = Some(value);
    }

    #[getter]
    pub fn url(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<String> {
        if let Some(ref u) = slf.borrow()._url_override {
            return Ok(u.clone());
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().url(py),
            None => Ok(String::new()),
        }
    }

    #[setter]
    fn set_url(&mut self, value: String) {
        self._url_override = Some(value);
    }

    #[getter]
    pub fn headers(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<CaseInsensitiveDict>> {
        if let Some(ref h) = slf.borrow()._headers_cache {
            return Ok(h.clone_ref(py));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let cid = {
            let r = slf.borrow();
            match &r._native {
                Some(n) => n.bind(py).borrow().headers_dict(py)?,
                None => CaseInsensitiveDict::empty(),
            }
        };
        let py_cid = Py::new(py, cid)?;
        slf.borrow_mut()._headers_cache = Some(py_cid.clone_ref(py));
        Ok(py_cid)
    }

    #[setter]
    fn set_headers(&mut self, py: Python<'_>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let cid = if let Ok(existing) = value.cast::<CaseInsensitiveDict>() {
            existing.clone().unbind()
        } else {
            Py::new(py, CaseInsensitiveDict::new(py, Some(value), None)?)?
        };
        self._headers_cache = Some(cid);
        Ok(())
    }

    #[getter]
    pub fn cookies(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(ref c) = slf.borrow()._cookies_cache {
            return Ok(c.clone_ref(py));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let cookies_mod = py.import("rrequests.cookies")?;
        let jar = cookies_mod.call_method0("RequestsCookieJar")?;
        let sc_and_url = {
            let r = slf.borrow();
            if let Some(ref n) = r._native {
                let nb = n.bind(py).borrow();
                let sc = nb.set_cookies(py)?;
                if !sc.is_empty() {
                    Some((sc, nb.url(py)?))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((sc, url)) = sc_and_url {
            cookies_mod.call_method1("apply_set_cookie_headers", (&jar, sc, url))?;
        }
        let jar_py = jar.unbind();
        slf.borrow_mut()._cookies_cache = Some(jar_py.clone_ref(py));
        Ok(jar_py)
    }

    #[getter]
    pub fn elapsed(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(ref e) = slf.borrow()._elapsed_cache {
            return Ok(e.clone_ref(py));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let secs = {
            let r = slf.borrow();
            match &r._native {
                Some(n) => n.bind(py).borrow().elapsed_secs(py)?,
                None => 0.0,
            }
        };
        let dt_mod = py.import("datetime")?;
        let td = dt_mod.call_method1("timedelta", (0, secs))?.unbind();
        slf.borrow_mut()._elapsed_cache = Some(td.clone_ref(py));
        Ok(td)
    }

    #[getter]
    pub fn history(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyList>> {
        if let Some(ref h) = slf.borrow()._history_cache {
            return Ok(h.clone_ref(py));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let list = PyList::empty(py);
        let hops = {
            let r = slf.borrow();
            match &r._native {
                Some(n) => Some((
                    n.bind(py).borrow().history(py)?,
                    r._request.as_ref().map(|x| x.clone_ref(py)),
                    r._session.as_ref().map(|x| x.clone_ref(py)),
                )),
                None => None,
            }
        };
        if let Some((native_hops, req, sess)) = hops {
            for h in native_hops {
                let mut hop_resp = Self::new(
                    Some(Py::new(py, h)?),
                    req.as_ref().map(|x| x.clone_ref(py)),
                    sess.as_ref().map(|x| x.clone_ref(py)),
                    None,
                    None,
                    None,
                    None,
                );
                hop_resp._resolved = true;
                list.append(Py::new(py, hop_resp)?)?;
            }
        }
        let list_py = list.unbind();
        slf.borrow_mut()._history_cache = Some(list_py.clone_ref(py));
        Ok(list_py)
    }

    #[getter]
    pub fn encoding(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Option<String>> {
        {
            let r = slf.borrow();
            if r._encoding_set {
                return Ok(r._encoding_override.clone());
            }
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().header_encoding(py),
            None => Ok(None),
        }
    }

    #[setter]
    fn set_encoding(&mut self, value: Option<String>) {
        self._encoding_override = value;
        self._encoding_set = true;
    }

    #[getter]
    fn apparent_encoding(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<String> {
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        if let Some(ref n) = r._native {
            return n.bind(py).borrow().apparent_encoding(py);
        }
        if let Some(ref b) = r._content_cache {
            if std::str::from_utf8(b.as_bytes(py)).is_ok() {
                return Ok("UTF-8".to_owned());
            }
            return Ok("ISO-8859-1".to_owned());
        }
        Ok("UTF-8".to_owned())
    }

    #[getter]
    pub fn ok(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<bool> {
        if let Some(code) = slf.borrow()._status_override {
            return Ok(code < 400);
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().ok(py),
            None => Ok(true),
        }
    }

    #[getter]
    pub fn is_redirect(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<bool> {
        let has_override = {
            let r = slf.borrow();
            r._headers_cache.is_some() || r._status_override.is_some()
        };
        if has_override {
            let hdrs = Self::headers(slf, py)?;
            let has_loc = hdrs.bind(py).borrow().get_ci(py, "location").is_some();
            let code = Self::status_code(slf, py)?;
            return Ok(has_loc && REDIRECT_STATI.contains(&code));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().is_redirect(py),
            None => Ok(false),
        }
    }

    #[getter]
    pub fn is_permanent_redirect(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<bool> {
        let has_override = {
            let r = slf.borrow();
            r._headers_cache.is_some() || r._status_override.is_some()
        };
        if has_override {
            let hdrs = Self::headers(slf, py)?;
            let has_loc = hdrs.bind(py).borrow().get_ci(py, "location").is_some();
            let code = Self::status_code(slf, py)?;
            return Ok(has_loc && matches!(code, 301 | 308));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let r = slf.borrow();
        match &r._native {
            Some(n) => n.bind(py).borrow().is_permanent_redirect(py),
            None => Ok(false),
        }
    }

    #[getter]
    fn next(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if !Self::is_redirect(slf, py)? {
            return Ok(py.None());
        }
        let req = slf.borrow_mut().request(py)?;
        if req.is_none(py) {
            return Ok(py.None());
        }
        let nxt = req.bind(py).call_method0("copy")?;
        let base_url = Self::url(slf, py)?;
        let hdrs = Self::headers(slf, py)?;
        let loc = hdrs
            .bind(py)
            .borrow()
            .get_ci(py, "location")
            .unwrap_or_default();
        let joined = Url::parse(&base_url)
            .ok()
            .and_then(|b| b.join(&loc).ok())
            .map(|u| u.to_string())
            .unwrap_or(loc);
        nxt.setattr("url", joined)?;
        Ok(nxt.unbind())
    }

    #[getter]
    pub fn content(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        if let Some(ref b) = slf.borrow()._content_cache {
            return Ok(b.clone_ref(py));
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let native_opt = slf.borrow()._native.as_ref().map(|n| n.clone_ref(py));
        let Some(native) = native_opt else {
            return Ok(PyBytes::new(py, b"").unbind());
        };
        let bytes = native.bind(py).borrow().content(py)?;
        let mut r = slf.borrow_mut();
        r._content_cache = Some(bytes.clone_ref(py));
        r._content_consumed = true;
        Ok(bytes)
    }

    #[getter]
    pub fn text(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<String> {
        let cached = slf.borrow()._content_cache.as_ref().map(|b| b.clone_ref(py));
        if let Some(bytes) = cached {
            let enc = Self::encoding(slf, py)?.unwrap_or_else(|| "utf-8".to_owned());
            let decoded = bytes.bind(py).call_method1("decode", (enc, "replace"))?;
            return decoded.extract();
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        let (native_opt, enc_override) = {
            let r = slf.borrow();
            (
                r._native.as_ref().map(|n| n.clone_ref(py)),
                if r._encoding_set {
                    r._encoding_override.clone()
                } else {
                    None
                },
            )
        };
        match native_opt {
            Some(native) => native.bind(py).borrow().text(py, enc_override.as_deref()),
            None => Ok(String::new()),
        }
    }

    #[pyo3(signature = (**kwargs))]
    pub fn json(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let has_kwargs = kwargs.is_some_and(|k| !k.is_empty());
        if !has_kwargs {
            let fast_native = {
                let r = slf.borrow();
                if r._content_cache.is_none() {
                    r._native.as_ref().map(|n| n.clone_ref(py))
                } else {
                    None
                }
            };
            if let Some(native) = fast_native {
                if !slf.borrow()._resolved {
                    Self::ensure_resolved_sync(slf, py, true)?;
                }
                return native.bind(py).borrow().json(py).map_err(|e| {
                    enrich_response_error(slf, py, e)
                });
            }
        }
        Self::ensure_resolved_sync(slf, py, true)?;
        if has_kwargs {
            let txt = Self::text(slf, py)?;
            let stdlib_json = py.import("json")?;
            match stdlib_json.getattr("loads")?.call((&txt,), kwargs) {
                Ok(v) => return Ok(v.unbind()),
                Err(e) => {
                    let exc_mod = py.import("rrequests.exceptions")?;
                    let jde = exc_mod.getattr("JSONDecodeError")?;
                    let err = PyErr::from_value(jde.call1((e.to_string(), txt, 0))?);
                    return Err(enrich_response_error(slf, py, err));
                }
            }
        }
        if let Some(ref cached) = slf.borrow()._content_cache {
            return json_loads(py, cached.as_bytes(py))
                .map_err(|e| enrich_response_error(slf, py, e));
        }
        let exc_mod = py.import("rrequests.exceptions")?;
        let jde = exc_mod.getattr("JSONDecodeError")?;
        Err(enrich_response_error(
            slf,
            py,
            PyErr::from_value(jde.call1(("Empty response", "", 0))?),
        ))
    }

    #[pyo3(signature = (**kwargs))]
    fn try_json(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        crate::result::py_result_to_result_obj(py, Self::json(slf, py, kwargs))
    }

    fn aread(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod.call_method1("_aread_response", (slf,))?.unbind())
    }

    fn atext(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod.call_method1("_atext_response", (slf,))?.unbind())
    }

    #[pyo3(signature = (**kwargs))]
    fn ajson(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        let func = models_mod.getattr("_ajson_response")?;
        Ok(func.call((slf,), kwargs)?.unbind())
    }

    #[pyo3(signature = (chunk_size=1, decode_unicode=false))]
    fn iter_content(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        chunk_size: Option<isize>,
        decode_unicode: bool,
    ) -> PyResult<Py<PyAny>> {
        Self::ensure_resolved_sync(slf, py, true)?;
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod
            .call_method1("_iter_content", (slf, chunk_size, decode_unicode))?
            .unbind())
    }

    #[pyo3(signature = (chunk_size=512, decode_unicode=false, delimiter=None))]
    fn iter_lines(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        chunk_size: Option<isize>,
        decode_unicode: bool,
        delimiter: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod
            .call_method1("_iter_lines", (slf, chunk_size, decode_unicode, delimiter))?
            .unbind())
    }

    #[pyo3(signature = (chunk_size=8192, decode_unicode=false))]
    fn aiter_content(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        chunk_size: Option<isize>,
        decode_unicode: bool,
    ) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod
            .call_method1("_aiter_content", (slf, chunk_size, decode_unicode))?
            .unbind())
    }

    #[pyo3(signature = (chunk_size=8192, decode_unicode=false, delimiter=None))]
    fn aiter_lines(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        chunk_size: Option<isize>,
        decode_unicode: bool,
        delimiter: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let models_mod = py.import("rrequests.models")?;
        Ok(models_mod
            .call_method1("_aiter_lines", (slf, chunk_size, decode_unicode, delimiter))?
            .unbind())
    }

    #[getter]
    fn links<'py>(slf: &Bound<'py, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let hdrs = Self::headers(slf, py)?;
        let link_hdr = hdrs.bind(py).borrow().get_ci(py, "link");
        let resolved = PyDict::new(py);
        if let Some(h) = link_hdr {
            let parsed = parse_header_links(py, &h)?;
            for item in parsed.bind(py).iter() {
                if let Ok(link) = item.cast::<PyDict>() {
                    let key = link
                        .get_item("rel")?
                        .filter(|v| !v.is_none())
                        .or(link.get_item("url")?);
                    if let Some(k) = key {
                        resolved.set_item(k, link)?;
                    }
                }
            }
        }
        Ok(resolved)
    }

    fn raise_for_status(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<()> {
        let code = Self::status_code(slf, py)?;
        if (400..600).contains(&code) {
            let reason = Self::reason(slf, py)?;
            let url = Self::url(slf, py)?;
            let kind = if code < 500 { "Client" } else { "Server" };
            let msg = format!("{code} {kind} Error: {reason} for url: {url}");
            let exc_mod = py.import("rrequests.exceptions")?;
            let http_err = exc_mod.getattr("HTTPError")?;
            let kw = PyDict::new(py);
            kw.set_item("response", slf)?;
            return Err(PyErr::from_value(http_err.call((msg,), Some(&kw))?));
        }
        Ok(())
    }

    /// Rust `reqwest::Response::error_for_status` equivalent: returns `Ok(self)`
    /// for 1xx–3xx responses or `Err(HTTPError)` for 4xx/5xx responses without raising.
    fn error_for_status(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match Self::raise_for_status(slf, py) {
            Ok(()) => Ok(Py::new(
                py,
                crate::result::PyOk {
                    value: slf.clone().into_any().unbind(),
                },
            )?
            .into_any()),
            Err(py_err) => Ok(Py::new(
                py,
                crate::result::PyErrResult {
                    error: py_err.into_value(py).into_any(),
                },
            )?
            .into_any()),
        }
    }

    #[getter]
    fn j(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if let Some(ref cached) = slf.borrow()._json_dot_cache {
            return Ok(cached.clone_ref(py));
        }
        let parsed = Self::json(slf, py, None)?;
        static WRAP_FN: std::sync::OnceLock<Py<PyAny>> = std::sync::OnceLock::new();
        let wrap = if let Some(f) = WRAP_FN.get() {
            f.bind(py).clone()
        } else {
            let f = py.import("rrequests.models")?.getattr("_wrap_json")?;
            let _ = WRAP_FN.set(f.clone().unbind());
            f
        };
        let wrapped = wrap.call1((parsed,))?.unbind();
        slf.borrow_mut()._json_dot_cache = Some(wrapped.clone_ref(py));
        Ok(wrapped)
    }

    fn __getattr__(slf: &Bound<'_, Self>, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        if name.starts_with('_') {
            return Err(pyo3::exceptions::PyAttributeError::new_err(format!(
                "'Response' object has no attribute '{name}'"
            )));
        }
        let Ok(wrapped) = Self::j(slf, py) else {
            return Err(pyo3::exceptions::PyAttributeError::new_err(format!(
                "'Response' object has no attribute '{name}'"
            )));
        };
        let obj = wrapped.bind(py);
        if obj.is_instance_of::<PyDict>()
            && let Ok(val) = obj.get_item(name)
        {
            return Ok(val.unbind());
        }
        Err(pyo3::exceptions::PyAttributeError::new_err(format!(
            "'Response' object has no attribute '{name}'"
        )))
    }

    fn __getitem__(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let wrapped = Self::j(slf, py)?;
        Ok(wrapped.bind(py).get_item(key)?.unbind())
    }

    pub fn close(&self, py: Python<'_>) -> PyResult<()> {
        if let Some(ref n) = self._native {
            n.bind(py).borrow().close(py)?;
        }
        Ok(())
    }
}

fn enrich_response_error(slf: &Bound<'_, Response>, py: Python<'_>, err: PyErr) -> PyErr {
    let val = err.value(py);
    if let Ok(url) = Response::url(slf, py)
        && !url.is_empty()
    {
        let _ = val.setattr("url", url);
    }
    if let Some(ref m) = slf.borrow()._fast_method {
        let _ = val.setattr("method", m.as_str());
    }
    if let Ok(code) = Response::status_code(slf, py)
        && code > 0
    {
        let _ = val.setattr("status_code", code);
    }
    let _ = val.setattr("response", slf);
    err
}
