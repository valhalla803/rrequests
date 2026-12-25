use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Semaphore;

use crate::errors::CoreError;

const DEFAULT_MAX_CONCURRENCY: usize = 128;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static MAX_CONCURRENCY: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_CONCURRENCY);
static CUSTOM_SEMAPHORE: AtomicBool = AtomicBool::new(false);
static DEFAULT_SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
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

#[inline]
pub fn concurrency_semaphore() -> Arc<Semaphore> {
    if !CUSTOM_SEMAPHORE.load(Ordering::Relaxed) {
        return DEFAULT_SEMAPHORE
            .get_or_init(|| Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENCY)))
            .clone();
    }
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
    let lock = SEMAPHORE.get_or_init(|| RwLock::new(Arc::new(Semaphore::new(limit))));
    *lock.write().expect("semaphore lock poisoned") = Arc::new(Semaphore::new(limit));
    CUSTOM_SEMAPHORE.store(true, Ordering::Release);
    Ok(())
}

/// Safe callback scheduled on the event loop thread so concurrent cancellation never
/// triggers `asyncio.InvalidStateError`.
#[pyfunction]
pub fn _resolve_py_future(
    future: &Bound<'_, PyAny>,
    is_error: bool,
    payload: &Bound<'_, PyAny>,
) -> PyResult<()> {
    if future.call_method0("done")?.is_truthy()? {
        return Ok(());
    }
    if is_error {
        let _ = future.call_method1("set_exception", (payload,));
    } else {
        let _ = future.call_method1("set_result", (payload,));
    }
    Ok(())
}

static GET_RUNNING_LOOP: OnceLock<Py<PyAny>> = OnceLock::new();
static RESOLVE_PY_FUTURE: OnceLock<Py<PyAny>> = OnceLock::new();

fn get_running_loop<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
    let getter = if let Some(f) = GET_RUNNING_LOOP.get() {
        f.bind(py).clone()
    } else {
        let f = py.import("asyncio")?.getattr("get_running_loop")?;
        let _ = GET_RUNNING_LOOP.set(f.clone().unbind());
        f
    };
    getter.call0().map_err(|_| {
        PyRuntimeError::new_err("no running asyncio event loop; use inside an async function")
    })
}

fn get_resolver<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
    if let Some(f) = RESOLVE_PY_FUTURE.get() {
        return Ok(f.bind(py).clone());
    }
    let f = py.import("rrequests._core")?.getattr("_resolve_py_future")?;
    let _ = RESOLVE_PY_FUTURE.set(f.clone().unbind());
    Ok(f)
}

/// Returns an already-completed `asyncio.Future` on the running loop without spawning a Tokio task.
pub fn ready_asyncio_future(
    py: Python<'_>,
    result: Result<Py<PyAny>, CoreError>,
) -> PyResult<Py<PyAny>> {
    let event_loop = get_running_loop(py)?;
    let py_future = event_loop.call_method0("create_future")?;
    match result {
        Ok(val) => {
            py_future.call_method1("set_result", (val,))?;
        }
        Err(err) => {
            let py_err = err.into_py_err(py);
            py_future.call_method1("set_exception", (py_err.into_value(py),))?;
        }
    }
    Ok(py_future.unbind())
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
    let event_loop = get_running_loop(py)?;
    let py_future = event_loop.call_method0("create_future")?;
    let resolver = get_resolver(py)?;

    let loop_handle = event_loop.unbind();
    let fut_handle = py_future.clone().unbind();
    let resolver_handle = resolver.unbind();

    runtime().spawn(async move {
        let outcome = fut.await;
        Python::attach(|py| {
            let loop_obj = loop_handle.bind(py);
            let future_obj = fut_handle.bind(py);
            let resolver_fn = resolver_handle.bind(py);

            if let Ok(done) = future_obj.call_method0("done")
                && done.is_truthy().unwrap_or(false)
            {
                return;
            }

            let (is_err, payload) = match outcome {
                Ok(val) => match convert(py, val) {
                    Ok(py_val) => (false, py_val),
                    Err(py_err) => (true, py_err.into_value(py).into_any()),
                },
                Err(core_err) => {
                    let py_err = core_err.into_py_err(py);
                    (true, py_err.into_value(py).into_any())
                }
            };

            let _ = loop_obj.call_method1(
                "call_soon_threadsafe",
                (resolver_fn, future_obj, is_err, payload),
            );
        });
    });

    Ok(py_future.unbind())
}
