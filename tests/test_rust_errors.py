from __future__ import annotations

import pytest

import rrequests
from rrequests import Err, Ok
from rrequests.exceptions import (
    ConnectionError,
    HTTPError,
    JSONDecodeError,
    MissingSchema,
)


def test_result_ok_and_err_combinators() -> None:
    o = Ok(42)
    assert o.is_ok() is True
    assert o.is_err() is False
    assert bool(o) is True
    assert o.unwrap() == 42
    assert o.expect("should exist") == 42
    assert o.unwrap_or(0) == 42
    assert o.unwrap_or_else(lambda _: 0) == 42
    assert o.ok() == 42
    assert o.err() is None
    assert o.map(lambda x: x + 1) == Ok(43)
    assert o.and_then(lambda x: Ok(x * 2)) == Ok(84)
    assert o.map_err(lambda e: e) == Ok(42)
    assert repr(o) == "Ok(42)"
    with pytest.raises(ValueError, match="unwrap_err"):
        o.unwrap_err()

    e = Err(ValueError("boom"))
    assert e.is_ok() is False
    assert e.is_err() is True
    assert bool(e) is False
    assert e.ok() is None
    assert isinstance(e.err(), ValueError)
    assert e.unwrap_or(99) == 99
    assert e.unwrap_or_else(lambda err: len(str(err))) == 4
    assert e.map(lambda x: x + 1).is_err()
    assert e.and_then(lambda x: Ok(x)).is_err()
    assert e.or_else(lambda _: Ok("recovered")) == Ok("recovered")
    assert isinstance(e.unwrap_err(), ValueError)
    with pytest.raises(ValueError, match="boom"):
        e.unwrap()
    with pytest.raises(RuntimeError, match="custom context"):
        e.expect("custom context")


def test_try_get_and_pattern_matching(http_server: str) -> None:
    res = rrequests.try_get(f"{http_server}/get")
    match res:
        case Ok(resp):
            assert resp.status_code == 200
            data = resp.try_json().unwrap()
            assert data["method"] == "GET"
        case Err(err):
            pytest.fail(f"unexpected error: {err}")

    # HTTP 404 with raise_for_status=True returns Err(HTTPError)
    res_404 = rrequests.try_get(f"{http_server}/status/404", raise_for_status=True)
    match res_404:
        case Ok(_):
            pytest.fail("expected Err for 404")
        case Err(err):
            assert isinstance(err, HTTPError)
            assert err.code == "E0301"
            assert err.kind == "http_status"
            assert err.status_code == 404
            assert err.is_status is True
            assert err.is_retryable is False
            rendered = str(err)
            assert "error[E0301]: HTTPError" in rendered
            assert "--> GET " in rendered
            assert "= help:" in rendered

    # Chaining error_for_status().and_then(lambda r: r.try_json())
    chained = (
        rrequests.try_get(f"{http_server}/get")
        .and_then(lambda r: r.error_for_status())
        .and_then(lambda r: r.try_json())
    )
    assert chained.is_ok()
    assert chained.unwrap()["method"] == "GET"


def test_rustc_style_json_decode_and_connection_diagnostics(http_server: str) -> None:
    # Invalid JSON shows rustc-style line + caret + help
    r = rrequests.get(f"{http_server}/invalid-json")
    jres = r.try_json()
    assert jres.is_err()
    err = jres.unwrap_err()
    assert isinstance(err, JSONDecodeError)
    assert err.code == "E0401"
    assert err.kind == "json_decode"
    assert err.is_decode is True
    diag = str(err)
    assert "error[E0401]: JSONDecodeError" in diag
    assert "--> GET " in diag
    assert "1 | " in diag
    assert "^" in diag
    assert "= help:" in diag

    # MissingSchema diagnostic
    mres = rrequests.try_get("example.com/no-scheme")
    assert mres.is_err()
    merr = mres.unwrap_err()
    assert isinstance(merr, MissingSchema)
    assert merr.code == "E0501"
    assert merr.kind == "missing_schema"
    assert "error[E0501]: MissingSchema" in str(merr)
    assert "= help: prepend 'https://' or 'http://' to the URL" in str(merr)

    # ConnectionError diagnostic on unreachable local port
    with rrequests.Session() as s:
        cres = s.try_get("http://127.0.0.1:1/unreachable", timeout=1.0)
    assert cres.is_err()
    cerr = cres.unwrap_err()
    assert isinstance(cerr, ConnectionError)
    assert cerr.code == "E0101"
    assert cerr.is_connect is True
    assert cerr.is_retryable is True
    assert "error[E0101]: ConnectionError" in str(cerr)
    assert "= help:" in str(cerr)
