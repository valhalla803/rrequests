from __future__ import annotations

import pytest

import rrequests
from rrequests.exceptions import (
    ConnectionError,
    HTTPError,
    JSONDecodeError,
    MissingSchema,
)


def test_rustc_style_http_error_diagnostic(http_server: str) -> None:
    r = rrequests.get(f"{http_server}/status/404")
    with pytest.raises(HTTPError) as exc_info:
        r.raise_for_status()

    err = exc_info.value
    assert err.code == "E0301"
    assert err.kind == "http_status"
    assert err.status_code == 404
    assert err.is_status is True
    assert err.is_retryable is False
    rendered = str(err)
    assert "error[E0301]: HTTPError" in rendered
    assert "--> GET " in rendered
    assert "= help:" in rendered


def test_rustc_style_json_decode_and_connection_diagnostics(http_server: str) -> None:
    # Invalid JSON shows rustc-style line + caret + help
    r = rrequests.get(f"{http_server}/invalid-json")
    with pytest.raises(JSONDecodeError) as exc_info:
        r.json()

    err = exc_info.value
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
    with pytest.raises(MissingSchema) as minfo:
        rrequests.get("example.com/no-scheme")
    merr = minfo.value
    assert merr.code == "E0501"
    assert merr.kind == "missing_schema"
    assert "error[E0501]: MissingSchema" in str(merr)
    assert "= help: prepend 'https://' or 'http://' to the URL" in str(merr)

    # ConnectionError diagnostic on unreachable local port
    with rrequests.Session() as s:
        with pytest.raises(ConnectionError) as cinfo:
            s.get("http://127.0.0.1:1/unreachable", timeout=1.0)
    cerr = cinfo.value
    assert cerr.code == "E0101"
    assert cerr.is_connect is True
    assert cerr.is_retryable is True
    assert "error[E0101]: ConnectionError" in str(cerr)
    assert "= help:" in str(cerr)

    colored = cerr.format_diagnostic(color=True)
    assert "\x1b[1;31merror[E0101]\x1b[0m" in colored
    assert "\x1b[1;36m= help:\x1b[0m" in colored
    plain = cerr.format_diagnostic(color=False)
    assert "\x1b[" not in plain
