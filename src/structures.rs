use std::sync::RwLock;

use http::{HeaderMap, HeaderName, HeaderValue};
use pyo3::exceptions::{PyKeyError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};

use crate::errors::CoreError;

struct Entry {
    lower: String,
    original: String,
    value: Py<PyAny>,
}

/// Native Rust case-insensitive dictionary preserving original key casing and insertion order.
/// Caches a pre-parsed `http::HeaderMap` so repeated requests on a `Session` avoid
/// re-allocating and re-parsing headers on every call.
#[pyclass(module = "rrequests._core", name = "CaseInsensitiveDict", subclass)]
pub struct CaseInsensitiveDict {
    entries: RwLock<Vec<Entry>>,
    cached_header_map: RwLock<Option<HeaderMap>>,
}

impl CaseInsensitiveDict {
    pub fn from_string_pairs(py: Python<'_>, pairs: &[(String, String)]) -> PyResult<Self> {
        let mut entries: Vec<Entry> = Vec::with_capacity(pairs.len());
        for (name, val) in pairs {
            let lower = name.to_ascii_lowercase();
            if let Some(existing) = entries.iter_mut().find(|e| e.lower == lower) {
                let prev: String = existing.value.bind(py).extract()?;
                let merged = format!("{prev}, {val}");
                existing.original = name.clone();
                existing.value = merged.into_pyobject(py)?.into_any().unbind();
            } else {
                entries.push(Entry {
                    lower,
                    original: name.clone(),
                    value: val.into_pyobject(py)?.into_any().unbind(),
                });
            }
        }
        Ok(Self {
            entries: RwLock::new(entries),
            cached_header_map: RwLock::new(None),
        })
    }

    pub fn to_string_pairs(&self, py: Python<'_>) -> PyResult<Vec<(String, String)>> {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let mut out = Vec::with_capacity(guard.len());
        for e in guard.iter() {
            let val_obj = e.value.bind(py);
            if val_obj.is_none() {
                continue;
            }
            let val_str = if let Ok(s) = val_obj.extract::<String>() {
                s
            } else {
                val_obj.str()?.to_cow()?.into_owned()
            };
            out.push((e.original.clone(), val_str));
        }
        Ok(out)
    }

    pub fn to_header_map(&self, py: Python<'_>) -> PyResult<HeaderMap> {
        if let Ok(cache) = self.cached_header_map.read()
            && let Some(ref map) = *cache
        {
            return Ok(map.clone());
        }

        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let mut map = HeaderMap::with_capacity(guard.len());
        for e in guard.iter() {
            let val_obj = e.value.bind(py);
            if val_obj.is_none() {
                continue;
            }
            let h_name = HeaderName::from_bytes(e.lower.as_bytes()).map_err(|err| {
                CoreError::InvalidHeader(format!("Invalid header name '{}': {err}", e.original))
                    .into_py_err(py)
            })?;
            let h_val = if let Ok(s) = val_obj.cast::<pyo3::types::PyString>() {
                HeaderValue::from_str(&s.to_cow()?)
            } else {
                let s = val_obj.str()?;
                HeaderValue::from_str(&s.to_cow()?)
            }
            .map_err(|err| {
                CoreError::InvalidHeader(format!(
                    "Invalid header value for '{}': {err}",
                    e.original
                ))
                .into_py_err(py)
            })?;
            map.insert(h_name, h_val);
        }
        drop(guard);

        if let Ok(mut cache) = self.cached_header_map.write() {
            *cache = Some(map.clone());
        }
        Ok(map)
    }

    #[inline]
    fn invalidate_cache(&self) {
        if let Ok(mut cache) = self.cached_header_map.write() {
            *cache = None;
        }
    }

    pub fn empty() -> Self {
        Self {
            entries: RwLock::new(Vec::new()),
            cached_header_map: RwLock::new(None),
        }
    }

    pub fn get_ci(&self, py: Python<'_>, key: &str) -> Option<String> {
        let lower = key.to_ascii_lowercase();
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        guard
            .iter()
            .find(|e| e.lower == lower)
            .and_then(|e| e.value.bind(py).extract::<String>().ok())
    }

    pub fn insert_pair(&self, py: Python<'_>, key: String, value: String) -> PyResult<()> {
        let py_val = value.into_pyobject(py)?.into_any().unbind();
        self.set_entry(key, py_val);
        Ok(())
    }

    pub fn clone_dict(&self, py: Python<'_>) -> Self {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let entries = guard
            .iter()
            .map(|e| Entry {
                lower: e.lower.clone(),
                original: e.original.clone(),
                value: e.value.clone_ref(py),
            })
            .collect();
        Self {
            entries: RwLock::new(entries),
            cached_header_map: RwLock::new(None),
        }
    }

