use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyTuple};

use crate::adapters::HTTPAdapter;
use crate::auth::{HTTPBasicAuth, HTTPProxyAuth};
use crate::client::NativeClient;
use crate::errors::CoreError;
use crate::models::{PreparedRequest, Request, Response};
use crate::structures::CaseInsensitiveDict;
use crate::utils::{
    default_headers, has_proxy_env, merge_hooks, merge_setting, normalize_target_proxies,
    resolve_proxies, split_timeout,
};

static AUTO_ASYNC: AtomicBool = AtomicBool::new(false);
static SHARED_CLIENT: OnceLock<Py<NativeClient>> = OnceLock::new();
static DEFAULT_HEADERS: OnceLock<Py<CaseInsensitiveDict>> = OnceLock::new();

#[pyfunction]
pub fn get_auto_async() -> bool {
    AUTO_ASYNC.load(Ordering::Relaxed)
}

#[pyfunction]
pub fn set_auto_async(enabled: bool) {
    AUTO_ASYNC.store(enabled, Ordering::Relaxed);
}

fn shared_client(py: Python<'_>) -> PyResult<Py<NativeClient>> {
    if let Some(c) = SHARED_CLIENT.get() {
        return Ok(c.clone_ref(py));
    }
    let client = Py::new(py, NativeClient::new(py)?)?;
    let _ = SHARED_CLIENT.set(client.clone_ref(py));
    Ok(client)
}

fn cached_default_headers(py: Python<'_>) -> PyResult<Py<CaseInsensitiveDict>> {
    if let Some(h) = DEFAULT_HEADERS.get() {
        return Ok(h.clone_ref(py));
    }
    let hdrs = Py::new(py, default_headers(py)?)?;
    let _ = DEFAULT_HEADERS.set(hdrs.clone_ref(py));
    Ok(hdrs)
}

fn extract_basic_auth_pair(py: Python<'_>, auth: &Bound<'_, PyAny>) -> PyResult<Option<(String, String)>> {
    if auth.is_none() {
        return Ok(None);
    }
    if let Ok(tup) = auth.cast::<PyTuple>()
        && tup.len() == 2
    {
        let u = tup.get_item(0)?;
        let p = tup.get_item(1)?;
        let us = if let Ok(b) = u.cast::<PyBytes>() {
            b.as_bytes().iter().map(|&c| c as char).collect()
        } else {
            u.str()?.to_cow()?.into_owned()
        };
        let ps = if let Ok(b) = p.cast::<PyBytes>() {
            b.as_bytes().iter().map(|&c| c as char).collect()
        } else {
            p.str()?.to_cow()?.into_owned()
        };
        return Ok(Some((us, ps)));
    }
    if auth.is_instance_of::<HTTPBasicAuth>() && !auth.is_instance_of::<HTTPProxyAuth>() {
        let ba = auth.extract::<PyRef<'_, HTTPBasicAuth>>()?;
        let u = ba.username.bind(py);
        let p = ba.password.bind(py);
        let us = if let Ok(b) = u.cast::<PyBytes>() {
            b.as_bytes().iter().map(|&c| c as char).collect()
        } else {
            u.str()?.to_cow()?.into_owned()
        };
        let ps = if let Ok(b) = p.cast::<PyBytes>() {
            b.as_bytes().iter().map(|&c| c as char).collect()
        } else {
            p.str()?.to_cow()?.into_owned()
        };
        return Ok(Some((us, ps)));
    }
    Ok(None)
}

static HAS_HOME_NETRC: OnceLock<bool> = OnceLock::new();

fn get_netrc_auth_opt(py: Python<'_>, url: &str) -> Option<(String, String)> {
    if std::env::var_os("NETRC").is_none() {
        let has_home = *HAS_HOME_NETRC.get_or_init(|| {
            std::env::var_os("HOME").is_some_and(|home| {
                let base = std::path::Path::new(&home);
                base.join(".netrc").exists() || base.join("_netrc").exists()
            })
        });
        if !has_home {
            return None;
        }
    }
    let utils_mod = py.import("rrequests.utils").ok()?;
    let res = utils_mod.call_method1("get_netrc_auth", (url,)).ok()?;
    if res.is_none() {
        return None;
    }
    res.extract::<(String, String)>().ok()
}

fn env_ca_bundle() -> Option<String> {
    std::env::var("REQUESTS_CA_BUNDLE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("CURL_CA_BUNDLE").ok().filter(|s| !s.is_empty()))
}

fn default_hooks_dict<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("response", PyList::empty(py))?;
    Ok(d)
}

fn has_response_hooks(py: Python<'_>, hooks: &Bound<'_, PyDict>) -> bool {
    if let Ok(Some(val)) = hooks.get_item(pyo3::intern!(py, "response")) {
        if let Ok(list) = val.cast::<PyList>() {
            return !list.is_empty();
        }
        return val.is_truthy().unwrap_or(false);
    }
    false
}

#[pyclass(subclass, module = "rrequests.sessions")]
pub struct Session {
    #[pyo3(get, set)]
    pub headers: Py<PyAny>,
    #[pyo3(get, set)]
    pub auth: Py<PyAny>,
    #[pyo3(get, set)]
    pub proxies: Py<PyDict>,
    #[pyo3(get, set)]
    pub hooks: Py<PyDict>,
    #[pyo3(get, set)]
    pub params: Py<PyDict>,
    #[pyo3(get, set)]
    pub stream: bool,
    #[pyo3(get, set)]
    pub verify: Py<PyAny>,
    #[pyo3(get, set)]
    pub cert: Py<PyAny>,
    #[pyo3(get, set)]
    pub max_redirects: usize,
    #[pyo3(get, set)]
    pub trust_env: bool,
    #[pyo3(get, set)]
    pub cookies: Py<PyAny>,
    #[pyo3(get, set)]
    pub adapters: Py<PyAny>,
    #[pyo3(get, set)]
    pub _auto_async_override: Option<bool>,
    #[pyo3(get, set)]
    pub cache_ttl: Option<f64>,
    #[pyo3(get, set)]
    pub _owns_client: bool,
    #[pyo3(get, set)]
    pub _client: Py<NativeClient>,
    has_custom_adapters: bool,
}

impl Session {
    fn effective_auto_async(&self, request_override: Option<bool>) -> bool {
        if let Some(v) = request_override {
            return v;
        }
        if let Some(v) = self._auto_async_override {
            return v;
        }
        AUTO_ASYNC.load(Ordering::Relaxed)
    }
}

#[pymethods]
impl Session {
    #[new]
    #[pyo3(signature = (*, auto_async=None, cache_ttl=None, _client=None))]
    pub fn new(
        py: Python<'_>,
        auto_async: Option<bool>,
        cache_ttl: Option<f64>,
        _client: Option<Py<NativeClient>>,
    ) -> PyResult<Self> {
        let hdrs = Py::new(py, default_headers(py)?)?.into_any();
        let cookies_mod = py.import("rrequests.cookies")?;
        let jar = cookies_mod
            .call_method1("cookiejar_from_dict", (PyDict::new(py),))?
            .unbind();
        let od_cls = py.import("collections")?.getattr("OrderedDict")?;
        let adapters = od_cls.call0()?;
        let https_adapter = Py::new(py, HTTPAdapter::new(py, 10, 64, None, false)?)?;
        let http_adapter = Py::new(py, HTTPAdapter::new(py, 10, 64, None, false)?)?;
        adapters.set_item("https://", https_adapter)?;
        adapters.set_item("http://", http_adapter)?;

        let owns_client = _client.is_none();
        let client = match _client {
            Some(c) => c,
            None => Py::new(py, NativeClient::new(py)?)?,
        };

        Ok(Self {
            headers: hdrs,
            auth: py.None(),
            proxies: PyDict::new(py).unbind(),
            hooks: default_hooks_dict(py)?.unbind(),
            params: PyDict::new(py).unbind(),
            stream: false,
            verify: true.into_pyobject(py)?.to_owned().into_any().unbind(),
            cert: py.None(),
            max_redirects: 30,
            trust_env: true,
            cookies: jar,
            adapters: adapters.unbind(),
            _auto_async_override: auto_async,
            cache_ttl,
            _owns_client: owns_client,
            _client: client,
            has_custom_adapters: false,
        })
    }

