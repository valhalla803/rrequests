from __future__ import annotations

import base64
import hashlib
import os
import re
import threading
import time
from typing import TYPE_CHECKING, Any
from urllib.parse import urlparse

from .utils import parse_dict_header

if TYPE_CHECKING:
    from .models import PreparedRequest, Response


def _basic_auth_str(username: str | bytes, password: str | bytes) -> str:
    u = username.encode("latin-1") if isinstance(username, str) else username
    p = password.encode("latin-1") if isinstance(password, str) else password
    token = base64.b64encode(u + b":" + p).decode("ascii")
    return f"Basic {token}"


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
    """Attaches HTTP Digest Authentication (supports sync, auto_async, and asyncio)."""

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
        realm = chal.get("realm")
        nonce = chal.get("nonce")
        qop = chal.get("qop")
        algorithm = (chal.get("algorithm") or "MD5").upper()
        opaque = chal.get("opaque")

        if realm is None or nonce is None:
            return None

        if algorithm.startswith("SHA-256"):
            hash_fn = lambda s: hashlib.sha256(s.encode("utf-8")).hexdigest()
        elif algorithm.startswith("SHA-512"):
            hash_fn = lambda s: hashlib.sha512(s.encode("utf-8")).hexdigest()
        elif algorithm.startswith("SHA"):
            hash_fn = lambda s: hashlib.sha1(s.encode("utf-8")).hexdigest()
        else:
            hash_fn = lambda s: hashlib.md5(s.encode("utf-8")).hexdigest()

        parsed = urlparse(url)
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"

        a1 = f"{self.username}:{realm}:{self.password}"
        a2 = f"{method}:{path}"
        ha1 = hash_fn(a1)
        ha2 = hash_fn(a2)

        if nonce == self._thread_local.last_nonce:
            self._thread_local.nonce_count += 1
        else:
            self._thread_local.nonce_count = 1
        self._thread_local.last_nonce = nonce

        ncvalue = f"{self._thread_local.nonce_count:08x}"
        cnonce = hashlib.sha1(
            f"{ncvalue}{nonce}{time.ctime()}{os.urandom(8).hex()}".encode("utf-8")
        ).hexdigest()[:16]

        if algorithm.endswith("-SESS"):
            ha1 = hash_fn(f"{ha1}:{nonce}:{cnonce}")

        if not qop:
            respdig = hash_fn(f"{ha1}:{nonce}:{ha2}")
        else:
            respdig = hash_fn(f"{ha1}:{nonce}:{ncvalue}:{cnonce}:auth:{ha2}")

        header = (
            f'username="{self.username}", realm="{realm}", nonce="{nonce}", '
            f'uri="{path}", response="{respdig}"'
        )
        if opaque:
            header += f', opaque="{opaque}"'
        if algorithm:
            header += f', algorithm="{algorithm}"'
        if qop:
            header += f', qop="auth", nc={ncvalue}, cnonce="{cnonce}"'
        return f"Digest {header}"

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
