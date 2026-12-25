from __future__ import annotations

import io
import pytest

import rrequests
from rrequests.exceptions import (
    ConnectionError,
    HTTPError,
    InvalidSchema,
    JSONDecodeError,
    MissingSchema,
    ReadTimeout,
    StreamConsumedError,
    Timeout,
)


def test_http_methods(http_server: str) -> None:
    for method_name in ("get", "post", "put", "patch", "delete", "options"):
        fn = getattr(rrequests, method_name)
        resp = fn(f"{http_server}/{method_name}")
        assert resp.status_code == 200
        assert resp.ok is True
        assert bool(resp) is True
        assert resp.json()["method"] == method_name.upper()

    head_resp = rrequests.head(f"{http_server}/head")
    assert head_resp.status_code == 200
    assert head_resp.content == b""


def test_query_params_and_headers(http_server: str) -> None:
    resp = rrequests.get(
        f"{http_server}/get",
        params={"q": "rust", "tag": ["a", "b"]},
        headers={"X-Custom-Header": "rrequests-test"},
    )
    data = resp.json()
    assert data["query"]["q"] == "rust"
    assert data["query"]["tag"] == ["a", "b"]
    assert data["headers"]["x-custom-header"] == "rrequests-test"
    assert "rrequests/" in data["headers"]["user-agent"]


def test_json_form_and_raw_bodies(http_server: str) -> None:
    r_json = rrequests.post(f"{http_server}/post", json={"hello": "world", "n": 42})
    assert r_json.json()["json"] == {"hello": "world", "n": 42}
    assert "application/json" in r_json.json()["headers"]["content-type"]

    r_form = rrequests.post(f"{http_server}/post", data={"k1": "v1", "k2": "v2"})
    assert "k1=v1" in r_form.json()["body"]
    assert "k2=v2" in r_form.json()["body"]

    r_raw = rrequests.post(f"{http_server}/post", data=b"raw-bytes-body")
    assert r_raw.json()["body"] == "raw-bytes-body"


def test_multipart_upload(http_server: str) -> None:
    files = {
        "file": ("hello.txt", io.BytesIO(b"file-content-123"), "text/plain"),
    }
    resp = rrequests.post(f"{http_server}/post", data={"meta": "ok"}, files=files)
    body = resp.json()["body"]
    assert "multipart/form-data" in resp.json()["headers"]["content-type"]
    assert "file-content-123" in body
    assert "hello.txt" in body
    assert 'name="meta"' in body


def test_gzip_and_utf8_decoding(http_server: str) -> None:
    r_gz = rrequests.get(f"{http_server}/gzip")
    assert r_gz.json() == {"gzipped": True, "msg": "hello"}

    r_utf = rrequests.get(f"{http_server}/utf8")
    assert r_utf.encoding.lower() == "utf-8"
    assert r_utf.text == "Hello, café — 日本語 — 🚀"


def test_status_and_raise_for_status(http_server: str) -> None:
    r_ok = rrequests.get(f"{http_server}/status/201")
    assert r_ok.status_code == rrequests.codes.created
    r_ok.raise_for_status()

    r_404 = rrequests.get(f"{http_server}/status/404")
    assert r_404.ok is False
    assert bool(r_404) is False
    with pytest.raises(HTTPError) as exc_info:
        r_404.raise_for_status()
    assert exc_info.value.response is r_404
    assert "404 Client Error" in str(exc_info.value)

    r_500 = rrequests.get(f"{http_server}/status/500")
    with pytest.raises(HTTPError) as exc_info:
        r_500.raise_for_status()
    assert "500 Server Error" in str(exc_info.value)


def test_invalid_json_raises_json_decode_error(http_server: str) -> None:
    r = rrequests.get(f"{http_server}/invalid-json")
    with pytest.raises(JSONDecodeError):
        r.json()


def test_streaming_iter_content_and_lines(http_server: str) -> None:
    with rrequests.get(f"{http_server}/stream/5", stream=True) as r:
        lines = list(r.iter_lines(decode_unicode=True))
    assert lines == ["line-0", "line-1", "line-2", "line-3", "line-4"]

    with rrequests.get(f"{http_server}/stream/3", stream=True) as r:
        chunks = list(r.iter_content(chunk_size=4))
        assert b"".join(chunks) == b"line-0\nline-1\nline-2\n"
        with pytest.raises(StreamConsumedError):
            list(r.iter_content(chunk_size=4))


def test_links_header(http_server: str) -> None:
    r = rrequests.get(f"{http_server}/links")
    assert r.links["next"]["url"] == "https://example.com/page/2"
    assert r.links["last"]["url"] == "https://example.com/page/5"


def test_timeout_and_url_errors(http_server: str) -> None:
    with pytest.raises((ReadTimeout, Timeout)):
        rrequests.get(f"{http_server}/delay/1.0", timeout=0.1)

    with pytest.raises(MissingSchema):
        rrequests.get("example.com/no-scheme")

    with pytest.raises(InvalidSchema):
        rrequests.get("ftp://example.com/file")

    with pytest.raises(ConnectionError):
        rrequests.get("http://127.0.0.1:1/unreachable", timeout=1.0)


def test_json_dot_and_bracket_access(http_server: str) -> None:
    payload = {
        "page": 2,
        "url": "https://api.example/custom-url",
        "user": {"name": "Ali", "role": "dev"},
        "items": [{"title": "first"}, {"title": "second"}],
    }
    r = rrequests.post(f"{http_server}/post", json=payload)

    # Classic .json() still returns plain dict and works identically
    raw = r.json()
    assert type(raw) is dict
    assert raw["json"]["page"] == 2

    # Direct dot-access on Response and nested objects/lists
    assert r.json_data if False else r.method == "POST"
    assert r["json"]["page"] == 2
    assert r.j.json.page == 2
    assert r.j.json.user.name == "Ali"
    assert r.j.json.items[0].title == "first"

    # Colliding Response property (r.url is HTTP URL; r["url"] / r.j.url is JSON key)
    assert r.url == f"{http_server}/post"
    assert r.j.json.url == "https://api.example/custom-url"
    assert r["json"]["url"] == "https://api.example/custom-url"

    # Missing key and private attributes raise AttributeError
    with pytest.raises(AttributeError):
        _ = r.nonexistent_field
    with pytest.raises(AttributeError):
        _ = r._nonexistent_private

    # Non-JSON response raises AttributeError on unknown attribute
    plain = rrequests.get(f"{http_server}/not-json")
    with pytest.raises(AttributeError):
        _ = plain.page
