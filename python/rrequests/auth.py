from __future__ import annotations

import re
import threading
from typing import TYPE_CHECKING, Any

from . import _core
from .utils import parse_dict_header

if TYPE_CHECKING:
    from .models import PreparedRequest, Response


def _basic_auth_str(username: str | bytes, password: str | bytes) -> str:
    u = username.decode("latin-1") if isinstance(username, bytes) else str(username)
    p = password.decode("latin-1") if isinstance(password, bytes) else str(password)
    return _core.basic_auth_header(u, p)


class AuthBase:
    """Base class for authentication handlers."""

    def __call__(self, r: PreparedRequest) -> PreparedRequest:
        raise NotImplementedError("Auth hooks must be callable.")


class HTTPBasicAuth(AuthBase):
    """Attaches HTTP Basic Authentication to the given request."""

    def __init__(self, username: str | bytes, password: str | bytes) -> None:
        self.username = username
        self.password = password

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, HTTPBasicAuth):
            return False
        return self.username == other.username and self.password == other.password

    def __call__(self, r: PreparedRequest) -> PreparedRequest:
        r.headers["Authorization"] = _basic_auth_str(self.username, self.password)
        return r


class HTTPProxyAuth(HTTPBasicAuth):
    """Attaches HTTP Proxy Basic Authentication to the given request."""

    def __call__(self, r: PreparedRequest) -> PreparedRequest:
        r.headers["Proxy-Authorization"] = _basic_auth_str(self.username, self.password)
        return r


class HTTPDigestAuth(AuthBase):
    """Attaches HTTP Digest Authentication powered by Rust hashing (sync, auto_async, asyncio)."""

    def __init__(self, username: str, password: str) -> None:
        self.username = username
        self.password = password
        self._thread_local = threading.local()

    def _init_state(self) -> None:
        if not hasattr(self._thread_local, "init"):
            self._thread_local.init = True
            self._thread_local.last_nonce = ""
            self._thread_local.nonce_count = 0
            self._thread_local.chal = {}
            self._thread_local.num_401_calls = 1

    def build_digest_header(self, method: str, url: str) -> str | None:
        chal: dict[str, Any] = self._thread_local.chal
        nonce = chal.get("nonce")
        if nonce is None:
            return None
        if nonce == self._thread_local.last_nonce:
            self._thread_local.nonce_count += 1
        else:
            self._thread_local.nonce_count = 1
        self._thread_local.last_nonce = nonce

        return _core.build_digest_header(
            self.username,
            self.password,
            method,
            url,
            chal,
            self._thread_local.nonce_count,
        )

    def _prepare_retry(self, r: Response) -> PreparedRequest | None:
        self._init_state()
        if r.status_code != 401 or self._thread_local.num_401_calls >= 2:
            self._thread_local.num_401_calls = 1
            return None

        auth_header = r.headers.get("www-authenticate", "")
        match = re.search(r"digest\s+(.*)", auth_header, flags=re.IGNORECASE)
        if not match:
            return None

        self._thread_local.chal = parse_dict_header(match.group(1))
        self._thread_local.num_401_calls += 1

        if r.request is None or r._session is None:
            return None

        prep = r.request.copy()
        prep.deregister_hook("response", self.handle_401)
        digest = self.build_digest_header(prep.method or "GET", prep.url or "")
        if not digest:
            return None
        prep.headers["Authorization"] = digest
        return prep

    def handle_401(self, r: Response, **kwargs: Any) -> Response:
        prep = self._prepare_retry(r)
        if prep is None or r._session is None:
            return r

        send_kwargs = dict(r._send_kwargs)
        send_kwargs.update(kwargs)
        send_kwargs["auto_async"] = False
        retried = r._session.send(prep, **send_kwargs)
        retried.history.insert(0, r._snapshot())
        r._adopt(retried)
        self._thread_local.num_401_calls = 1
        return r

    async def handle_401_async(self, r: Response, **kwargs: Any) -> Response:
        prep = self._prepare_retry(r)
        if prep is None or r._session is None:
            return r

        send_kwargs = dict(r._send_kwargs)
        send_kwargs.update(kwargs)
        send_kwargs["auto_async"] = True
        retried = await r._session.send(prep, **send_kwargs)
        retried.history.insert(0, r._snapshot())
        r._adopt(retried)
        self._thread_local.num_401_calls = 1
        return r

    def __call__(self, r: PreparedRequest) -> PreparedRequest:
        self._init_state()
        if self._thread_local.last_nonce:
            digest = self.build_digest_header(r.method or "GET", r.url or "")
            if digest:
                r.headers["Authorization"] = digest
        r.register_hook("response", self.handle_401)
        self._thread_local.num_401_calls = 1
        return r