    fn set_entry(&self, key: String, value: Py<PyAny>) {
        let lower = key.to_ascii_lowercase();
        let mut guard = self.entries.write().expect("CaseInsensitiveDict lock poisoned");
        if let Some(existing) = guard.iter_mut().find(|e| e.lower == lower) {
            existing.original = key;
            existing.value = value;
        } else {
            guard.push(Entry {
                lower,
                original: key,
                value,
            });
        }
        drop(guard);
        self.invalidate_cache();
    }
}

#[pymethods]
impl CaseInsensitiveDict {
    #[new]
    #[pyo3(signature = (data = None, **kwargs))]
    pub fn new(
        py: Python<'_>,
        data: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Self> {
        let dict = Self {
            entries: RwLock::new(Vec::new()),
            cached_header_map: RwLock::new(None),
        };
        dict.update(py, data, kwargs)?;
        Ok(dict)
    }

    pub fn __setitem__(&self, key: String, value: Py<PyAny>) {
        self.set_entry(key, value);
    }

    pub fn __getitem__(&self, py: Python<'_>, key: &str) -> PyResult<Py<PyAny>> {
        let lower = key.to_ascii_lowercase();
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        if let Some(e) = guard.iter().find(|e| e.lower == lower) {
            return Ok(e.value.clone_ref(py));
        }
        Err(PyKeyError::new_err(key.to_owned()))
    }

    pub fn __delitem__(&self, key: &str) -> PyResult<()> {
        let lower = key.to_ascii_lowercase();
        let mut guard = self.entries.write().expect("CaseInsensitiveDict lock poisoned");
        let before = guard.len();
        guard.retain(|e| e.lower != lower);
        if guard.len() == before {
            return Err(PyKeyError::new_err(key.to_owned()));
        }
        drop(guard);
        self.invalidate_cache();
        Ok(())
    }

    pub fn __contains__(&self, key: &Bound<'_, PyAny>) -> bool {
        let Ok(s) = key.extract::<String>() else {
            return false;
        };
        let lower = s.to_ascii_lowercase();
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        guard.iter().any(|e| e.lower == lower)
    }

    pub fn __len__(&self) -> usize {
        self.entries
            .read()
            .expect("CaseInsensitiveDict lock poisoned")
            .len()
    }

    pub fn __bool__(&self) -> bool {
        self.__len__() > 0
    }

    pub fn __iter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let keys = self.keys(py)?;
        let iter = keys.bind(py).try_iter()?;
        Ok(iter.into_any().unbind())
    }

    #[pyo3(signature = (key, default = None))]
    pub fn get(
        &self,
        py: Python<'_>,
        key: &str,
        default: Option<Py<PyAny>>,
    ) -> Py<PyAny> {
        let lower = key.to_ascii_lowercase();
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        if let Some(e) = guard.iter().find(|e| e.lower == lower) {
            return e.value.clone_ref(py);
        }
        default.unwrap_or_else(|| py.None())
    }

    #[pyo3(signature = (key, *args))]
    pub fn pop(
        &self,
        key: &str,
        args: &Bound<'_, PyTuple>,
    ) -> PyResult<Py<PyAny>> {
        if args.len() > 1 {
            return Err(PyTypeError::new_err(format!(
                "pop expected at most 2 arguments, got {}",
                args.len() + 1
            )));
        }
        let lower = key.to_ascii_lowercase();
        let mut guard = self.entries.write().expect("CaseInsensitiveDict lock poisoned");
        if let Some(pos) = guard.iter().position(|e| e.lower == lower) {
            let entry = guard.remove(pos);
            drop(guard);
            self.invalidate_cache();
            return Ok(entry.value);
        }
        if args.len() == 1 {
            return Ok(args.get_item(0)?.unbind());
        }
        Err(PyKeyError::new_err(key.to_owned()))
    }

    #[pyo3(signature = (key, default = None))]
    pub fn setdefault(
        &self,
        py: Python<'_>,
        key: String,
        default: Option<Py<PyAny>>,
    ) -> Py<PyAny> {
        let lower = key.to_ascii_lowercase();
        let mut guard = self.entries.write().expect("CaseInsensitiveDict lock poisoned");
        if let Some(e) = guard.iter().find(|e| e.lower == lower) {
            return e.value.clone_ref(py);
        }
        let val = default.unwrap_or_else(|| py.None());
        let ret = val.clone_ref(py);
        guard.push(Entry {
            lower,
            original: key,
            value: val,
        });
        drop(guard);
        self.invalidate_cache();
        ret
    }