    pub fn clear_cache(&self, py: Python<'_>) {
        self._client.bind(py).borrow().clear_cache();
    }

    fn __getstate__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("headers", self.headers.bind(py))?;
        d.set_item("cookies", self.cookies.bind(py))?;
        d.set_item("auth", self.auth.bind(py))?;
        d.set_item("proxies", self.proxies.bind(py))?;
        d.set_item("hooks", self.hooks.bind(py))?;
        d.set_item("params", self.params.bind(py))?;
        d.set_item("verify", self.verify.bind(py))?;
        d.set_item("cert", self.cert.bind(py))?;
        d.set_item("adapters", self.adapters.bind(py))?;
        d.set_item("stream", self.stream)?;
        d.set_item("trust_env", self.trust_env)?;
        d.set_item("max_redirects", self.max_redirects)?;
        d.set_item("_auto_async_override", self._auto_async_override)?;
        Ok(d)
    }

    fn __setstate__(&mut self, py: Python<'_>, state: &Bound<'_, PyDict>) -> PyResult<()> {
        if let Some(v) = state.get_item("headers")? {
            self.headers = v.unbind();
        }
        if let Some(v) = state.get_item("cookies")? {
            self.cookies = v.unbind();
        }
        if let Some(v) = state.get_item("auth")? {
            self.auth = v.unbind();
        }
        if let Some(v) = state.get_item("proxies")?
            && let Ok(d) = v.cast::<PyDict>()
        {
            self.proxies = d.clone().unbind();
        }
        if let Some(v) = state.get_item("hooks")?
            && let Ok(d) = v.cast::<PyDict>()
        {
            self.hooks = d.clone().unbind();
        }
        if let Some(v) = state.get_item("params")?
            && let Ok(d) = v.cast::<PyDict>()
        {
            self.params = d.clone().unbind();
        }
        if let Some(v) = state.get_item("verify")? {
            self.verify = v.unbind();
        }
        if let Some(v) = state.get_item("cert")? {
            self.cert = v.unbind();
        }
        if let Some(v) = state.get_item("adapters")? {
            self.adapters = v.unbind();
        }
        if let Some(v) = state.get_item("stream")? {
            self.stream = v.extract()?;
        }
        if let Some(v) = state.get_item("trust_env")? {
            self.trust_env = v.extract()?;
        }
        if let Some(v) = state.get_item("max_redirects")? {
            self.max_redirects = v.extract()?;
        }
        if let Some(v) = state.get_item("_auto_async_override")? {
            self._auto_async_override = v.extract()?;
        }
        self._owns_client = true;
        self._client = Py::new(py, NativeClient::new(py)?)?;
        self.has_custom_adapters = true;
        Ok(())
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> PyResult<()> {
        self.close(py)
    }

    fn __aenter__(slf: &Bound<'_, Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let sess_mod = py.import("rrequests.sessions")?;
        Ok(sess_mod.call_method1("_aenter_session", (slf,))?.unbind())
    }

    #[pyo3(signature = (*_args))]
    fn __aexit__(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        _args: &Bound<'_, PyTuple>,
    ) -> PyResult<Py<PyAny>> {
        let sess_mod = py.import("rrequests.sessions")?;
        Ok(sess_mod.call_method1("_aexit_session", (slf,))?.unbind())
    }

    pub fn mount(&mut self, py: Python<'_>, prefix: &str, adapter: &Bound<'_, PyAny>) -> PyResult<()> {
        self.has_custom_adapters = true;
        let adapters = self.adapters.bind(py);
        adapters.set_item(prefix, adapter)?;
        let mut to_move: Vec<String> = Vec::new();
        for k in adapters.try_iter()? {
            let ks: String = k?.extract()?;
            if ks.len() < prefix.len() {
                to_move.push(ks);
            }
        }
        for key in to_move {
            let val = adapters.call_method1("pop", (&key,))?;
            adapters.set_item(&key, val)?;
        }
        Ok(())
    }

    pub fn get_adapter(&self, py: Python<'_>, url: &str) -> PyResult<Py<PyAny>> {
        let url_lower = url.to_ascii_lowercase();
        let adapters = self.adapters.bind(py);
        for item in adapters.call_method0("items")?.try_iter()? {
            let pair = item?;
            let mut it = pair.try_iter()?;
            if let (Some(prefix), Some(adapter)) = (it.next(), it.next()) {
                let ps: String = prefix?.extract()?;
                if url_lower.starts_with(&ps.to_ascii_lowercase()) {
                    return Ok(adapter?.unbind());
                }
            }
        }
        Err(CoreError::InvalidSchema(format!(
            "No connection adapters were found for '{url}'"
        ))
        .into())
    }

    pub fn prepare_request(&self, py: Python<'_>, request: &Bound<'_, Request>) -> PyResult<Py<PreparedRequest>> {
        let cookies_mod = py.import("rrequests.cookies")?;
        let jar_cls = cookies_mod.getattr("RequestsCookieJar")?;
        let req_b = request.borrow();

        let req_cookies = if req_b.cookies.is_none(py) {
            cookies_mod.call_method1("cookiejar_from_dict", (PyDict::new(py),))?
        } else if req_b.cookies.bind(py).is_instance(&jar_cls)? {
            req_b.cookies.bind(py).clone()
        } else {
            cookies_mod.call_method1("cookiejar_from_dict", (req_b.cookies.bind(py),))?
        };

        let merged_cookies = cookies_mod.call_method1(
            "merge_cookies",
            (
                cookies_mod.call_method1("merge_cookies", (jar_cls.call0()?, self.cookies.bind(py)))?,
                req_cookies,
            ),
        )?;

        let mut eff_auth = req_b.auth.clone_ref(py);
        if self.trust_env
            && eff_auth.is_none(py)
            && self.auth.is_none(py)
            && let Some(ref u) = req_b.url
            && let Some((u_s, p_s)) = get_netrc_auth_opt(py, u)
        {
            eff_auth = (u_s, p_s).into_pyobject(py)?.into_any().unbind();
        }

        let cid_cls = py.get_type::<CaseInsensitiveDict>();
        let merged_headers = merge_setting(
            py,
            req_b.headers.bind(py).as_any(),
            self.headers.bind(py),
            Some(cid_cls.as_any()),
        )?;
        let merged_params = merge_setting(py, req_b.params.bind(py), self.params.bind(py).as_any(), None)?;
        let merged_auth = merge_setting(py, eff_auth.bind(py), self.auth.bind(py), None)?;
        let merged_hooks = merge_hooks(
            py,
            Some(req_b.hooks.bind(py).as_any()),
            Some(self.hooks.bind(py).as_any()),
            None,
        )?;

        let method = req_b
            .method
            .as_deref()
            .unwrap_or("GET")
            .to_ascii_uppercase();
        let url_py = match &req_b.url {
            Some(u) => Some(u.into_pyobject(py)?.into_any()),
            None => None,
        };
        let files_py = req_b.files.clone_ref(py);
        let data_py = req_b.data.clone_ref(py);
        let json_py = req_b.json.clone_ref(py);
        drop(req_b);

        let p = Py::new(py, PreparedRequest::new(py)?)?;
        PreparedRequest::prepare(
            p.bind(py),
            py,
            Some(&method),
            url_py.as_ref(),
            Some(merged_headers.bind(py)),
            Some(files_py.bind(py)),
            Some(data_py.bind(py)),
            Some(merged_params.bind(py)),
            Some(merged_auth.bind(py)),
            Some(&merged_cookies),
            Some(merged_hooks.bind(py)),
            Some(json_py.bind(py)),
        )?;
        Ok(p)
    }

    pub fn merge_environment_settings<'py>(
        &self,
        py: Python<'py>,
        url: &str,
        proxies: Option<&Bound<'py, PyAny>>,
        stream: Option<&Bound<'py, PyAny>>,
        verify: Option<&Bound<'py, PyAny>>,
        cert: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let merged_proxies = resolve_proxies(
            proxies,
            Some(self.proxies.bind(py).as_any()),
            url,
            self.trust_env,
        )?;

        let none_obj = py.None();
        let verify_arg = verify.unwrap_or_else(|| none_obj.bind(py));
        let mut merged_verify = merge_setting(py, verify_arg, self.verify.bind(py), None)?;
        if self.trust_env
            && let Ok(true) = merged_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            merged_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }

        let stream_arg = stream.unwrap_or_else(|| none_obj.bind(py));
        let self_stream = self.stream.into_pyobject(py)?.to_owned().into_any();
        let merged_stream = merge_setting(py, stream_arg, &self_stream, None)?;

        let cert_arg = cert.unwrap_or_else(|| none_obj.bind(py));
        let merged_cert = merge_setting(py, cert_arg, self.cert.bind(py), None)?;

        let out = PyDict::new(py);
        out.set_item("proxies", merged_proxies)?;
        out.set_item("stream", merged_stream)?;
        out.set_item("verify", merged_verify)?;
        out.set_item("cert", merged_cert)?;
        Ok(out)
    }

    #[pyo3(signature = (
        resp,
        req,
        stream=false,
        timeout=None,
        verify=None,
        cert=None,
        proxies=None,
        yield_requests=false,
        **_adapter_kwargs
    ))]
    #[allow(clippy::too_many_arguments)]
    fn resolve_redirects(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        resp: &Bound<'_, PyAny>,
        req: &Bound<'_, PyAny>,
        stream: bool,
        timeout: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyAny>>,
        yield_requests: bool,
        _adapter_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let sess_mod = py.import("rrequests.sessions")?;
        let verify_val: Bound<'_, PyAny> = match verify {
            Some(v) => v.clone(),
            None => true.into_pyobject(py)?.to_owned().into_any(),
        };
        Ok(sess_mod
            .call_method1(
                "_resolve_redirects",
                (
                    slf,
                    resp,
                    req,
                    stream,
                    timeout,
                    verify_val,
                    cert,
                    proxies,
                    yield_requests,
                ),
            )?
            .unbind())
    }

    #[pyo3(signature = (
        method,
        url,
        params=None,
        data=None,
        headers=None,
        cookies=None,
        files=None,
        auth=None,
        timeout=None,
        allow_redirects=true,
        proxies=None,
        hooks=None,
        stream=None,
        verify=None,
        cert=None,
        json=None,
        *,
        auto_async=None,
        cache_ttl=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        method: &str,
        url: &str,
        params: Option<&Bound<'_, PyAny>>,
        data: Option<&Bound<'_, PyAny>>,
        headers: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        files: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        allow_redirects: bool,
        proxies: Option<&Bound<'_, PyAny>>,
        hooks: Option<&Bound<'_, PyAny>>,
        stream: Option<bool>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
        auto_async: Option<bool>,
        cache_ttl: Option<f64>,
    ) -> PyResult<Py<Response>> {
        let s = slf.borrow();
        let (mut auth_pair, has_custom_auth) = match auth {
            Some(a) if !a.is_none() => {
                let pair = extract_basic_auth_pair(py, a)?;
                let custom = pair.is_none();
                (pair, custom)
            }
            _ if !s.auth.is_none(py) => {
                let pair = extract_basic_auth_pair(py, s.auth.bind(py))?;
                let custom = pair.is_none();
                (pair, custom)
            }
            _ => (None, false),
        };
        let has_hooks = hooks.is_some_and(|h| !h.is_none() && h.is_truthy().unwrap_or(false))
            || has_response_hooks(py, s.hooks.bind(py));
        let has_files = files.is_some_and(|f| !f.is_none());

        if !has_files && !has_custom_auth && !has_hooks {
            let adapter_opt = if s.has_custom_adapters && url.contains("://") {
                Some(s.get_adapter(py, url)?)
            } else {
                None
            };
            let is_builtin_adapter = match &adapter_opt {
                None => true,
                Some(a) => a.bind(py).get_type().is(py.get_type::<HTTPAdapter>()),
            };

            if is_builtin_adapter {
                if s.trust_env && auth_pair.is_none() {
                    auth_pair = get_netrc_auth_opt(py, url);
                }

                let mut eff_verify = match verify {
                    Some(v) if !v.is_none() => v.clone().unbind(),
                    _ => s.verify.clone_ref(py),
                };
                if s.trust_env
                    && let Ok(true) = eff_verify.bind(py).extract::<bool>()
                    && let Some(env_ca) = env_ca_bundle()
                {
                    eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
                }

                let has_req_proxies =
                    proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
                let has_sess_proxies = !s.proxies.bind(py).is_empty();
                let target_proxies: Option<Bound<'_, PyDict>> =
                    if has_req_proxies || has_sess_proxies || (s.trust_env && has_proxy_env()) {
                        let merged = resolve_proxies(
                            proxies,
                            Some(s.proxies.bind(py).as_any()),
                            url,
                            s.trust_env,
                        )?;
                        normalize_target_proxies(py, url, Some(merged))?
                    } else {
                        None
                    };

                let has_req_cookies =
                    cookies.is_some_and(|c| !c.is_none() && c.is_truthy().unwrap_or(false));
                let has_sess_cookies = match s.cookies.bind(py).getattr(pyo3::intern!(py, "_cookies")) {
                    Ok(inner) => match inner.cast::<PyDict>() {
                        Ok(d) => !d.is_empty(),
                        Err(_) => s.cookies.bind(py).len().unwrap_or(0) > 0,
                    },
                    Err(_) => s.cookies.bind(py).len().unwrap_or(0) > 0,
                };
                let cookie_hdr: Option<String> = if has_req_cookies || has_sess_cookies {
                    let cookies_mod = py.import("rrequests.cookies")?;
                    let jar = if has_req_cookies {
                        let jar_cls = cookies_mod.getattr("RequestsCookieJar")?;
                        let base = cookies_mod
                            .call_method1("merge_cookies", (jar_cls.call0()?, s.cookies.bind(py)))?;
                        cookies_mod.call_method1("merge_cookies", (base, cookies.unwrap()))?
                    } else {
                        s.cookies.bind(py).clone()
                    };
                    cookies_mod
                        .call_method1("build_cookie_header", (jar, url))?
                        .extract()?
                } else {
                    None
                };

                let (connect_timeout, read_timeout) = match timeout {
                    Some(t) => split_timeout(t)?,
                    None => (None, None),
                };
                let use_auto_async = s.effective_auto_async(auto_async);
                let eff_cache_ttl = cache_ttl.or(s.cache_ttl);
                let retry_policy_opt: Option<Bound<'_, PyDict>> = match &adapter_opt {
                    Some(a) => a.bind(py).extract::<PyRef<'_, HTTPAdapter>>()?.to_retry_dict(py)?,
                    None => None,
                };

                let session_hdrs: Py<CaseInsensitiveDict> =
                    if let Ok(cid) = s.headers.bind(py).cast::<CaseInsensitiveDict>() {
                        cid.clone().unbind()
                    } else {
                        Py::new(
                            py,
                            CaseInsensitiveDict::new(py, Some(s.headers.bind(py)), None)?,
                        )?
                    };

                let sess_params: Option<Py<PyDict>> = if s.params.bind(py).is_empty() {
                    None
                } else {
                    Some(s.params.clone_ref(py))
                };
                let eff_cert: Option<Py<PyAny>> = match cert {
                    Some(c) if !c.is_none() => Some(c.clone().unbind()),
                    _ if !s.cert.is_none(py) => Some(s.cert.clone_ref(py)),
                    _ => None,
                };

                let client = s._client.clone_ref(py);
                let max_redirects = s.max_redirects;
                let eff_stream = stream.unwrap_or(s.stream);
                drop(s);

                let native = client.bind(py).borrow().request_fast(
                    py,
                    method,
                    url,
                    Some(session_hdrs.bind(py)),
                    headers,
                    sess_params.as_ref().map(|p| p.bind(py).as_any()),
                    params,
                    data,
                    json,
                    None,
                    auth_pair,
                    cookie_hdr,
                    connect_timeout,
                    read_timeout,
                    allow_redirects,
                    max_redirects,
                    eff_stream,
                    Some(eff_verify.bind(py)),
                    target_proxies.as_ref(),
                    eff_cert.as_ref().map(|c| c.bind(py)),
                    retry_policy_opt.as_ref(),
                    use_auto_async,
                    eff_cache_ttl,
                )?;

                let native_py = Py::new(py, native)?;
                let fast_method = if method.bytes().all(|b| !b.is_ascii_lowercase()) {
                    method.to_owned()
                } else {
                    method.to_ascii_uppercase()
                };
                let resp = Response::from_fast(
                    native_py.clone_ref(py),
                    Some(slf.clone().into_any().unbind()),
                    fast_method,
                    url.to_owned(),
                    !use_auto_async,
                );
                if !use_auto_async && native_py.bind(py).borrow().has_set_cookies(py)? {
                    resp.sync_session_cookies_inner(py)?;
                }
                return Py::new(py, resp);
            }
        }

        // Slow / full path (files, custom auth, hooks, or custom adapter)
        let req = Request::new(
            py,
            Some(method.to_ascii_uppercase()),
            Some(url.to_owned()),
            headers,
            files.map(|x| x.clone().unbind()),
            Some(
                data.filter(|d| !d.is_none())
                    .map(|d| d.clone().unbind())
                    .unwrap_or_else(|| PyDict::new(py).into_any().unbind()),
            ),
            Some(
                params
                    .filter(|p| !p.is_none())
                    .map(|p| p.clone().unbind())
                    .unwrap_or_else(|| PyDict::new(py).into_any().unbind()),
            ),
            auth.map(|x| x.clone().unbind()),
            cookies.map(|x| x.clone().unbind()),
            hooks,
            json.map(|x| x.clone().unbind()),
        )?;
        let req_py = Py::new(py, req)?;
        let prep = s.prepare_request(py, req_py.bind(py))?;
        let prep_url = prep.bind(py).borrow().url.clone().unwrap_or_else(|| url.to_owned());
        let stream_py = stream.map(|b| b.into_pyobject(py).unwrap().to_owned().into_any());
        let settings = s.merge_environment_settings(
            py,
            &prep_url,
            proxies,
            stream_py.as_ref(),
            verify,
            cert,
        )?;
        drop(s);

        let s_stream: bool = settings
            .get_item("stream")?
            .and_then(|v| v.extract().ok())
            .unwrap_or(false);
        let s_verify = settings.get_item("verify")?;
        let s_cert = settings.get_item("cert")?;
        let s_proxies: Option<HashMap<String, String>> = settings
            .get_item("proxies")?
            .and_then(|v| v.extract().ok());

        Self::send(
            slf,
            py,
            prep.bind(py),
            s_stream,
            timeout,
            s_verify.as_ref(),
            s_cert.as_ref(),
            s_proxies,
            allow_redirects,
            auto_async,
        )
    }

    #[pyo3(signature = (
        request,
        *,
        stream=false,
        timeout=None,
        verify=None,
        cert=None,
        proxies=None,
        allow_redirects=true,
        auto_async=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        request: &Bound<'_, PreparedRequest>,
        stream: bool,
        timeout: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        proxies: Option<HashMap<String, String>>,
        allow_redirects: bool,
        auto_async: Option<bool>,
    ) -> PyResult<Py<Response>> {
        let (req_method, req_url) = {
            let rb = request.borrow();
            match (&rb.method, &rb.url) {
                (Some(m), Some(u)) => (m.clone(), u.clone()),
                _ => {
                    return Err(PyValueError::new_err(
                        "PreparedRequest must have both method and url",
                    ));
                }
            }
        };

        let adapter = slf.borrow().get_adapter(py, &req_url)?;
        if !adapter.bind(py).get_type().is(py.get_type::<HTTPAdapter>()) {
            let kw = PyDict::new(py);
            kw.set_item("stream", stream)?;
            kw.set_item("timeout", timeout)?;
            if let Some(v) = verify {
                kw.set_item("verify", v)?;
            } else {
                kw.set_item("verify", true)?;
            }
            kw.set_item("cert", cert)?;
            kw.set_item("proxies", &proxies)?;
            let resp = adapter.bind(py).getattr("send")?.call((request,), Some(&kw))?;
            let hooks_mod = py.import("rrequests.hooks")?;
            let hooks = request.borrow().hooks.clone_ref(py);
            let out = hooks_mod.call_method1("dispatch_hook", ("response", hooks, resp))?;
            return Ok(out.cast::<Response>()?.clone().unbind());
        }

        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let use_auto_async = slf.borrow().effective_auto_async(auto_async);
        let target_proxies = normalize_target_proxies(py, &req_url, proxies.clone())?;
        let retry_policy = adapter
            .bind(py)
            .extract::<PyRef<'_, HTTPAdapter>>()?
            .to_retry_dict(py)?;

        let (headers_list, body_bytes, form_fields, multipart_fields, stream_body, req_hooks) = {
            let rb = request.borrow();
            let hdrs = rb.headers.bind(py).borrow().to_string_pairs(py)?;
            let sb = rb._native_stream_body.as_ref().map(|x| x.clone_ref(py));
            let ff = rb._native_form_fields.clone();
            let mp = rb._native_multipart.as_ref().map(|x| x.clone_ref(py));
            let mut bb = rb._native_body_bytes.as_ref().map(|x| x.clone_ref(py));
            if bb.is_none()
                && sb.is_none()
                && ff.is_none()
                && mp.is_none()
                && !rb.body.is_none(py)
            {
                let b_obj = rb.body.bind(py);
                if let Ok(s_str) = b_obj.extract::<String>() {
                    bb = Some(PyBytes::new(py, s_str.as_bytes()).unbind());
                } else if let Ok(b_raw) = b_obj.cast::<PyBytes>() {
                    bb = Some(b_raw.clone().unbind());
                } else {
                    let b_conv = py.get_type::<PyBytes>().call1((b_obj,))?;
                    bb = Some(b_conv.cast::<PyBytes>()?.clone().unbind());
                }
            }
            (hdrs, bb, ff, mp, sb, rb.hooks.clone_ref(py))
        };

        let client = slf.borrow()._client.clone_ref(py);
        let max_redirects = slf.borrow().max_redirects;

        let native = client.bind(py).borrow().send(
            py,
            &req_method,
            &req_url,
            Some(headers_list),
            body_bytes.as_ref().map(|b| b.as_bytes(py).to_vec()),
            form_fields,
            None,
            multipart_fields.as_ref().map(|m| m.bind(py)),
            stream_body.as_ref().map(|s| s.bind(py)),
            connect_timeout,
            read_timeout,
            allow_redirects,
            max_redirects,
            stream,
            verify,
            target_proxies.as_ref(),
            cert,
            retry_policy.as_ref(),
            use_auto_async,
        )?;

        let send_kwargs = PyDict::new(py);
        send_kwargs.set_item("stream", stream)?;
        send_kwargs.set_item("timeout", timeout)?;
        if let Some(v) = verify {
            send_kwargs.set_item("verify", v)?;
        } else {
            send_kwargs.set_item("verify", true)?;
        }
        send_kwargs.set_item("cert", cert)?;
        send_kwargs.set_item("proxies", proxies)?;
        send_kwargs.set_item("allow_redirects", allow_redirects)?;

        let native_py = Py::new(py, native)?;
        if use_auto_async {
            let resp = Response::new(
                Some(native_py),
                Some(request.clone().into_any().unbind()),
                Some(slf.clone().into_any().unbind()),
                Some(req_hooks.into_any()),
                Some(send_kwargs.unbind()),
                None,
                None,
            );
            return Py::new(py, resp);
        }

        let resp_py = Py::new(
            py,
            Response::new(
                Some(native_py),
                Some(request.clone().into_any().unbind()),
                Some(slf.clone().into_any().unbind()),
                None,
                Some(send_kwargs.clone().unbind()),
                None,
                None,
            ),
        )?;
        Response::sync_metadata_no_hooks(resp_py.bind(py), py)?;
        let hooks_mod = py.import("rrequests.hooks")?;
        let dispatch = hooks_mod.getattr("dispatch_hook")?;
        let final_resp = dispatch.call(("response", req_hooks, &resp_py), Some(&send_kwargs))?;
        Ok(final_resp.cast::<Response>()?.clone().unbind())
    }

    #[pyo3(signature = (url, **kwargs))]
    fn get(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "GET", url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", true)?;
        }
        call_request_kw(slf, "GET", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn options(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "OPTIONS", url, None, None, None, None, None, None, None, true, None,
                None, None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", true)?;
        }
        call_request_kw(slf, "OPTIONS", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn head(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "HEAD", url, None, None, None, None, None, None, None, false, None, None,
                None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", false)?;
        }
        call_request_kw(slf, "HEAD", url, &kw)
    }

    #[pyo3(signature = (url, data=None, json=None, **kwargs))]
    fn post(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "POST", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, json, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        if let Some(j) = json {
            kw.set_item("json", j)?;
        }
        call_request_kw(slf, "POST", url, &kw)
    }

    #[pyo3(signature = (url, data=None, **kwargs))]
    fn put(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "PUT", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        call_request_kw(slf, "PUT", url, &kw)
    }

    #[pyo3(signature = (url, data=None, **kwargs))]
    fn patch(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "PATCH", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        call_request_kw(slf, "PATCH", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn delete(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "DELETE", url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, None, None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        call_request_kw(slf, "DELETE", url, &kw)
    }

    #[pyo3(signature = (method, url, **kwargs))]
    fn arequest(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        method: &str,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, method, url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, method, url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn aget(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "GET", url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", true)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "GET", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn aoptions(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "OPTIONS", url, None, None, None, None, None, None, None, true, None,
                None, None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", true)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "OPTIONS", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn ahead(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "HEAD", url, None, None, None, None, None, None, None, false, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", false)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "HEAD", url, &kw)
    }

    #[pyo3(signature = (url, data=None, json=None, **kwargs))]
    fn apost(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "POST", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, json, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        if let Some(j) = json {
            kw.set_item("json", j)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "POST", url, &kw)
    }

    #[pyo3(signature = (url, data=None, **kwargs))]
    fn aput(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "PUT", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "PUT", url, &kw)
    }

    #[pyo3(signature = (url, data=None, **kwargs))]
    fn apatch(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "PATCH", url, None, data, None, None, None, None, None, true, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "PATCH", url, &kw)
    }

    #[pyo3(signature = (url, **kwargs))]
    fn adelete(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<Response>> {
        if kwargs.is_none_or(|d| d.is_empty()) {
            return Self::request(
                slf, py, "DELETE", url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, Some(true), None,
            );
        }
        let kw = ensure_kw(py, kwargs)?;
        kw.set_item("auto_async", true)?;
        call_request_kw(slf, "DELETE", url, &kw)
    }

    #[pyo3(signature = (
        url,
        path,
        *,
        resume=false,
        headers=None,
        params=None,
        auth=None,
        cookies=None,
        timeout=None,
        allow_redirects=true,
        proxies=None,
        verify=None,
        cert=None,
        on_progress=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn download(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        path: &Bound<'_, PyAny>,
        resume: bool,
        headers: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        allow_redirects: bool,
        proxies: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        on_progress: Option<Py<PyAny>>,
    ) -> PyResult<crate::client::DownloadResult> {
        let path_str = path.str()?.to_cow()?.into_owned();
        let s = slf.borrow();
        let eff_auth_py: Py<PyAny> = match auth {
            Some(a) if !a.is_none() => a.clone().unbind(),
            _ => s.auth.clone_ref(py),
        };
        let mut auth_pair = extract_basic_auth_pair(py, eff_auth_py.bind(py))?;
        if s.trust_env && auth_pair.is_none() {
            auth_pair = get_netrc_auth_opt(py, url);
        }
        let mut eff_verify = match verify {
            Some(v) if !v.is_none() => v.clone().unbind(),
            _ => s.verify.clone_ref(py),
        };
        if s.trust_env
            && let Ok(true) = eff_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }
        let has_req_proxies =
            proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
        let target_proxies = if has_req_proxies
            || !s.proxies.bind(py).is_empty()
            || (s.trust_env && has_proxy_env())
        {
            let merged = resolve_proxies(proxies, Some(s.proxies.bind(py).as_any()), url, s.trust_env)?;
            normalize_target_proxies(py, url, Some(merged))?
        } else {
            None
        };
        let cookie_hdr = resolve_cookie_header(py, &s.cookies, cookies, url)?;
        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let session_hdrs = extract_session_headers(py, &s.headers)?;
        let sess_params = if s.params.bind(py).is_empty() {
            None
        } else {
            Some(s.params.clone_ref(py))
        };
        let eff_cert = match cert {
            Some(c) if !c.is_none() => Some(c.clone().unbind()),
            _ if !s.cert.is_none(py) => Some(s.cert.clone_ref(py)),
            _ => None,
        };
        let client = s._client.clone_ref(py);
        let max_redirects = s.max_redirects;
        drop(s);

        client.bind(py).borrow().download_sync(
            py,
            url,
            path_str,
            resume,
            Some(session_hdrs.bind(py)),
            headers,
            sess_params.as_ref().map(|p| p.bind(py).as_any()),
            params,
            auth_pair,
            cookie_hdr,
            connect_timeout,
            read_timeout,
            allow_redirects,
            max_redirects,
            Some(eff_verify.bind(py)),
            target_proxies.as_ref(),
            eff_cert.as_ref().map(|c| c.bind(py)),
            None,
            on_progress,
        )
    }

    #[pyo3(signature = (
        url,
        path,
        *,
        resume=false,
        headers=None,
        params=None,
        auth=None,
        cookies=None,
        timeout=None,
        allow_redirects=true,
        proxies=None,
        verify=None,
        cert=None,
        on_progress=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn adownload(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        path: &Bound<'_, PyAny>,
        resume: bool,
        headers: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        allow_redirects: bool,
        proxies: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        on_progress: Option<Py<PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let path_str = path.str()?.to_cow()?.into_owned();
        let s = slf.borrow();
        let eff_auth_py: Py<PyAny> = match auth {
            Some(a) if !a.is_none() => a.clone().unbind(),
            _ => s.auth.clone_ref(py),
        };
        let mut auth_pair = extract_basic_auth_pair(py, eff_auth_py.bind(py))?;
        if s.trust_env && auth_pair.is_none() {
            auth_pair = get_netrc_auth_opt(py, url);
        }
        let mut eff_verify = match verify {
            Some(v) if !v.is_none() => v.clone().unbind(),
            _ => s.verify.clone_ref(py),
        };
        if s.trust_env
            && let Ok(true) = eff_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }
        let has_req_proxies =
            proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
        let target_proxies = if has_req_proxies
            || !s.proxies.bind(py).is_empty()
            || (s.trust_env && has_proxy_env())
        {
            let merged = resolve_proxies(proxies, Some(s.proxies.bind(py).as_any()), url, s.trust_env)?;
            normalize_target_proxies(py, url, Some(merged))?
        } else {
            None
        };
        let cookie_hdr = resolve_cookie_header(py, &s.cookies, cookies, url)?;
        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let session_hdrs = extract_session_headers(py, &s.headers)?;
        let sess_params = if s.params.bind(py).is_empty() {
            None
        } else {
            Some(s.params.clone_ref(py))
        };
        let eff_cert = match cert {
            Some(c) if !c.is_none() => Some(c.clone().unbind()),
            _ if !s.cert.is_none(py) => Some(s.cert.clone_ref(py)),
            _ => None,
        };
        let client = s._client.clone_ref(py);
        let max_redirects = s.max_redirects;
        drop(s);

        client.bind(py).borrow().download_async(
            py,
            url,
            path_str,
            resume,
            Some(session_hdrs.bind(py)),
            headers,
            sess_params.as_ref().map(|p| p.bind(py).as_any()),
            params,
            auth_pair,
            cookie_hdr,
            connect_timeout,
            read_timeout,
            allow_redirects,
            max_redirects,
            Some(eff_verify.bind(py)),
            target_proxies.as_ref(),
            eff_cert.as_ref().map(|c| c.bind(py)),
            None,
            on_progress,
        )
    }

    #[pyo3(signature = (
        urls,
        *,
        method="GET",
        headers=None,
        params=None,
        auth=None,
        cookies=None,
        timeout=None,
        allow_redirects=true,
        proxies=None,
        verify=None,
        cert=None,
        concurrency=None,
        cache_ttl=None,
        return_exceptions=false,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn get_many(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        urls: Vec<String>,
        method: &str,
        headers: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        allow_redirects: bool,
        proxies: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        concurrency: Option<usize>,
        cache_ttl: Option<f64>,
        return_exceptions: bool,
    ) -> PyResult<Py<PyList>> {
        if urls.is_empty() {
            return Ok(PyList::empty(py).unbind());
        }
        let s = slf.borrow();
        let eff_auth_py: Py<PyAny> = match auth {
            Some(a) if !a.is_none() => a.clone().unbind(),
            _ => s.auth.clone_ref(py),
        };
        let auth_pair = extract_basic_auth_pair(py, eff_auth_py.bind(py))?;
        let mut eff_verify = match verify {
            Some(v) if !v.is_none() => v.clone().unbind(),
            _ => s.verify.clone_ref(py),
        };
        if s.trust_env
            && let Ok(true) = eff_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }
        let first_url = &urls[0];
        let has_req_proxies =
            proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
        let target_proxies = if has_req_proxies
            || !s.proxies.bind(py).is_empty()
            || (s.trust_env && has_proxy_env())
        {
            let merged = resolve_proxies(
                proxies,
                Some(s.proxies.bind(py).as_any()),
                first_url,
                s.trust_env,
            )?;
            normalize_target_proxies(py, first_url, Some(merged))?
        } else {
            None
        };
        let cookie_hdr = resolve_cookie_header(py, &s.cookies, cookies, first_url)?;
        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let session_hdrs = extract_session_headers(py, &s.headers)?;
        let sess_params = if s.params.bind(py).is_empty() {
            None
        } else {
            Some(s.params.clone_ref(py))
        };
        let eff_cert = match cert {
            Some(c) if !c.is_none() => Some(c.clone().unbind()),
            _ if !s.cert.is_none(py) => Some(s.cert.clone_ref(py)),
            _ => None,
        };
        let eff_cache_ttl = cache_ttl.or(s.cache_ttl);
        let client = s._client.clone_ref(py);
        let max_redirects = s.max_redirects;
        drop(s);

        let batch_res = client.bind(py).borrow().batch_fast_sync(
            py,
            method,
            &urls,
            Some(session_hdrs.bind(py)),
            headers,
            sess_params.as_ref().map(|p| p.bind(py).as_any()),
            params,
            auth_pair,
            cookie_hdr,
            connect_timeout,
            read_timeout,
            allow_redirects,
            max_redirects,
            Some(eff_verify.bind(py)),
            target_proxies.as_ref(),
            eff_cert.as_ref().map(|c| c.bind(py)),
            None,
            concurrency,
            eff_cache_ttl,
            return_exceptions,
        )?;

        let method_upper = if method.bytes().all(|b| !b.is_ascii_lowercase()) {
            method.to_owned()
        } else {
            method.to_ascii_uppercase()
        };
        let mut py_items: Vec<Py<PyAny>> = Vec::with_capacity(batch_res.len());
        for (res, url) in batch_res.into_iter().zip(urls) {
            match res {
                Ok(native) => {
                    let native_py = Py::new(py, native)?;
                    let resp = Response::from_fast(
                        native_py.clone_ref(py),
                        Some(slf.clone().into_any().unbind()),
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
                    let py_err = e.into_py_err(py);
                    py_items.push(py_err.into_value(py).into_any());
                }
            }
        }
        Ok(PyList::new(py, py_items)?.unbind())
    }

    #[pyo3(signature = (
        urls,
        *,
        method="GET",
        headers=None,
        params=None,
        auth=None,
        cookies=None,
        timeout=None,
        allow_redirects=true,
        proxies=None,
        verify=None,
        cert=None,
        concurrency=None,
        cache_ttl=None,
        return_exceptions=false,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn aget_many(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        urls: Vec<String>,
        method: &str,
        headers: Option<&Bound<'_, PyAny>>,
        params: Option<&Bound<'_, PyAny>>,
        auth: Option<&Bound<'_, PyAny>>,
        cookies: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        allow_redirects: bool,
        proxies: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        concurrency: Option<usize>,
        cache_ttl: Option<f64>,
        return_exceptions: bool,
    ) -> PyResult<Py<PyAny>> {
        let s = slf.borrow();
        let eff_auth_py: Py<PyAny> = match auth {
            Some(a) if !a.is_none() => a.clone().unbind(),
            _ => s.auth.clone_ref(py),
        };
        let auth_pair = extract_basic_auth_pair(py, eff_auth_py.bind(py))?;
        let mut eff_verify = match verify {
            Some(v) if !v.is_none() => v.clone().unbind(),
            _ => s.verify.clone_ref(py),
        };
        if s.trust_env
            && let Ok(true) = eff_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }
        let first_url = urls.first().map(String::as_str).unwrap_or("");
        let has_req_proxies =
            proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
        let target_proxies = if !urls.is_empty()
            && (has_req_proxies
                || !s.proxies.bind(py).is_empty()
                || (s.trust_env && has_proxy_env()))
        {
            let merged = resolve_proxies(
                proxies,
                Some(s.proxies.bind(py).as_any()),
                first_url,
                s.trust_env,
            )?;
            normalize_target_proxies(py, first_url, Some(merged))?
        } else {
            None
        };
        let cookie_hdr = if urls.is_empty() {
            None
        } else {
            resolve_cookie_header(py, &s.cookies, cookies, first_url)?
        };
        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let session_hdrs = extract_session_headers(py, &s.headers)?;
        let sess_params = if s.params.bind(py).is_empty() {
            None
        } else {
            Some(s.params.clone_ref(py))
        };
        let eff_cert = match cert {
            Some(c) if !c.is_none() => Some(c.clone().unbind()),
            _ if !s.cert.is_none(py) => Some(s.cert.clone_ref(py)),
            _ => None,
        };
        let eff_cache_ttl = cache_ttl.or(s.cache_ttl);
        let client = s._client.clone_ref(py);
        let max_redirects = s.max_redirects;
        drop(s);

        client.bind(py).borrow().batch_fast_async(
            py,
            slf.clone().into_any().unbind(),
            method,
            urls,
            Some(session_hdrs.bind(py)),
            headers,
            sess_params.as_ref().map(|p| p.bind(py).as_any()),
            params,
            auth_pair,
            cookie_hdr,
            connect_timeout,
            read_timeout,
            allow_redirects,
            max_redirects,
            Some(eff_verify.bind(py)),
            target_proxies.as_ref(),
            eff_cert.as_ref().map(|c| c.bind(py)),
            None,
            concurrency,
            eff_cache_ttl,
            return_exceptions,
        )
    }

    #[pyo3(signature = (method, url, *, raise_for_status=false, **kwargs))]
    fn try_request(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        method: &str,
        url: &str,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let req_res = if kwargs.is_none_or(|d| d.is_empty()) {
            Self::request(
                slf, py, method, url, None, None, None, None, None, None, None, true, None, None,
                None, None, None, None, None, None,
            )
        } else {
            let kw = ensure_kw(py, kwargs)?;
            call_request_kw(slf, method, url, &kw)
        };
        match req_res {
            Ok(resp) => {
                if raise_for_status {
                    return resp.bind(py).call_method0("error_for_status").map(|v| v.unbind());
                }
                Ok(Py::new(
                    py,
                    crate::result::PyOk {
                        value: resp.into_any(),
                    },
                )?
                .into_any())
            }
            Err(py_err) => {
                let exc = py_err.into_value(py);
                let exc_b = exc.bind(py);
                let _ = exc_b.setattr("method", method.to_ascii_uppercase());
                if exc_b.getattr("url").ok().is_none_or(|u| u.is_none()) {
                    let _ = exc_b.setattr("url", url);
                }
                Ok(Py::new(
                    py,
                    crate::result::PyErrResult {
                        error: exc.into_any(),
                    },
                )?
                .into_any())
            }
        }
    }

    #[pyo3(signature = (url, *, raise_for_status=false, **kwargs))]
    fn try_get(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        Self::try_request(slf, py, "GET", url, raise_for_status, kwargs)
    }

    #[pyo3(signature = (url, data=None, json=None, *, raise_for_status=false, **kwargs))]
    fn try_post(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        json: Option<&Bound<'_, PyAny>>,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        if let Some(j) = json {
            kw.set_item("json", j)?;
        }
        Self::try_request(slf, py, "POST", url, raise_for_status, Some(&kw))
    }

    #[pyo3(signature = (url, data=None, *, raise_for_status=false, **kwargs))]
    fn try_put(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        Self::try_request(slf, py, "PUT", url, raise_for_status, Some(&kw))
    }

    #[pyo3(signature = (url, data=None, *, raise_for_status=false, **kwargs))]
    fn try_patch(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        data: Option<&Bound<'_, PyAny>>,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let kw = ensure_kw(py, kwargs)?;
        if let Some(d) = data {
            kw.set_item("data", d)?;
        }
        Self::try_request(slf, py, "PATCH", url, raise_for_status, Some(&kw))
    }

    #[pyo3(signature = (url, *, raise_for_status=false, **kwargs))]
    fn try_delete(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        Self::try_request(slf, py, "DELETE", url, raise_for_status, kwargs)
    }

    #[pyo3(signature = (url, *, raise_for_status=false, **kwargs))]
    fn try_head(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let kw = ensure_kw(py, kwargs)?;
        if !kw.contains("allow_redirects")? {
            kw.set_item("allow_redirects", false)?;
        }
        Self::try_request(slf, py, "HEAD", url, raise_for_status, Some(&kw))
    }

    #[pyo3(signature = (url, *, raise_for_status=false, **kwargs))]
    fn try_options(
        slf: &Bound<'_, Self>,
        py: Python<'_>,
        url: &str,
        raise_for_status: bool,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        Self::try_request(slf, py, "OPTIONS", url, raise_for_status, kwargs)
    }

    pub fn close(&self, py: Python<'_>) -> PyResult<()> {
        for adapter in self.adapters.bind(py).call_method0("values")?.try_iter()? {
            let _ = adapter?.call_method0("close");
        }
        if self._owns_client {
            self._client.bind(py).borrow().close();
        }
        Ok(())
    }
}

