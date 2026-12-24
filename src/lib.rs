mod client;
mod errors;
mod json;
mod request;
mod response;
mod runtime;
mod sleep;

use pyo3::prelude::*;

use client::NativeClient;
use response::{NativeResponse, wait_responses};
use runtime::{get_max_concurrency, set_max_concurrency};
use sleep::{sleep_async, sleep_sync};

#[pyfunction]
fn max_concurrency() -> usize {
    get_max_concurrency()
}

#[pyfunction]
fn set_concurrency(limit: usize) -> PyResult<()> {
    set_max_concurrency(limit)
}

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<NativeClient>()?;
    m.add_class::<NativeResponse>()?;
    m.add_function(wrap_pyfunction!(sleep_sync, m)?)?;
    m.add_function(wrap_pyfunction!(sleep_async, m)?)?;
    m.add_function(wrap_pyfunction!(wait_responses, m)?)?;
    m.add_function(wrap_pyfunction!(max_concurrency, m)?)?;
    m.add_function(wrap_pyfunction!(set_concurrency, m)?)?;
    Ok(())
}