    pub fn clear(&self) {
        self.entries
            .write()
            .expect("CaseInsensitiveDict lock poisoned")
            .clear();
        self.invalidate_cache();
    }

    pub fn keys(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let list = PyList::empty(py);
        for e in guard.iter() {
            list.append(&e.original)?;
        }
        Ok(list.unbind())
    }

    pub fn values(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let list = PyList::empty(py);
        for e in guard.iter() {
            list.append(e.value.bind(py))?;
        }
        Ok(list.unbind())
    }

    pub fn items(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let list = PyList::empty(py);
        for e in guard.iter() {
            list.append((&e.original, e.value.bind(py)))?;
        }
        Ok(list.unbind())
    }

    pub fn lower_items(&self, py: Python<'_>) -> PyResult<Py<PyList>> {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let list = PyList::empty(py);
        for e in guard.iter() {
            list.append((&e.lower, e.value.bind(py)))?;
        }
        Ok(list.unbind())
    }

    #[pyo3(signature = (other = None, **kwargs))]
    pub fn update(
        &self,
        py: Python<'_>,
        other: Option<&Bound<'_, PyAny>>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<()> {
        if let Some(obj) = other {
            if let Ok(ci) = obj.extract::<PyRef<'_, CaseInsensitiveDict>>() {
                let pairs: Vec<(String, Py<PyAny>)> = {
                    let g = ci.entries.read().expect("CaseInsensitiveDict lock poisoned");
                    g.iter()
                        .map(|e| (e.original.clone(), e.value.clone_ref(py)))
                        .collect()
                };
                for (k, v) in pairs {
                    self.set_entry(k, v);
                }
            } else if let Ok(d) = obj.cast::<PyDict>() {
                for (k, v) in d.iter() {
                    let ks: String = k.extract()?;
                    self.set_entry(ks, v.unbind());
                }
            } else if obj.hasattr("items")? {
                let items = obj.call_method0("items")?;
                for pair in items.try_iter()? {
                    let pair = pair?;
                    let tup = pair.cast::<PyTuple>()?;
                    let ks: String = tup.get_item(0)?.extract()?;
                    let v = tup.get_item(1)?.unbind();
                    self.set_entry(ks, v);
                }
            } else {
                for item in obj.try_iter()? {
                    let item = item?;
                    let mut it = item.try_iter()?;
                    let k = it
                        .next()
                        .ok_or_else(|| PyTypeError::new_err("expected (key, value) pairs"))??;
                    let v = it
                        .next()
                        .ok_or_else(|| PyTypeError::new_err("expected (key, value) pairs"))??;
                    let ks: String = k.extract()?;
                    self.set_entry(ks, v.unbind());
                }
            }
        }
        if let Some(kw) = kwargs {
            for (k, v) in kw.iter() {
                let ks: String = k.extract()?;
                self.set_entry(ks, v.unbind());
            }
        }
        Ok(())
    }

    pub fn copy(&self, py: Python<'_>) -> Self {
        let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let cloned = guard
            .iter()
            .map(|e| Entry {
                lower: e.lower.clone(),
                original: e.original.clone(),
                value: e.value.clone_ref(py),
            })
            .collect();
        Self {
            entries: RwLock::new(cloned),
            cached_header_map: RwLock::new(None),
        }
    }

    pub fn __eq__(&self, py: Python<'_>, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        let other_ci = match CaseInsensitiveDict::new(py, Some(other), None) {
            Ok(ci) => ci,
            Err(_) => return Ok(false),
        };
        let a = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
        let b = other_ci
            .entries
            .read()
            .expect("CaseInsensitiveDict lock poisoned");
        if a.len() != b.len() {
            return Ok(false);
        }
        for ea in a.iter() {
            let Some(eb) = b.iter().find(|e| e.lower == ea.lower) else {
                return Ok(false);
            };
            if !ea.value.bind(py).eq(eb.value.bind(py))? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let dict = PyDict::new(py);
        {
            let guard = self.entries.read().expect("CaseInsensitiveDict lock poisoned");
            for e in guard.iter() {
                dict.set_item(&e.original, e.value.bind(py))?;
            }
        }
        Ok(dict.repr()?.to_cow()?.into_owned())
    }

    pub fn __reduce__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let cls = py.get_type::<CaseInsensitiveDict>();
        let items = self.items(py)?;
        let args = PyTuple::new(py, [items.into_any()])?;
        let out = PyTuple::new(py, [cls.into_any().unbind(), args.into_any().unbind()])?;
        Ok(out.into_any().unbind())
    }
}
