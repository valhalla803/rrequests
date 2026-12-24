use std::future::Future;
use std::sync::{Arc, OnceLock, RwLock};
use std::sync::atomic::{AtomicUsize, Ordering};

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Semaphore;

use crate::errors::CoreError;

const DEFAULT_MAX_CONCURRENCY: usize = 128;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static MAX_CONCURRENCY: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_CONCURRENCY);
static SEMAPHORE: OnceLock<RwLock<Arc<Semaphore>>> = OnceLock::new();

pub fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .enable_all()
            .thread_name("rrequests-worker")
            .build()
            .expect("failed to initialize Tokio runtime")
    })
}

pub fn concurrency_semaphore() -> Arc<Semaphore> {
    let lock = SEMAPHORE
        .get_or_init(|| RwLock::new(Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENCY))));
    lock.read().expect("semaphore lock poisoned").clone()
}

pub fn get_max_concurrency() -> usize {
    MAX_CONCURRENCY.load(Ordering::Relaxed)
}

pub fn set_max_concurrency(limit: usize) -> PyResult<()> {
    if limit == 0 {
        return Err(PyValueError::new_err("max_concurrency must be at least 1"));
    }
    MAX_CONCURRENCY.store(limit, Ordering::Relaxed);
    let lock = SEMAPHORE
        .get_or_init(|| RwLock::new(Arc::new(Semaphore::new(limit))));
    *lock.write().expect("semaphore lock poisoned") = Arc::new(Semaphore::new(limit));
    Ok(())
}

/// Bridges a Tokio future into a Python `asyncio.Future` without blocking the event loop.
pub fn spawn_asyncio_future<F, T, C>(
    py: Python<'_>,
    fut: F,
    convert: C,
) -> PyResult<Py<PyAny>>
where
    F: Future<Output = Result<T, CoreError>> + Send + 'static,
    T: Send + 'static,
    C: FnOnce(Python<'_>, T) -> PyResult<Py<PyAny>> + Send + 'static,
{
    let asyncio = py.import("asyncio")?;
    let event_loop = asyncio.call_method0("get_running_loop").map_err(|_| {
        PyRuntimeError::new_err("no running asyncio event loop; use inside an async function")
    })?;
    let py_future = event_loop.call_method0("create_future")?;

    let loop_handle = event_loop.unbind();
    let fut_handle = py_future.clone().unbind();

    runtime().spawn(async move {
        let outcome = fut.await;
        Python::attach(|py| {
            let loop_obj = loop_handle.bind(py);
            let future_obj = fut_handle.bind(py);

            if let Ok(done) = future_obj.call_method0("done") {
                if done.is_truthy().unwrap_or(false) {
                    return;
                }
            }

            match outcome {
                Ok(val) => match convert(py, val) {
                    Ok(py_val) => {
                        if let Ok(set_result) = future_obj.getattr("set_result") {
                            let _ = loop_obj.call_method1(
                                "call_soon_threadsafe",
                                (set_result, py_val),
                            );
                        }
                    }
                    Err(py_err) => {
                        if let Ok(set_exc) = future_obj.getattr("set_exception") {
                            let exc_val = py_err.into_value(py);
                            let _ = loop_obj.call_method1(
                                "call_soon_threadsafe",
                                (set_exc, exc_val),
                            );
                        }
                    }
                },
                Err(core_err) => {
                    let py_err = core_err.into_py_err(py);
                    if let Ok(set_exc) = future_obj.getattr("set_exception") {
                        let exc_val = py_err.into_value(py);
                        let _ = loop_obj.call_method1(
                            "call_soon_threadsafe",
                            (set_exc, exc_val),
                        );
                    }
                }
            }
        });
    });

    Ok(py_future.unbind())
}
