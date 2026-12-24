use pyo3::exceptions::PyNotImplementedError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyFrozenSet, PySet};

const DEFAULT_ALLOWED: &[&str] = &["HEAD", "GET", "PUT", "DELETE", "OPTIONS", "TRACE"];

#[pyclass(subclass, skip_from_py_object, module = "rrequests.adapters")]
#[derive(Clone, Debug)]
pub struct Retry {
    #[pyo3(get, set)]
    pub total: Option<i64>,
    #[pyo3(get, set)]
    pub connect: Option<i64>,
    #[pyo3(get, set)]
    pub read: Option<i64>,
    #[pyo3(get, set)]
    pub status: Option<i64>,
    pub status_forcelist: Vec<u16>,
    pub allowed_methods: Option<Vec<String>>,
    #[pyo3(get, set)]
    pub backoff_factor: f64,
    #[pyo3(get, set)]
    pub backoff_max: f64,
    #[pyo3(get, set)]
    pub respect_retry_after_header: bool,
    #[pyo3(get, set)]
    pub raise_on_status: bool,
}

#[pymethods]
impl Retry {
    #[new]
    #[pyo3(signature = (
        total=Some(10),
        connect=None,
        read=None,
        status=None,
        status_forcelist=None,
        allowed_methods=None,
        backoff_factor=0.0,
        backoff_max=120.0,
        respect_retry_after_header=true,
        raise_on_status=true,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        total: Option<i64>,
        connect: Option<i64>,
        read: Option<i64>,
        status: Option<i64>,
        status_forcelist: Option<&Bound<'_, PyAny>>,
        allowed_methods: Option<&Bound<'_, PyAny>>,
        backoff_factor: f64,
        backoff_max: f64,
        respect_retry_after_header: bool,
        raise_on_status: bool,
    ) -> PyResult<Self> {
        let mut forcelist = Vec::new();
        if let Some(obj) = status_forcelist
            && !obj.is_none()
        {
            for item in obj.try_iter()? {
                forcelist.push(item?.extract::<u16>()?);
            }
        }

        let methods = match allowed_methods {
            None => Some(DEFAULT_ALLOWED.iter().map(|s| (*s).to_owned()).collect()),
            Some(obj) if obj.is_none() => None,
            Some(obj) => {
                let mut v = Vec::new();
                for item in obj.try_iter()? {
                    v.push(item?.extract::<String>()?.to_ascii_uppercase());
                }
                Some(v)
            }
        };

        Ok(Self {
            total,
            connect,
            read,
            status,
            status_forcelist: forcelist,
            allowed_methods: methods,
            backoff_factor,
            backoff_max,
            respect_retry_after_header,
            raise_on_status,
        })
    }

    #[getter]
    fn status_forcelist<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PySet>> {
        let s = PySet::empty(py)?;
        for &code in &self.status_forcelist {
            s.add(code)?;
        }
        Ok(s)
    }

    #[setter]
    fn set_status_forcelist(&mut self, value: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        self.status_forcelist.clear();
        if let Some(obj) = value
            && !obj.is_none()
        {
            for item in obj.try_iter()? {
                self.status_forcelist.push(item?.extract::<u16>()?);
            }
        }
        Ok(())
    }

    #[getter]
    fn allowed_methods<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyFrozenSet>>> {
        match &self.allowed_methods {
            None => Ok(None),
            Some(v) => {
                let items: Vec<Py<PyAny>> = v
                    .iter()
                    .map(|m| m.into_pyobject(py).map(|o| o.into_any().unbind()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Some(PyFrozenSet::new(py, &items)?))
            }
        }
    }

    #[setter]
    fn set_allowed_methods(&mut self, value: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        self.allowed_methods = match value {
            None => None,
            Some(obj) if obj.is_none() => None,
            Some(obj) => {
                let mut v = Vec::new();
                for item in obj.try_iter()? {
                    v.push(item?.extract::<String>()?.to_ascii_uppercase());
                }
                Some(v)
            }
        };
        Ok(())
    }

    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        if let Some(0) = self.total {
            return Ok(d);
        }
        d.set_item("total", self.total.unwrap_or(10))?;
        d.set_item("connect", self.connect)?;
        d.set_item("read", self.read)?;
        d.set_item("status", self.status)?;
        d.set_item("status_forcelist", self.status_forcelist.clone())?;
        d.set_item("allowed_methods", self.allowed_methods.clone())?;
        d.set_item("backoff_factor", self.backoff_factor)?;
        d.set_item("backoff_max", self.backoff_max)?;
        d.set_item("respect_retry_after_header", self.respect_retry_after_header)?;
        d.set_item("raise_on_status", self.raise_on_status)?;
        Ok(d)
    }
}

