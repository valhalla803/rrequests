mod auth;
mod client;
mod cookies;
mod errors;
mod fast_path;
mod json;
mod request;
mod response;
mod runtime;
mod sleep;
mod structures;
mod utils;

use pyo3::prelude::*;

use auth::{basic_auth_header, build_digest_header};
use client::NativeClient;
use cookies::{build_cookie_header_native, parse_set_cookies};
use json::{json_dumps, json_loads};
use response::{NativeResponse, wait_responses};
use runtime::{_resolve_py_future, get_max_concurrency, set_max_concurrency};
use sleep::{sleep_async, sleep_sync};
use structures::CaseInsensitiveDict;
use utils::{
    address_in_network, get_auth_from_url, is_ipv4_address, is_valid_cidr, parse_dict_header,
    parse_header_links, parse_list_header, requote_uri, select_proxy, should_bypass_proxies,
    unquote_header_value, unquote_unreserved, urldefragauth,
};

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
    m.add_class::<CaseInsensitiveDict>()?;

    m.add_function(wrap_pyfunction!(sleep_sync, m)?)?;
    m.add_function(wrap_pyfunction!(sleep_async, m)?)?;
    m.add_function(wrap_pyfunction!(wait_responses, m)?)?;
    m.add_function(wrap_pyfunction!(max_concurrency, m)?)?;
    m.add_function(wrap_pyfunction!(set_concurrency, m)?)?;
    m.add_function(wrap_pyfunction!(json_dumps, m)?)?;
    m.add_function(wrap_pyfunction!(json_loads, m)?)?;
    m.add_function(wrap_pyfunction!(_resolve_py_future, m)?)?;

    m.add_function(wrap_pyfunction!(basic_auth_header, m)?)?;
    m.add_function(wrap_pyfunction!(build_digest_header, m)?)?;
    m.add_function(wrap_pyfunction!(parse_set_cookies, m)?)?;
    m.add_function(wrap_pyfunction!(build_cookie_header_native, m)?)?;

    m.add_function(wrap_pyfunction!(unquote_header_value, m)?)?;
    m.add_function(wrap_pyfunction!(parse_list_header, m)?)?;
    m.add_function(wrap_pyfunction!(parse_dict_header, m)?)?;
    m.add_function(wrap_pyfunction!(parse_header_links, m)?)?;
    m.add_function(wrap_pyfunction!(requote_uri, m)?)?;
    m.add_function(wrap_pyfunction!(unquote_unreserved, m)?)?;
    m.add_function(wrap_pyfunction!(get_auth_from_url, m)?)?;
    m.add_function(wrap_pyfunction!(urldefragauth, m)?)?;
    m.add_function(wrap_pyfunction!(is_ipv4_address, m)?)?;
    m.add_function(wrap_pyfunction!(is_valid_cidr, m)?)?;
    m.add_function(wrap_pyfunction!(address_in_network, m)?)?;
    m.add_function(wrap_pyfunction!(should_bypass_proxies, m)?)?;
    m.add_function(wrap_pyfunction!(select_proxy, m)?)?;

    Ok(())
}
