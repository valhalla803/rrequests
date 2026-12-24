use std::time::Duration;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::runtime::{runtime, spawn_asyncio_future};

fn validate_duration(seconds: f64) -> PyResult<Duration> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(PyValueError::new_err(
            "sleep length must be a non-negative finite number",
        ));
    }
    Ok(Duration::from_secs_f64(seconds))
}

/// Sleeps on the Tokio timer while releasing the Python GIL so other Python threads
/// and all in-flight Rust HTTP requests keep running uninterrupted.
#[pyfunction]
pub fn sleep_sync(py: Python<'_>, seconds: f64) -> PyResult<()> {
    let dur = validate_duration(seconds)?;
    if dur.is_zero() {
        return Ok(());
    }
    py.detach(|| {
        runtime().block_on(async move {
            tokio::time::sleep(dur).await;
        });
    });
    Ok(())
}

/// Non-blocking async sleep backed by Tokio's timer, bridged to Python's running asyncio loop.
#[pyfunction]
pub fn sleep_async(py: Python<'_>, seconds: f64) -> PyResult<Py<PyAny>> {
    let dur = validate_duration(seconds)?;
    spawn_asyncio_future(
        py,
        async move {
            if !dur.is_zero() {
                tokio::time::sleep(dur).await;
            }
            Ok(())
        },
        |py, ()| Ok(py.None()),
    )
}