fn extract_session_headers(py: Python<'_>, headers: &Py<PyAny>) -> PyResult<Py<CaseInsensitiveDict>> {
    if let Ok(cid) = headers.bind(py).cast::<CaseInsensitiveDict>() {
        Ok(cid.clone().unbind())
    } else {
        Py::new(py, CaseInsensitiveDict::new(py, Some(headers.bind(py)), None)?)
    }
}

fn resolve_cookie_header(
    py: Python<'_>,
    sess_cookies: &Py<PyAny>,
    req_cookies: Option<&Bound<'_, PyAny>>,
    url: &str,
) -> PyResult<Option<String>> {
    let has_req_cookies =
        req_cookies.is_some_and(|c| !c.is_none() && c.is_truthy().unwrap_or(false));
    let has_sess_cookies = match sess_cookies.bind(py).getattr(pyo3::intern!(py, "_cookies")) {
        Ok(inner) => match inner.cast::<PyDict>() {
            Ok(d) => !d.is_empty(),
            Err(_) => sess_cookies.bind(py).len().unwrap_or(0) > 0,
        },
        Err(_) => sess_cookies.bind(py).len().unwrap_or(0) > 0,
    };
    if !has_req_cookies && !has_sess_cookies {
        return Ok(None);
    }
    let cookies_mod = py.import("rrequests.cookies")?;
    let jar = if has_req_cookies {
        let jar_cls = cookies_mod.getattr("RequestsCookieJar")?;
        let base =
            cookies_mod.call_method1("merge_cookies", (jar_cls.call0()?, sess_cookies.bind(py)))?;
        cookies_mod.call_method1("merge_cookies", (base, req_cookies.unwrap()))?
    } else {
        sess_cookies.bind(py).clone()
    };
    cookies_mod
        .call_method1("build_cookie_header", (jar, url))?
        .extract()
}

