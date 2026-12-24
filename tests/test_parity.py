from __future__ import annotations

import asyncio
import io
import os
import pickle
import shutil
import tempfile
from urllib.parse import urlparse

import pytest
from urllib3.util.retry import Retry as Urllib3Retry

import rrequests
from rrequests.adapters import HTTPAdapter, Retry
from rrequests.auth import HTTPDigestAuth
from rrequests.exceptions import RetryError
from rrequests.sessions import _normalize_target_proxies


def test_retries_with_rrequests_retry_and_urllib3_retry(http_server: str) -> None:
    with rrequests.Session() as s:
        retry = Retry(total=3, status_forcelist=[503], backoff_factor=0.01)
        s.mount("http://", HTTPAdapter(max_retries=retry))
        r = s.get(f"{http_server}/flaky/rreq_ok/2")
        assert r.status_code == 200
        assert r.json() == {"attempt": 3, "ok": True}

    with rrequests.Session() as s:
        retry = Urllib3Retry(total=3, status_forcelist=[503], backoff_factor=0.01)
        s.mount("http://", HTTPAdapter(max_retries=retry))
        r = s.get(f"{http_server}/flaky/urllib3_ok/2")
        assert r.status_code == 200
        assert r.json() == {"attempt": 3, "ok": True}

    with rrequests.Session() as s:
        retry = Retry(total=2, status_forcelist=[503], backoff_factor=0.01)
        s.mount("http://", HTTPAdapter(max_retries=retry))
        with pytest.raises(RetryError):
            s.get(f"{http_server}/flaky/exhausted/5")


@pytest.mark.asyncio
async def test_retries_nonblocking_in_async_session(http_server: str) -> None:
    ticks = 0

    async def heartbeat() -> None:
        nonlocal ticks
        while True:
            ticks += 1
            await asyncio.sleep(0.01)

    hb = asyncio.create_task(heartbeat())
    try:
        async with rrequests.AsyncSession() as s:
            retry = Retry(total=3, status_forcelist=[503], backoff_factor=0.02)
            s.mount("http://", HTTPAdapter(max_retries=retry))
            r = await s.get(f"{http_server}/flaky/async_ok/2?retry_after=0.05")
            assert r.status_code == 200
            assert (await r.ajson())["attempt"] == 3
        assert ticks >= 5
    finally:
        hb.cancel()


def test_response_raw_and_copyfileobj(http_server: str) -> None:
    with rrequests.get(f"{http_server}/stream/4", stream=True) as r:
        assert r.raw.status == 200
        buf = io.BytesIO()
        shutil.copyfileobj(r.raw, buf)
        assert buf.getvalue() == b"line-0\nline-1\nline-2\nline-3\n"


def test_chunked_streaming_uploads(http_server: str) -> None:
    def body_gen():
        yield b"hello-"
        yield b"streamed-"
        yield b"world"

    r_gen = rrequests.post(f"{http_server}/upload-chunked", data=body_gen())
    data = r_gen.json()
    assert data["body"] == "hello-streamed-world"
    assert data["chunked"] is True

    file_obj = io.BytesIO(b"chunk-from-bytesio-" * 100)
    r_file = rrequests.post(f"{http_server}/upload-chunked", data=file_obj)
    assert r_file.json()["body"] == "chunk-from-bytesio-" * 100


def test_chardetng_apparent_encoding(http_server: str) -> None:
    r = rrequests.get(f"{http_server}/encoding/sjis")
    assert r.apparent_encoding.lower() in ("shift_jis", "shift-jis", "sjis")
    r.encoding = r.apparent_encoding
    assert "こんにちは世界" in r.text


