from __future__ import annotations

import pytest

import rrequests
from rrequests.auth import AuthBase, HTTPBasicAuth
from rrequests.exceptions import TooManyRedirects
from rrequests.structures import CaseInsensitiveDict


def test_session_cookies_persist_and_override(http_server: str) -> None:
    with rrequests.Session() as s:
        r1 = s.get(f"{http_server}/cookies/set", params={"sid": "abc123", "theme": "dark"})
        assert r1.cookies["sid"] == "abc123"
        assert s.cookies["sid"] == "abc123"

        r2 = s.get(f"{http_server}/cookies/echo")
        cookie_hdr = r2.json()["cookie"]
        assert "sid=abc123" in cookie_hdr
        assert "theme=dark" in cookie_hdr


def test_redirects_history_and_limits(http_server: str) -> None:
    r = rrequests.get(f"{http_server}/redirect/3")
    assert r.status_code == 200
    assert len(r.history) == 3
    assert all(h.status_code == 302 for h in r.history)
    assert r.url.endswith("/get")

    r_no = rrequests.get(f"{http_server}/redirect/2", allow_redirects=False)
    assert r_no.status_code == 302
    assert r_no.is_redirect is True
    assert r_no.history == []

    r_perm = rrequests.get(f"{http_server}/redirect-301", allow_redirects=False)
    assert r_perm.is_permanent_redirect is True

    with rrequests.Session() as s:
        s.max_redirects = 2
        with pytest.raises(TooManyRedirects):
            s.get(f"{http_server}/redirect/4")


def test_basic_auth_and_custom_auth(http_server: str) -> None:
    r_unauth = rrequests.get(f"{http_server}/basic-auth/alice/secret")
    assert r_unauth.status_code == 401

    r_tuple = rrequests.get(f"{http_server}/basic-auth/alice/secret", auth=("alice", "secret"))
    assert r_tuple.status_code == 200
    assert r_tuple.json()["user"] == "alice"

    r_obj = rrequests.get(
        f"{http_server}/basic-auth/alice/secret",
        auth=HTTPBasicAuth("alice", "secret"),
    )
    assert r_obj.status_code == 200

    class TokenAuth(AuthBase):
        def __call__(self, req: rrequests.PreparedRequest) -> rrequests.PreparedRequest:
            req.headers["X-Token"] = "bearer-xyz"
            return req

    r_custom = rrequests.get(f"{http_server}/get", auth=TokenAuth())
    assert r_custom.json()["headers"]["x-token"] == "bearer-xyz"


def test_prepared_request_and_hooks(http_server: str) -> None:
    seen: list[int] = []

    def record_status(resp: rrequests.Response, **kwargs: object) -> None:
        seen.append(resp.status_code)

    with rrequests.Session() as s:
        req = rrequests.Request("GET", f"{http_server}/get", params={"p": "1"})
        prep = s.prepare_request(req)
        assert prep.path_url == "/get?p=1"
        prep.register_hook("response", record_status)
        r = s.send(prep)
        assert r.status_code == 200
        assert seen == [200]


def test_case_insensitive_dict_and_codes() -> None:
    d = CaseInsensitiveDict({"Content-Type": "application/json"})
    assert d["content-type"] == "application/json"
    assert "CONTENT-TYPE" in d
    assert list(d.keys()) == ["Content-Type"]

    assert rrequests.codes.ok == 200
    assert rrequests.codes.NOT_FOUND == 404
    assert rrequests.codes["teapot"] == 418
