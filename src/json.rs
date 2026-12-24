use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use serde_json::{Map, Number, Value};

use crate::errors::CoreError;

pub fn py_to_json_bytes(obj: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    let val = py_to_value(obj)?;
    serde_json::to_vec(&val).map_err(|e| PyValueError::new_err(e.to_string()))
}

#[pyfunction]
pub fn json_dumps(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<Py<PyBytes>> {
    let bytes = py_to_json_bytes(obj)?;
    Ok(PyBytes::new(py, &bytes).unbind())
}

#[pyfunction]
pub fn json_loads(py: Python<'_>, data: &[u8]) -> PyResult<Py<PyAny>> {
    json_bytes_to_py(py, data)
}

pub fn json_bytes_to_py(py: Python<'_>, data: &[u8]) -> PyResult<Py<PyAny>> {
    let parsed: Result<Value, CoreError> = py.detach(|| {
        let slice = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
        serde_json::from_slice(slice).map_err(|e| {
            let doc = String::from_utf8_lossy(slice).into_owned();
            let pos = line_col_to_offset(&doc, e.line(), e.column());
            CoreError::JsonDecode {
                msg: e.to_string(),
                doc,
                pos,
            }
        })
    });

    let val = parsed.map_err(|e| e.into_py_err(py))?;
    value_to_py(py, &val)
}

fn py_to_value(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    if obj.is_none() {
        return Ok(Value::Null);
    }
    if obj.is_instance_of::<PyBool>() {
        return Ok(Value::Bool(obj.extract()?));
    }
    if let Ok(i) = obj.cast::<PyInt>() {
        if let Ok(v) = i.extract::<i64>() {
            return Ok(Value::Number(Number::from(v)));
        }
        if let Ok(v) = i.extract::<u64>() {
            return Ok(Value::Number(Number::from(v)));
        }
        let s = i.str()?;
        let parsed: Value = serde_json::from_str(s.to_str()?)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        return Ok(parsed);
    }
    if let Ok(f) = obj.cast::<PyFloat>() {
        let v: f64 = f.extract()?;
        let num = Number::from_f64(v).ok_or_else(|| {
            PyValueError::new_err("Out of range float values are not JSON compliant")
        })?;
        return Ok(Value::Number(num));
    }
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(Value::String(s.to_str()?.to_owned()));
    }
    if let Ok(list) = obj.cast::<PyList>() {
        let mut out = Vec::with_capacity(list.len());
        for item in list.iter() {
            out.push(py_to_value(&item)?);
        }
        return Ok(Value::Array(out));
    }
    if let Ok(tup) = obj.cast::<PyTuple>() {
        let mut out = Vec::with_capacity(tup.len());
        for item in tup.iter() {
            out.push(py_to_value(&item)?);
        }
        return Ok(Value::Array(out));
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        let mut map = Map::with_capacity(dict.len());
        for (k, v) in dict.iter() {
            let key = if let Ok(ks) = k.cast::<PyString>() {
                ks.to_str()?.to_owned()
            } else if k.is_none() {
                "null".to_owned()
            } else if k.is_instance_of::<PyBool>() {
                if k.extract::<bool>()? { "true" } else { "false" }.to_owned()
            } else if k.is_instance_of::<PyInt>() || k.is_instance_of::<PyFloat>() {
                k.str()?.to_str()?.to_owned()
            } else {
                return Err(PyTypeError::new_err(format!(
                    "keys must be str, int, float, bool or None, not {}",
                    k.get_type().name()?
                )));
            };
            map.insert(key, py_to_value(&v)?);
        }
        return Ok(Value::Object(map));
    }

    Err(PyTypeError::new_err(format!(
        "Object of type {} is not JSON serializable",
        obj.get_type().name()?
    )))
}

fn value_to_py(py: Python<'_>, val: &Value) -> PyResult<Py<PyAny>> {
    match val {
        Value::Null => Ok(py.None()),
        Value::Bool(b) => Ok(PyBool::new(py, *b).to_owned().into_any().unbind()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i.into_pyobject(py)?.into_any().unbind())
            } else if let Some(u) = n.as_u64() {
                Ok(u.into_pyobject(py)?.into_any().unbind())
            } else if let Some(f) = n.as_f64() {
                Ok(f.into_pyobject(py)?.into_any().unbind())
            } else {
                Ok(py.None())
            }
        }
        Value::String(s) => Ok(PyString::new(py, s).into_any().unbind()),
        Value::Array(arr) => {
            let list = PyList::empty(py);
            for item in arr {
                list.append(value_to_py(py, item)?)?;
            }
            Ok(list.into_any().unbind())
        }
        Value::Object(map) => {
            let dict = PyDict::new(py);
            for (k, v) in map {
                dict.set_item(k, value_to_py(py, v)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

fn line_col_to_offset(doc: &str, line: usize, col: usize) -> usize {
    if line <= 1 {
        return col.saturating_sub(1).min(doc.len());
    }
    let mut offset = 0;
    for (current_line, chunk) in (1..).zip(doc.split_inclusive('\n')) {
        if current_line == line {
            return (offset + col.saturating_sub(1)).min(doc.len());
        }
        offset += chunk.len();
    }
    doc.len()
}
