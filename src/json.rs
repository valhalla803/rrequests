use std::fmt;

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::errors::CoreError;

/// Serializes a Python object directly into UTF-8 JSON bytes without building
/// an intermediate `serde_json::Value` tree.
pub fn py_to_json_bytes(obj: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    write_py_json(&mut buf, obj)?;
    Ok(buf)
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

const KEY_CACHE_SIZE: usize = 64;

struct KeyCache<'de> {
    slots: [Option<(&'de str, Py<PyString>)>; KEY_CACHE_SIZE],
}

impl<'de> KeyCache<'de> {
    #[inline]
    fn new() -> Self {
        Self {
            slots: [const { None }; KEY_CACHE_SIZE],
        }
    }

    #[inline]
    fn get_or_insert(&mut self, py: Python<'_>, key: &'de str) -> Py<PyString> {
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in key.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        let idx = (h as usize) & (KEY_CACHE_SIZE - 1);
        if let Some((cached_str, ref py_str)) = self.slots[idx]
            && cached_str == key
        {
            return py_str.clone_ref(py);
        }
        let py_str = PyString::new(py, key).unbind();
        self.slots[idx] = Some((key, py_str.clone_ref(py)));
        py_str
    }
}

/// Parses UTF-8 JSON bytes directly into Python objects using a streaming
/// `serde::de::DeserializeSeed`, avoiding any intermediate DOM allocation.
pub fn json_bytes_to_py(py: Python<'_>, data: &[u8]) -> PyResult<Py<PyAny>> {
    let slice = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let mut de = serde_json::Deserializer::from_slice(slice);
    let mut cache = KeyCache::new();
    let seed = PySeed {
        py,
        cache: &mut cache,
    };
    let val = match seed.deserialize(&mut de) {
        Ok(v) => v,
        Err(e) => {
            let doc = String::from_utf8_lossy(slice).into_owned();
            let pos = line_col_to_offset(&doc, e.line(), e.column());
            return Err(CoreError::JsonDecode {
                msg: e.to_string(),
                doc,
                pos,
            }
            .into_py_err(py));
        }
    };
    if let Err(e) = de.end() {
        let doc = String::from_utf8_lossy(slice).into_owned();
        let pos = line_col_to_offset(&doc, e.line(), e.column());
        return Err(CoreError::JsonDecode {
            msg: e.to_string(),
            doc,
            pos,
        }
        .into_py_err(py));
    }
    Ok(val)
}

#[inline]
fn write_json_str(buf: &mut Vec<u8>, s: &str) {
    buf.push(b'"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0c => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                if start < i {
                    buf.extend_from_slice(&bytes[start..i]);
                }
                const HEX: &[u8; 16] = b"0123456789abcdef";
                buf.extend_from_slice(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 0xf) as usize],
                ]);
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        if start < i {
            buf.extend_from_slice(&bytes[start..i]);
        }
        buf.extend_from_slice(esc);
        start = i + 1;
    }
    if start < bytes.len() {
        buf.extend_from_slice(&bytes[start..]);
    }
    buf.push(b'"');
}

