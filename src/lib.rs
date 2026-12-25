mod adapters;
mod auth;
mod client;
mod cookies;
mod errors;
mod fast_path;
mod json;
mod models;
mod request;
mod response;
mod result;
mod runtime;
mod session;
mod sleep;
mod status_codes;
mod structures;
mod utils;

use pyo3::prelude::*;

use adapters::{BaseAdapter, HTTPAdapter, Retry, retry_to_dict};
use auth::{AuthBase, HTTPBasicAuth, HTTPProxyAuth, basic_auth_header, build_digest_header};
use client::{DownloadResult, NativeClient};
use cookies::{build_cookie_header_native, parse_set_cookies};
use json::{json_dumps, json_loads};
use models::{PreparedRequest, Request, Response};
use response::{NativeResponse, gather_responses_async, wait_responses};
use result::{PyErrResult, PyOk};
use runtime::{_resolve_py_future, get_max_concurrency, set_max_concurrency};
use session::{
    AsyncSession, Session, api_download, api_get_many, api_request, get_auto_async, set_auto_async,
};
use sleep::{sleep_async, sleep_sync};
use status_codes::{LookupDict, make_status_codes};
use structures::CaseInsensitiveDict;
use utils::{
    address_in_network, check_header_validity, default_headers, default_user_agent, encode_params,
    from_key_val_list, get_auth_from_url, get_encoding_from_headers, get_environ_proxies,
    guess_filename, has_proxy_env, is_ipv4_address, is_valid_cidr, merge_hooks, merge_setting,
    normalize_target_proxies, parse_dict_header, parse_header_links, parse_list_header,
    prepend_scheme_if_needed, requote_uri, resolve_proxies, select_proxy, should_bypass_proxies,
    split_timeout, to_key_val_list, unquote_header_value, unquote_unreserved, urldefragauth,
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
    m.add_class::<DownloadResult>()?;
    m.add_class::<PyOk>()?;
    m.add_class::<PyErrResult>()?;
    m.add_class::<CaseInsensitiveDict>()?;
    m.add_class::<LookupDict>()?;
    m.add_class::<Retry>()?;
    m.add_class::<BaseAdapter>()?;
    m.add_class::<HTTPAdapter>()?;
    m.add_class::<AuthBase>()?;
    m.add_class::<HTTPBasicAuth>()?;
    m.add_class::<HTTPProxyAuth>()?;
    m.add_class::<Request>()?;
    m.add_class::<PreparedRequest>()?;
    m.add_class::<Response>()?;
    m.add_class::<Session>()?;
    m.add_class::<AsyncSession>()?;

    m.add_function(wrap_pyfunction!(sleep_sync, m)?)?;
    m.add_function(wrap_pyfunction!(sleep_async, m)?)?;
    m.add_function(wrap_pyfunction!(wait_responses, m)?)?;
    m.add_function(wrap_pyfunction!(gather_responses_async, m)?)?;
    m.add_function(wrap_pyfunction!(max_concurrency, m)?)?;
    m.add_function(wrap_pyfunction!(set_concurrency, m)?)?;
    m.add_function(wrap_pyfunction!(get_auto_async, m)?)?;
    m.add_function(wrap_pyfunction!(set_auto_async, m)?)?;
    m.add_function(wrap_pyfunction!(api_request, m)?)?;
    m.add_function(wrap_pyfunction!(api_download, m)?)?;
    m.add_function(wrap_pyfunction!(api_get_many, m)?)?;
    m.add_function(wrap_pyfunction!(json_dumps, m)?)?;
    m.add_function(wrap_pyfunction!(json_loads, m)?)?;
    m.add_function(wrap_pyfunction!(_resolve_py_future, m)?)?;

    m.add_function(wrap_pyfunction!(make_status_codes, m)?)?;
    m.add_function(wrap_pyfunction!(retry_to_dict, m)?)?;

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
    m.add_function(wrap_pyfunction!(default_user_agent, m)?)?;
    m.add_function(wrap_pyfunction!(default_headers, m)?)?;
    m.add_function(wrap_pyfunction!(get_encoding_from_headers, m)?)?;
    m.add_function(wrap_pyfunction!(prepend_scheme_if_needed, m)?)?;
    m.add_function(wrap_pyfunction!(check_header_validity, m)?)?;
    m.add_function(wrap_pyfunction!(get_environ_proxies, m)?)?;
    m.add_function(wrap_pyfunction!(resolve_proxies, m)?)?;
    m.add_function(wrap_pyfunction!(normalize_target_proxies, m)?)?;
    m.add_function(wrap_pyfunction!(has_proxy_env, m)?)?;
    m.add_function(wrap_pyfunction!(split_timeout, m)?)?;
    m.add_function(wrap_pyfunction!(to_key_val_list, m)?)?;
    m.add_function(wrap_pyfunction!(from_key_val_list, m)?)?;
    m.add_function(wrap_pyfunction!(guess_filename, m)?)?;
    m.add_function(wrap_pyfunction!(encode_params, m)?)?;
    m.add_function(wrap_pyfunction!(merge_setting, m)?)?;
    m.add_function(wrap_pyfunction!(merge_hooks, m)?)?;

    Ok(())
}