fn opt_int_attr(obj: &Bound<'_, PyAny>, name: &str) -> PyResult<Option<i64>> {
    match obj.getattr(name) {
        Ok(val) => {
            if val.is_none() {
                Ok(None)
            } else if let Ok(b) = val.extract::<bool>() {
                Ok(Some(if b { 1 } else { 0 }))
            } else {
                Ok(Some(val.extract::<i64>()?))
            }
        }
        Err(_) => Ok(None),
    }
}

#[pyfunction]
pub fn retry_to_dict<'py>(
    py: Python<'py>,
    max_retries: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyDict>>> {
    if max_retries.is_none() || !max_retries.is_truthy()? {
        return Ok(None);
    }

    if let Ok(r) = max_retries.extract::<PyRef<'_, Retry>>() {
        if r.total == Some(0) {
            return Ok(None);
        }
        return Ok(Some(r.to_dict(py)?));
    }

    if let Ok(n) = max_retries.extract::<i64>() {
        if n <= 0 {
            return Ok(None);
        }
        let d = PyDict::new(py);
        d.set_item("total", n)?;
        d.set_item("connect", n)?;
        d.set_item("read", 0i64)?;
        d.set_item("status", 0i64)?;
        d.set_item("status_forcelist", Vec::<u16>::new())?;
        d.set_item("allowed_methods", py.None())?;
        d.set_item("backoff_factor", 0.0f64)?;
        d.set_item("backoff_max", 120.0f64)?;
        d.set_item("respect_retry_after_header", true)?;
        d.set_item("raise_on_status", true)?;
        return Ok(Some(d));
    }

    let total_attr = max_retries.getattr("total").ok();
    if let Some(ref t) = total_attr {
        if let Ok(false) = t.extract::<bool>() {
            return Ok(None);
        }
        if let Ok(0) = t.extract::<i64>() {
            return Ok(None);
        }
    }
    let total_int = total_attr
        .and_then(|t| t.extract::<i64>().ok())
        .unwrap_or(10);

    let mut forcelist = Vec::new();
    if let Ok(fl) = max_retries.getattr("status_forcelist")
        && !fl.is_none()
    {
        for item in fl.try_iter()? {
            forcelist.push(item?.extract::<u16>()?);
        }
    }

    let allowed_attr = max_retries
        .getattr("allowed_methods")
        .ok()
        .filter(|v| !v.is_none())
        .or_else(|| {
            max_retries
                .getattr("method_whitelist")
                .ok()
                .filter(|v| !v.is_none())
        });
    let allowed: Option<Vec<String>> = match allowed_attr {
        None => None,
        Some(obj) => {
            let mut v = Vec::new();
            for item in obj.try_iter()? {
                v.push(item?.extract::<String>()?.to_ascii_uppercase());
            }
            Some(v)
        }
    };

    let backoff_factor = max_retries
        .getattr("backoff_factor")
        .ok()
        .and_then(|v| v.extract::<f64>().ok())
        .unwrap_or(0.0);
    let backoff_max = max_retries
        .getattr("backoff_max")
        .ok()
        .and_then(|v| v.extract::<f64>().ok())
        .unwrap_or(120.0);
    let respect_retry_after = max_retries
        .getattr("respect_retry_after_header")
        .ok()
        .and_then(|v| v.is_truthy().ok())
        .unwrap_or(true);
    let raise_on_status = max_retries
        .getattr("raise_on_status")
        .ok()
        .and_then(|v| v.is_truthy().ok())
        .unwrap_or(true);

    let d = PyDict::new(py);
    d.set_item("total", total_int)?;
    d.set_item("connect", opt_int_attr(max_retries, "connect")?)?;
    d.set_item("read", opt_int_attr(max_retries, "read")?)?;
    d.set_item("status", opt_int_attr(max_retries, "status")?)?;
    d.set_item("status_forcelist", forcelist)?;
    d.set_item("allowed_methods", allowed)?;
    d.set_item("backoff_factor", backoff_factor)?;
    d.set_item("backoff_max", backoff_max)?;
    d.set_item("respect_retry_after_header", respect_retry_after)?;
    d.set_item("raise_on_status", raise_on_status)?;
    Ok(Some(d))
}