def test_netrc_and_url_embedded_auth(
    http_server: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    parsed = urlparse(http_server)
    with tempfile.NamedTemporaryFile("w", delete=False) as tf:
        tf.write(f"machine {parsed.hostname} login netuser password netpass\n")
        netrc_path = tf.name

    try:
        monkeypatch.setenv("NETRC", netrc_path)
        r = rrequests.get(f"{http_server}/basic-auth/netuser/netpass")
        assert r.status_code == 200
        assert r.json()["user"] == "netuser"

        with rrequests.Session() as s:
            s.trust_env = False
            r_no_env = s.get(f"{http_server}/basic-auth/netuser/netpass")
            assert r_no_env.status_code == 401
    finally:
        os.unlink(netrc_path)

    # Embedded URL credentials (http://user:pass@host)
    url_with_creds = f"http://urluser:urlpass@{parsed.hostname}:{parsed.port}/basic-auth/urluser/urlpass"
    r_url = rrequests.get(url_with_creds)
    assert r_url.status_code == 200
    assert r_url.json()["user"] == "urluser"


def test_per_host_proxy_selection() -> None:
    proxies = {
        "http": "http://default-proxy:8080",
        "http://10.0.0.1": "http://special-proxy:9090",
        "all://internal.corp": "socks5://corp-proxy:1080",
    }
    res_special = _normalize_target_proxies("http://10.0.0.1/api", proxies)
    assert res_special is not None and res_special["http"] == "http://special-proxy:9090"

    res_corp = _normalize_target_proxies("https://internal.corp/data", proxies)
    assert res_corp is not None and res_corp["https"] == "socks5://corp-proxy:1080"

    res_default = _normalize_target_proxies("http://example.org/", proxies)
    assert res_default is not None and res_default["http"] == "http://default-proxy:8080"


def test_digest_auth_sync_and_auto_async(http_server: str) -> None:
    r = rrequests.get(
        f"{http_server}/digest-auth/alice/secret",
        auth=HTTPDigestAuth("alice", "secret"),
    )
    assert r.status_code == 200
    assert r.json() == {"authenticated": True, "user": "alice"}
    assert len(r.history) == 1
    assert r.history[0].status_code == 401

    with rrequests.auto_async_mode():
        r_auto = rrequests.get(
            f"{http_server}/digest-auth/alice/secret",
            auth=HTTPDigestAuth("alice", "secret"),
        )
        assert r_auto.status_code == 200
        assert r_auto.json() == {"authenticated": True, "user": "alice"}


@pytest.mark.asyncio
async def test_digest_auth_manual_async(http_server: str) -> None:
    async with rrequests.AsyncSession() as s:
        r = await s.get(
            f"{http_server}/digest-auth/alice/secret",
            auth=HTTPDigestAuth("alice", "secret"),
        )
        assert r.status_code == 200
        assert await r.ajson() == {"authenticated": True, "user": "alice"}
        assert len(r.history) == 1


def test_pickle_response_and_session(http_server: str) -> None:
    with rrequests.Session() as s:
        s.headers["X-Test"] = "1"
        r = s.get(f"{http_server}/get", params={"k": "v"})

        restored_r = pickle.loads(pickle.dumps(r))
        assert restored_r.status_code == 200
        assert restored_r.json()["query"]["k"] == "v"
        assert restored_r.headers["content-type"] == r.headers["content-type"]

        restored_s = pickle.loads(pickle.dumps(s))
        assert restored_s.headers["X-Test"] == "1"
        r2 = restored_s.get(f"{http_server}/get")
        assert r2.status_code == 200
        restored_s.close()


def test_resolve_redirects_and_compat_modules(http_server: str) -> None:
    with rrequests.Session() as s:
        r = s.get(f"{http_server}/redirect/2", allow_redirects=False)
        assert r.status_code == 302
        hops = list(s.resolve_redirects(r, r.request))
        assert len(hops) == 2
        assert hops[-1].status_code == 200

    assert isinstance(rrequests.certs.where(), str)
    info = rrequests.help.info()
    assert info["rrequests"]["version"] == rrequests.__version__
    assert rrequests.packages is not None


def test_audit_regression_fixes(http_server: str) -> None:
    # 1. Negative / NaN timeout raises ValueError instead of Rust panic
    with pytest.raises(ValueError):
        rrequests.get(f"{http_server}/get", timeout=-1.0)
    with pytest.raises(ValueError):
        rrequests.get(f"{http_server}/get", timeout=float("nan"))

    # 2. Invalid verify / cert types raise TypeError / ValueError
    with pytest.raises(TypeError):
        rrequests.get(f"{http_server}/get", verify=123)  # type: ignore[arg-type]
    with pytest.raises(ValueError):
        rrequests.get(f"{http_server}/get", cert=("a.pem", "b.pem", "c.pem"))  # type: ignore[arg-type]

    # 3. Session + Request hooks are merged rather than overwritten
    order: list[str] = []
    with rrequests.Session() as s:
        s.hooks["response"].append(lambda r, **kw: order.append("session"))
        r = s.get(
            f"{http_server}/get",
            hooks={"response": [lambda r, **kw: order.append("request")]},
        )
        assert r.status_code == 200
        assert order == ["session", "request"]

    # 4. Pending auto_async response close() aborts in-flight task cleanly
    with rrequests.auto_async_mode():
        pending = rrequests.get(f"{http_server}/delay/5.0")
        assert not pending.is_ready
        pending.close()

    # 5. Embedded URL credentials are stripped from wire URL
    parsed = urlparse(http_server)
    r_auth = rrequests.get(
        f"http://alice:secret@{parsed.hostname}:{parsed.port}/basic-auth/alice/secret"
    )
    assert r_auth.status_code == 200
    assert "alice:secret@" not in r_auth.url

    # 6. Multi-cert CA bundle loads cleanly without failing on multiple PEM blocks
    ca_path = rrequests.certs.where()
    if ca_path:
        r_ca = rrequests.get(f"{http_server}/get", verify=ca_path)
        assert r_ca.status_code == 200

    # 7. Cookie Expires HTTP-date in the past removes the cookie
    from rrequests.cookies import RequestsCookieJar, apply_set_cookie_headers

    jar = RequestsCookieJar()
    apply_set_cookie_headers(jar, ["tok=alive; Path=/"], http_server)
    assert jar["tok"] == "alive"
    apply_set_cookie_headers(
        jar, ["tok=dead; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/"], http_server
    )
    assert "tok" not in jar


@pytest.mark.asyncio
async def test_asyncio_cancellation_is_race_free(http_server: str) -> None:
    async with rrequests.AsyncSession() as s:
        async def fetch() -> rrequests.Response:
            return await s.get(f"{http_server}/delay/2.0")

        t = asyncio.create_task(fetch())
        await asyncio.sleep(0.05)
        t.cancel()
        with pytest.raises(asyncio.CancelledError):
            await t
        await asyncio.sleep(0.05)