fn ensure_kw<'py>(py: Python<'py>, kwargs: Option<&Bound<'py, PyDict>>) -> PyResult<Bound<'py, PyDict>> {
    match kwargs {
        Some(d) => Ok(d.copy()?),
        None => Ok(PyDict::new(py)),
    }
}

fn call_request_kw(
    slf: &Bound<'_, Session>,
    method: &str,
    url: &str,
    kw: &Bound<'_, PyDict>,
) -> PyResult<Py<Response>> {
    let out = slf.getattr("request")?.call((method, url), Some(kw))?;
    Ok(out.cast::<Response>()?.clone().unbind())
}

#[pyclass(extends = Session, subclass, module = "rrequests.sessions")]
pub struct AsyncSession;

#[pymethods]
impl AsyncSession {
    #[new]
    #[pyo3(signature = (*, cache_ttl=None, _client=None))]
    fn new(
        py: Python<'_>,
        cache_ttl: Option<f64>,
        _client: Option<Py<NativeClient>>,
    ) -> PyResult<PyClassInitializer<Self>> {
        Ok(PyClassInitializer::from(Session::new(py, Some(true), cache_ttl, _client)?).add_subclass(Self))
    }
}

#[pyfunction]
#[pyo3(signature = (
    method,
    url,
    params=None,
    data=None,
    headers=None,
    cookies=None,
    files=None,
    auth=None,
    timeout=None,
    allow_redirects=true,
    proxies=None,
    hooks=None,
    stream=false,
    verify=None,
    cert=None,
    json=None,
    *,
    auto_async=None,
    cache_ttl=None,
))]
#[allow(clippy::too_many_arguments)]
pub fn api_request(
    py: Python<'_>,
    method: &str,
    url: &str,
    params: Option<&Bound<'_, PyAny>>,
    data: Option<&Bound<'_, PyAny>>,
    headers: Option<&Bound<'_, PyAny>>,
    cookies: Option<&Bound<'_, PyAny>>,
    files: Option<&Bound<'_, PyAny>>,
    auth: Option<&Bound<'_, PyAny>>,
    timeout: Option<&Bound<'_, PyAny>>,
    allow_redirects: bool,
    proxies: Option<&Bound<'_, PyAny>>,
    hooks: Option<&Bound<'_, PyAny>>,
    stream: bool,
    verify: Option<&Bound<'_, PyAny>>,
    cert: Option<&Bound<'_, PyAny>>,
    json: Option<&Bound<'_, PyAny>>,
    auto_async: Option<bool>,
    cache_ttl: Option<f64>,
) -> PyResult<Py<Response>> {
    let mut auth_pair = match auth {
        Some(a) => extract_basic_auth_pair(py, a)?,
        None => None,
    };
    let has_custom_auth = auth.is_some_and(|a| !a.is_none()) && auth_pair.is_none();
    let has_files = files.is_some_and(|f| !f.is_none());
    let has_cookies = cookies.is_some_and(|c| !c.is_none());
    let has_hooks = hooks.is_some_and(|h| !h.is_none());

    if !has_files && !has_cookies && !has_hooks && !has_custom_auth {
        if auth_pair.is_none() {
            auth_pair = get_netrc_auth_opt(py, url);
        }

        let mut eff_verify = match verify {
            Some(v) if !v.is_none() => v.clone().unbind(),
            _ => true.into_pyobject(py)?.to_owned().into_any().unbind(),
        };
        if let Ok(true) = eff_verify.bind(py).extract::<bool>()
            && let Some(env_ca) = env_ca_bundle()
        {
            eff_verify = env_ca.into_pyobject(py)?.into_any().unbind();
        }

        let has_req_proxies =
            proxies.is_some_and(|p| !p.is_none() && p.is_truthy().unwrap_or(false));
        let target_proxies = if has_req_proxies || has_proxy_env() {
            let merged = resolve_proxies(proxies, None, url, true)?;
            normalize_target_proxies(py, url, Some(merged))?
        } else {
            None
        };

        let (connect_timeout, read_timeout) = match timeout {
            Some(t) => split_timeout(t)?,
            None => (None, None),
        };
        let use_auto_async = auto_async.unwrap_or_else(|| AUTO_ASYNC.load(Ordering::Relaxed));
        let client = shared_client(py)?;
        let default_hdrs = cached_default_headers(py)?;

        let native = client.bind(py).borrow().request_fast(
            py,
            method,
            url,
            Some(default_hdrs.bind(py)),
            headers,
            None,
            params,
            data,
            json,
            None,
            auth_pair,
            None,
            connect_timeout,
            read_timeout,
            allow_redirects,
            30,
            stream,
            Some(eff_verify.bind(py)),
            target_proxies.as_ref(),
            cert,
            None,
            use_auto_async,
            cache_ttl,
        )?;

        let native_py = Py::new(py, native)?;
        let fast_method = if method.bytes().all(|b| !b.is_ascii_lowercase()) {
            method.to_owned()
        } else {
            method.to_ascii_uppercase()
        };
        let resp = Response::from_fast(
            native_py,
            None,
            fast_method,
            url.to_owned(),
            !use_auto_async,
        );
        return Py::new(py, resp);
    }

    let sess = Py::new(py, Session::new(py, None, cache_ttl, Some(shared_client(py)?))?)?;
    let res = Session::request(
        sess.bind(py),
        py,
        method,
        url,
        params,
        data,
        headers,
        cookies,
        files,
        auth,
        timeout,
        allow_redirects,
        proxies,
        hooks,
        Some(stream),
        verify,
        cert,
        json,
        auto_async,
        cache_ttl,
    );
    let _ = sess.bind(py).borrow().close(py);
    res
}