fn write_py_json(buf: &mut Vec<u8>, obj: &Bound<'_, PyAny>) -> PyResult<()> {
    if obj.is_none() {
        buf.extend_from_slice(b"null");
        return Ok(());
    }
    if let Ok(s) = obj.cast::<PyString>() {
        write_json_str(buf, &s.to_cow()?);
        return Ok(());
    }
    if let Ok(b) = obj.cast::<PyBool>() {
        if b.is_true() {
            buf.extend_from_slice(b"true");
        } else {
            buf.extend_from_slice(b"false");
        }
        return Ok(());
    }
    if let Ok(i) = obj.cast::<PyInt>() {
        if let Ok(v) = i.extract::<i64>() {
            let mut b = itoa::Buffer::new();
            buf.extend_from_slice(b.format(v).as_bytes());
            return Ok(());
        }
        if let Ok(v) = i.extract::<u64>() {
            let mut b = itoa::Buffer::new();
            buf.extend_from_slice(b.format(v).as_bytes());
            return Ok(());
        }
        let s = i.str()?;
        buf.extend_from_slice(s.to_cow()?.as_bytes());
        return Ok(());
    }
    if let Ok(f) = obj.cast::<PyFloat>() {
        let v: f64 = f.extract()?;
        if !v.is_finite() {
            return Err(PyValueError::new_err(
                "Out of range float values are not JSON compliant",
            ));
        }
        let mut b = ryu::Buffer::new();
        buf.extend_from_slice(b.format_finite(v).as_bytes());
        return Ok(());
    }
    if let Ok(list) = obj.cast::<PyList>() {
        buf.push(b'[');
        for (idx, item) in list.iter().enumerate() {
            if idx > 0 {
                buf.push(b',');
            }
            write_py_json(buf, &item)?;
        }
        buf.push(b']');
        return Ok(());
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        buf.push(b'{');
        let mut first = true;
        for (k, v) in dict.iter() {
            if !first {
                buf.push(b',');
            }
            first = false;
            if let Ok(ks) = k.cast::<PyString>() {
                write_json_str(buf, &ks.to_cow()?);
            } else if k.is_none() {
                buf.extend_from_slice(b"\"null\"");
            } else if let Ok(kb) = k.cast::<PyBool>() {
                buf.extend_from_slice(if kb.is_true() {
                    b"\"true\""
                } else {
                    b"\"false\""
                });
            } else if k.is_instance_of::<PyInt>() || k.is_instance_of::<PyFloat>() {
                let s = k.str()?;
                write_json_str(buf, &s.to_cow()?);
            } else {
                return Err(PyTypeError::new_err(format!(
                    "keys must be str, int, float, bool or None, not {}",
                    k.get_type().name()?
                )));
            }
            buf.push(b':');
            write_py_json(buf, &v)?;
        }
        buf.push(b'}');
        return Ok(());
    }
    if let Ok(tup) = obj.cast::<PyTuple>() {
        buf.push(b'[');
        for (idx, item) in tup.iter().enumerate() {
            if idx > 0 {
                buf.push(b',');
            }
            write_py_json(buf, &item)?;
        }
        buf.push(b']');
        return Ok(());
    }

    Err(PyTypeError::new_err(format!(
        "Object of type {} is not JSON serializable",
        obj.get_type().name()?
    )))
}

struct PySeed<'py, 'c, 'de> {
    py: Python<'py>,
    cache: &'c mut KeyCache<'de>,
}

impl<'de, 'py, 'c> DeserializeSeed<'de> for PySeed<'py, 'c, 'de> {
    type Value = Py<PyAny>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(PyVisitor {
            py: self.py,
            cache: self.cache,
        })
    }
}

struct PyVisitor<'py, 'c, 'de> {
    py: Python<'py>,
    cache: &'c mut KeyCache<'de>,
}

impl<'de, 'py, 'c> Visitor<'de> for PyVisitor<'py, 'c, 'de> {
    type Value = Py<PyAny>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(self.py.None())
    }

    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(PyBool::new(self.py, v).to_owned().into_any().unbind())
    }

    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        v.into_pyobject(self.py)
            .map(|o| o.into_any().unbind())
            .map_err(E::custom)
    }

    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        v.into_pyobject(self.py)
            .map(|o| o.into_any().unbind())
            .map_err(E::custom)
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        v.into_pyobject(self.py)
            .map(|o| o.into_any().unbind())
            .map_err(E::custom)
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(PyString::new(self.py, v).into_any().unbind())
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(PyString::new(self.py, &v).into_any().unbind())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(elem) = seq.next_element_seed(PySeed {
            py: self.py,
            cache: self.cache,
        })? {
            items.push(elem);
        }
        PyList::new(self.py, items)
            .map(|l| l.into_any().unbind())
            .map_err(serde::de::Error::custom)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let dict = PyDict::new(self.py);
        while let Some(key) = map.next_key_seed(PyKeySeed {
            py: self.py,
            cache: self.cache,
        })? {
            let val = map.next_value_seed(PySeed {
                py: self.py,
                cache: self.cache,
            })?;
            dict.set_item(key, val).map_err(serde::de::Error::custom)?;
        }
        Ok(dict.into_any().unbind())
    }
}

struct PyKeySeed<'py, 'c, 'de> {
    py: Python<'py>,
    cache: &'c mut KeyCache<'de>,
}

impl<'de, 'py, 'c> DeserializeSeed<'de> for PyKeySeed<'py, 'c, 'de> {
    type Value = Py<PyString>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(PyKeyVisitor {
            py: self.py,
            cache: self.cache,
        })
    }
}

struct PyKeyVisitor<'py, 'c, 'de> {
    py: Python<'py>,
    cache: &'c mut KeyCache<'de>,
}

impl<'de, 'py, 'c> Visitor<'de> for PyKeyVisitor<'py, 'c, 'de> {
    type Value = Py<PyString>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object key string")
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(self.cache.get_or_insert(self.py, v))
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(PyString::new(self.py, v).unbind())
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(PyString::new(self.py, &v).unbind())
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
