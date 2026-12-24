use std::collections::HashMap;
use pyo3::exceptions::PyKeyError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

#[pyclass(subclass, module = "rrequests.structures")]
#[derive(Debug)]
pub struct LookupDict {
    #[pyo3(get, set)]
    pub name: Option<String>,
    items: HashMap<String, Py<PyAny>>,
}

#[pymethods]
impl LookupDict {
    #[new]
    #[pyo3(signature = (name=None))]
    pub fn new(name: Option<String>) -> Self {
        Self {
            name,
            items: HashMap::new(),
        }
    }

    fn __repr__(&self) -> String {
        match &self.name {
            Some(n) => format!("<lookup '{n}'>"),
            None => "<lookup 'None'>".to_owned(),
        }
    }

    fn __getitem__(&self, py: Python<'_>, key: &str) -> Py<PyAny> {
        self.items
            .get(key)
            .map(|v| v.clone_ref(py))
            .unwrap_or_else(|| py.None())
    }

    fn __setitem__(&mut self, key: String, value: Py<PyAny>) {
        self.items.insert(key, value);
    }

    fn __delitem__(&mut self, key: &str) -> PyResult<()> {
        self.items
            .remove(key)
            .map(|_| ())
            .ok_or_else(|| PyKeyError::new_err(key.to_owned()))
    }

    fn __getattr__(&self, py: Python<'_>, name: &str) -> Py<PyAny> {
        self.items
            .get(name)
            .map(|v| v.clone_ref(py))
            .unwrap_or_else(|| py.None())
    }

    fn __setattr__(&mut self, py: Python<'_>, name: String, value: Py<PyAny>) -> PyResult<()> {
        if name == "name" {
            self.name = value.extract::<Option<String>>(py)?;
        } else {
            self.items.insert(name, value);
        }
        Ok(())
    }

    #[pyo3(signature = (key, default=None))]
    fn get(&self, py: Python<'_>, key: &str, default: Option<Py<PyAny>>) -> Py<PyAny> {
        self.items
            .get(key)
            .map(|v| v.clone_ref(py))
            .unwrap_or_else(|| default.unwrap_or_else(|| py.None()))
    }

    fn __contains__(&self, key: &str) -> bool {
        self.items.contains_key(key)
    }

    fn __len__(&self) -> usize {
        self.items.len()
    }

    fn keys(&self) -> Vec<String> {
        self.items.keys().cloned().collect()
    }

    fn items(&self, py: Python<'_>) -> Vec<(String, Py<PyAny>)> {
        self.items
            .iter()
            .map(|(k, v)| (k.clone(), v.clone_ref(py)))
            .collect()
    }

    fn __getstate__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("name", &self.name)?;
        let entries = PyDict::new(py);
        for (k, v) in &self.items {
            entries.set_item(k, v.bind(py))?;
        }
        d.set_item("items", entries)?;
        Ok(d)
    }

    fn __setstate__(&mut self, state: &Bound<'_, PyDict>) -> PyResult<()> {
        if let Some(n) = state.get_item("name")? {
            self.name = n.extract()?;
        }
        self.items.clear();
        if let Some(entries) = state.get_item("items")?
            && let Ok(dict) = entries.cast::<PyDict>()
        {
            for (k, v) in dict.iter() {
                self.items.insert(k.extract()?, v.unbind());
            }
        }
        Ok(())
    }
}

const STATUS_CODES: &[(u16, &[&str])] = &[
    (100, &["continue"]),
    (101, &["switching_protocols"]),
    (102, &["processing", "early-hints"]),
    (103, &["checkpoint"]),
    (122, &["uri_too_long", "request_uri_too_long"]),
    (200, &["ok", "okay", "all_ok", "all_okay", "all_good", "\\o/", "✓"]),
    (201, &["created"]),
    (202, &["accepted"]),
    (203, &["non_authoritative_info", "non_authoritative_information"]),
    (204, &["no_content"]),
    (205, &["reset_content", "reset"]),
    (206, &["partial_content", "partial"]),
    (207, &["multi_status", "multiple_status", "multi_stati", "multiple_stati"]),
    (208, &["already_reported"]),
    (226, &["im_used"]),
    (300, &["multiple_choices"]),
    (301, &["moved_permanently", "moved", "\\o-"]),
    (302, &["found"]),
    (303, &["see_other", "other"]),
    (304, &["not_modified"]),
    (305, &["use_proxy"]),
    (306, &["switch_proxy"]),
    (307, &["temporary_redirect", "temporary_moved", "temporary"]),
    (308, &["permanent_redirect", "resume_incomplete", "resume"]),
    (400, &["bad_request", "bad"]),
    (401, &["unauthorized"]),
    (402, &["payment_required", "payment"]),
    (403, &["forbidden"]),
    (404, &["not_found", "-o-"]),
    (405, &["method_not_allowed", "not_allowed"]),
    (406, &["not_acceptable"]),
    (407, &["proxy_authentication_required", "proxy_auth", "proxy_authentication"]),
    (408, &["request_timeout", "timeout"]),
    (409, &["conflict"]),
    (410, &["gone"]),
    (411, &["length_required"]),
    (412, &["precondition_failed", "precondition"]),
    (413, &["request_entity_too_large", "content_too_large"]),
    (414, &["request_uri_too_large"]),
    (415, &["unsupported_media_type", "unsupported_media", "media_type"]),
    (416, &["requested_range_not_satisfiable", "requested_range", "range_not_satisfiable"]),
    (417, &["expectation_failed"]),
    (418, &["im_a_teapot", "teapot", "i_am_a_teapot"]),
    (421, &["misdirected_request"]),
    (422, &["unprocessable_entity", "unprocessable", "unprocessable_content"]),
    (423, &["locked"]),
    (424, &["failed_dependency", "dependency"]),
    (425, &["unordered_collection", "unordered", "too_early"]),
    (426, &["upgrade_required", "upgrade"]),
    (428, &["precondition_required", "precondition"]),
    (429, &["too_many_requests", "too_many"]),
    (431, &["header_fields_too_large", "fields_too_large"]),
    (444, &["no_response", "none"]),
    (449, &["retry_with", "retry"]),
    (450, &["blocked_by_windows_parental_controls", "parental_controls"]),
    (451, &["unavailable_for_legal_reasons", "legal_reasons"]),
    (499, &["client_closed_request"]),
    (500, &["internal_server_error", "server_error", "/o\\", "✗"]),
    (501, &["not_implemented"]),
    (502, &["bad_gateway"]),
    (503, &["service_unavailable", "unavailable"]),
    (504, &["gateway_timeout"]),
    (505, &["http_version_not_supported", "http_version"]),
    (506, &["variant_also_negotiates"]),
    (507, &["insufficient_storage"]),
    (509, &["bandwidth_limit_exceeded", "bandwidth"]),
    (510, &["not_extended"]),
    (511, &["network_authentication_required", "network_auth", "network_authentication"]),
];

#[pyfunction]
pub fn make_status_codes(py: Python<'_>) -> PyResult<LookupDict> {
    let mut dict = LookupDict::new(Some("status_codes".to_owned()));
    for &(code, titles) in STATUS_CODES {
        let py_code = code.into_pyobject(py)?.into_any().unbind();
        for &title in titles {
            dict.items.insert(title.to_owned(), py_code.clone_ref(py));
            if !title.starts_with('\\') && !title.starts_with('/') {
                dict.items
                    .insert(title.to_uppercase(), py_code.clone_ref(py));
            }
        }
    }
    Ok(dict)
}