#[pyfunction]
#[pyo3(signature = (
    url,
    path,
    *,
    resume=false,
    headers=None,
    params=None,
    auth=None,
    cookies=None,
    timeout=None,
    allow_redirects=true,
    proxies=None,
    verify=None,
    cert=None,
    on_progress=None,
))]
#[allow(clippy::too_many_arguments)]
pub fn api_download(
    py: Python<'_>,
    url: &str,
    path: &Bound<'_, PyAny>,
    resume: bool,
    headers: Option<&Bound<'_, PyAny>>,
    params: Option<&Bound<'_, PyAny>>,
    auth: Option<&Bound<'_, PyAny>>,
    cookies: Option<&Bound<'_, PyAny>>,
    timeout: Option<&Bound<'_, PyAny>>,
    allow_redirects: bool,
    proxies: Option<&Bound<'_, PyAny>>,
    verify: Option<&Bound<'_, PyAny>>,
    cert: Option<&Bound<'_, PyAny>>,
    on_progress: Option<Py<PyAny>>,
) -> PyResult<crate::client::DownloadResult> {
    let sess = Py::new(py, Session::new(py, None, None, Some(shared_client(py)?))?)?;
    let res = Session::download(
        sess.bind(py),
        py,
        url,
        path,
        resume,
        headers,
        params,
        auth,
        cookies,
        timeout,
        allow_redirects,
        proxies,
        verify,
        cert,
        on_progress,
    );
    let _ = sess.bind(py).borrow().close(py);
    res
}