#[pyclass(subclass, module = "rrequests.adapters")]
#[derive(Default)]
pub struct BaseAdapter;

#[pymethods]
impl BaseAdapter {
    #[new]
    fn new() -> Self {
        Self
    }

    #[pyo3(signature = (request, stream=false, timeout=None, verify=None, cert=None, proxies=None))]
    #[allow(unused_variables)]
    fn send(
        &self,
        request: &Bound<'_, PyAny>,
        stream: bool,
        timeout: Option<&Bound<'_, PyAny>>,
        verify: Option<&Bound<'_, PyAny>>,
        cert: Option<&Bound<'_, PyAny>>,
        proxies: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        Err(PyNotImplementedError::new_err(""))
    }

    fn close(&self) -> PyResult<()> {
        Err(PyNotImplementedError::new_err(""))
    }
}

#[pyclass(extends = BaseAdapter, subclass, module = "rrequests.adapters")]
pub struct HTTPAdapter {
    #[pyo3(get, set)]
    pub pool_connections: usize,
    #[pyo3(get, set)]
    pub pool_maxsize: usize,
    #[pyo3(get, set)]
    pub max_retries: Py<PyAny>,
    #[pyo3(get, set)]
    pub pool_block: bool,
}

#[pymethods]
impl HTTPAdapter {
    #[new]
    #[pyo3(signature = (pool_connections=10, pool_maxsize=64, max_retries=None, pool_block=false))]
    pub fn new(
        py: Python<'_>,
        pool_connections: usize,
        pool_maxsize: usize,
        max_retries: Option<Py<PyAny>>,
        pool_block: bool,
    ) -> PyResult<PyClassInitializer<Self>> {
        let mr = match max_retries {
            Some(v) => v,
            None => 0i64.into_pyobject(py)?.into_any().unbind(),
        };
        Ok(PyClassInitializer::from(BaseAdapter).add_subclass(Self {
            pool_connections,
            pool_maxsize,
            max_retries: mr,
            pool_block,
        }))
    }

    pub fn to_retry_dict<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
        retry_to_dict(py, self.max_retries.bind(py))
    }

    fn close(&self) {}

    fn __getstate__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("pool_connections", self.pool_connections)?;
        d.set_item("pool_maxsize", self.pool_maxsize)?;
        d.set_item("max_retries", self.max_retries.bind(py))?;
        d.set_item("pool_block", self.pool_block)?;
        Ok(d)
    }

    fn __setstate__(&mut self, state: &Bound<'_, PyDict>) -> PyResult<()> {
        if let Some(v) = state.get_item("pool_connections")? {
            self.pool_connections = v.extract()?;
        }
        if let Some(v) = state.get_item("pool_maxsize")? {
            self.pool_maxsize = v.extract()?;
        }
        if let Some(v) = state.get_item("max_retries")? {
            self.max_retries = v.unbind();
        }
        if let Some(v) = state.get_item("pool_block")? {
            self.pool_block = v.extract()?;
        }
        Ok(())
    }
}
