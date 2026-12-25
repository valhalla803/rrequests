use pyo3::exceptions::{PyBaseException, PyRuntimeError, PyValueError};
use pyo3::prelude::*;

/// Rust-style `Ok(value)` variant of `Result[T, E]`.
/// Supports Python 3.10+ structural pattern matching (`match res: case Ok(val): ...`).
#[pyclass(name = "Ok", module = "rrequests._core", frozen)]
pub struct PyOk {
    #[pyo3(get)]
    pub value: Py<PyAny>,
}

#[pymethods]
impl PyOk {
    #[classattr]
    #[allow(non_upper_case_globals)]
    const __match_args__: (&'static str,) = ("value",);

    #[new]
    pub fn new(value: Py<PyAny>) -> Self {
        Self { value }
    }

    pub fn is_ok(&self) -> bool {
        true
    }

    pub fn is_err(&self) -> bool {
        false
    }

    pub fn ok(&self, py: Python<'_>) -> Py<PyAny> {
        self.value.clone_ref(py)
    }

    pub fn err(&self, py: Python<'_>) -> Py<PyAny> {
        py.None()
    }

    pub fn unwrap(&self, py: Python<'_>) -> Py<PyAny> {
        self.value.clone_ref(py)
    }

    pub fn expect(&self, py: Python<'_>, _msg: &str) -> Py<PyAny> {
        self.value.clone_ref(py)
    }

    pub fn unwrap_or(&self, py: Python<'_>, _default: &Bound<'_, PyAny>) -> Py<PyAny> {
        self.value.clone_ref(py)
    }

    pub fn unwrap_or_else(&self, py: Python<'_>, _op: &Bound<'_, PyAny>) -> Py<PyAny> {
        self.value.clone_ref(py)
    }

    pub fn unwrap_err(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let rep = self.value.bind(py).repr()?;
        Err(PyValueError::new_err(format!(
            "called `Result.unwrap_err()` on an `Ok` value: {}",
            rep.to_cow()?
        )))
    }

    pub fn map(&self, py: Python<'_>, op: &Bound<'_, PyAny>) -> PyResult<Py<Self>> {
        let mapped = op.call1((self.value.bind(py),))?;
        Py::new(py, Self { value: mapped.unbind() })
    }

    pub fn map_err(slf: Py<Self>, _op: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }

    pub fn and_then(&self, py: Python<'_>, op: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        Ok(op.call1((self.value.bind(py),))?.unbind())
    }

    pub fn or_else(slf: Py<Self>, _op: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }

    fn __bool__(&self) -> bool {
        true
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let rep = self.value.bind(py).repr()?;
        Ok(format!("Ok({})", rep.to_cow()?))
    }

    fn __eq__(&self, py: Python<'_>, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        if let Ok(o) = other.cast::<Self>() {
            return self.value.bind(py).eq(o.borrow().value.bind(py));
        }
        Ok(false)
    }
}

/// Rust-style `Err(error)` variant of `Result[T, E]`.
/// Supports Python 3.10+ structural pattern matching (`match res: case Err(err): ...`).
#[pyclass(name = "Err", module = "rrequests._core", frozen)]
pub struct PyErrResult {
    #[pyo3(get)]
    pub error: Py<PyAny>,
}

#[pymethods]
impl PyErrResult {
    #[classattr]
    #[allow(non_upper_case_globals)]
    const __match_args__: (&'static str,) = ("error",);

    #[new]
    pub fn new(error: Py<PyAny>) -> Self {
        Self { error }
    }

    pub fn is_ok(&self) -> bool {
        false
    }

    pub fn is_err(&self) -> bool {
        true
    }

    pub fn ok(&self, py: Python<'_>) -> Py<PyAny> {
        py.None()
    }

    pub fn err(&self, py: Python<'_>) -> Py<PyAny> {
        self.error.clone_ref(py)
    }

    pub fn unwrap(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let err_obj = self.error.bind(py);
        if err_obj.is_instance_of::<PyBaseException>() {
            return Err(PyErr::from_value(err_obj.clone()));
        }
        let s = err_obj.str()?;
        Err(PyRuntimeError::new_err(format!(
            "called `Result.unwrap()` on an `Err` value: {}",
            s.to_cow()?
        )))
    }

    pub fn expect(&self, py: Python<'_>, msg: &str) -> PyResult<Py<PyAny>> {
        let err_obj = self.error.bind(py);
        let s = err_obj.str()?;
        let py_err = PyRuntimeError::new_err(format!("{msg}:\n{}", s.to_cow()?));
        if err_obj.is_instance_of::<PyBaseException>() {
            py_err.set_cause(py, Some(PyErr::from_value(err_obj.clone())));
        }
        Err(py_err)
    }

    pub fn unwrap_or(&self, default: Py<PyAny>) -> Py<PyAny> {
        default
    }

    pub fn unwrap_or_else(&self, py: Python<'_>, op: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        Ok(op.call1((self.error.bind(py),))?.unbind())
    }

    pub fn unwrap_err(&self, py: Python<'_>) -> Py<PyAny> {
        self.error.clone_ref(py)
    }

    pub fn map(slf: Py<Self>, _op: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }

    pub fn map_err(&self, py: Python<'_>, op: &Bound<'_, PyAny>) -> PyResult<Py<Self>> {
        let mapped = op.call1((self.error.bind(py),))?;
        Py::new(py, Self { error: mapped.unbind() })
    }

    pub fn and_then(slf: Py<Self>, _op: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }

    pub fn or_else(&self, py: Python<'_>, op: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        Ok(op.call1((self.error.bind(py),))?.unbind())
    }

    fn __bool__(&self) -> bool {
        false
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let rep = self.error.bind(py).repr()?;
        Ok(format!("Err({})", rep.to_cow()?))
    }

    fn __eq__(&self, py: Python<'_>, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        if let Ok(o) = other.cast::<Self>() {
            return self.error.bind(py).eq(o.borrow().error.bind(py));
        }
        Ok(false)
    }
}

/// Converts a `PyResult<Py<PyAny>>` into either `Ok(val)` or `Err(exc)`.
pub fn py_result_to_result_obj(py: Python<'_>, res: PyResult<Py<PyAny>>) -> PyResult<Py<PyAny>> {
    match res {
        Ok(val) => Ok(Py::new(py, PyOk { value: val })?.into_any()),
        Err(py_err) => {
            let exc = py_err.into_value(py).into_any();
            Ok(Py::new(py, PyErrResult { error: exc })?.into_any())
        }
    }
}
