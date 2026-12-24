from __future__ import annotations

import re
import threading
from typing import TYPE_CHECKING, Any

from . import _core
from ._core import AuthBase, HTTPBasicAuth, HTTPProxyAuth
from .utils import parse_dict_header

if TYPE_CHECKING:
    from .models import PreparedRequest, Response


def _basic_auth_str(username: str | bytes, password: str | bytes) -> str:
    u = username.decode("latin-1") if isinstance(username, bytes) else str(username)
    p = password.decode("latin-1") if isinstance(password, bytes) else str(password)
    return _core.basic_auth_header(u, p)


class HTTPDigestAuth(AuthBase):
    """HTTP Digest Authentication powered by Rust hashing (sync, auto_async, asyncio)."""

    def __init__(self, username: str, password: str) -> None:
        self.username = username
        self.password = password
        self._tl = threading.local()

    def _init_state(self) -> None:
        if not hasattr(self._tl, "init"):
            self._tl.init = True
            self._tl.last_nonce = ""
            self._tl.nonce_count = 0
            self._tl.chal = {}
            self._tl.num_401 = 1

    def build_digest_header(self, method: str, url: str) -> str | None:
        chal: dict[str, Any] = self._tl.chal
        nonce = chal.get("nonce")
        if nonce is None:
            return None
        self._tl.nonce_count = self._tl.nonce_count + 1 if nonce == self._tl.last_nonce else 1
        self._tl.last_nonce = nonce
        return _core.build_digest_header(
            self.username, self.password, method, url, chal, self._tl.nonce_count
        )

    def _prepare_retry(self, r: Response) -> PreparedRequest | None:
        self._init_state()
        if r.status_code != 401 or self._tl.num_401 >= 2:
            self._tl.num_401 = 1
            return None
        m = re.search(r"digest\s+(.*)", r.headers.get("www-authenticate", ""), flags=re.IGNORECASE)
        if not m or r.request is None or r._session is None:
            return None
        self._tl.chal = parse_dict_header(m.group(1))
        self._tl.num_401 += 1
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
        kw = {**(r._send_kwargs or {}), **kwargs, "auto_async": False}
        retried = r._session.send(prep, **kw)
        retried.history.insert(0, r._snapshot())
        r._adopt(retried)
        self._tl.num_401 = 1
        return r

    async def handle_401_async(self, r: Response, **kwargs: Any) -> Response:
        prep = self._prepare_retry(r)
        if prep is None or r._session is None:
            return r
        kw = {**(r._send_kwargs or {}), **kwargs, "auto_async": True}
        retried = await r._session.send(prep, **kw)
        retried.history.insert(0, r._snapshot())
        r._adopt(retried)
        self._tl.num_401 = 1
        return r

    def __call__(self, r: PreparedRequest) -> PreparedRequest:
        self._init_state()
        if self._tl.last_nonce:
            digest = self.build_digest_header(r.method or "GET", r.url or "")
            if digest:
                r.headers["Authorization"] = digest
        r.register_hook("response", self.handle_401)
        self._tl.num_401 = 1
        return r


__all__ = ("AuthBase", "HTTPBasicAuth", "HTTPDigestAuth", "HTTPProxyAuth", "_basic_auth_str")