#[pyfunction]
#[pyo3(signature = (
    urls,
    *,
    method="GET",
    headers=None,
    params=None,
    auth=None,
    cookies=None,
    timeout=None,
    allow_redirects=true,
    proxies=None,
    verify=None,
    cert=None,
    concurrency=None,
    cache_ttl=None,
    return_exceptions=false,
))]
#[allow(clippy::too_many_arguments)]
pub fn api_get_many(
    py: Python<'_>,
    urls: Vec<String>,
    method: &str,
    headers: Option<&Bound<'_, PyAny>>,
    params: Option<&Bound<'_, PyAny>>,
    auth: Option<&Bound<'_, PyAny>>,
    cookies: Option<&Bound<'_, PyAny>>,
    timeout: Option<&Bound<'_, PyAny>>,
    allow_redirects: bool,
    proxies: Option<&Bound<'_, PyAny>>,
    verify: Option<&Bound<'_, PyAny>>,
    cert: Option<&Bound<'_, PyAny>>,
    concurrency: Option<usize>,
    cache_ttl: Option<f64>,
    return_exceptions: bool,
) -> PyResult<Py<PyList>> {
    let sess = Py::new(py, Session::new(py, None, cache_ttl, Some(shared_client(py)?))?)?;
    let res = Session::get_many(
        sess.bind(py),
        py,
        urls,
        method,
        headers,
        params,
        auth,
        cookies,
        timeout,
        allow_redirects,
        proxies,
        verify,
        cert,
        concurrency,
        cache_ttl,
        return_exceptions,
    );
    let _ = sess.bind(py).borrow().close(py);
    res
}
