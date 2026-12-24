from __future__ import annotations

import codecs
import datetime
import io
import json as _stdlib_json
from collections.abc import AsyncIterator, Callable, Generator, Iterator, Mapping
from typing import TYPE_CHECKING, Any
from urllib.parse import urlencode, urljoin, urlsplit, urlunsplit

from . import _core
from .auth import HTTPBasicAuth
from .cookies import (
    RequestsCookieJar,
    apply_set_cookie_headers,
    build_cookie_header,
    merge_cookies,
)
from .exceptions import (
    HTTPError,
    InvalidSchema,
    InvalidURL,
    JSONDecodeError,
    MissingSchema,
)
from .hooks import default_hooks, dispatch_hook
from .structures import CaseInsensitiveDict
from .utils import (
    check_header_validity,
    get_auth_from_url,
    guess_filename,
    iter_slices,
    parse_header_links,
    requote_uri,
    to_key_val_list,
    urldefragauth,
)

if TYPE_CHECKING:
    from .sessions import Session

REDIRECT_STATI = (301, 302, 303, 307, 308)


def _encode_params(data: Any) -> str:
    if isinstance(data, (str, bytes)):
        return data.decode("utf-8") if isinstance(data, bytes) else data
    pairs: list[tuple[str, str]] = []
    items = data.items() if isinstance(data, Mapping) else data
    for k, vs in items:
        if vs is None:
            continue
        if isinstance(vs, (str, bytes)) or not hasattr(vs, "__iter__"):
            vs = [vs]
        for v in vs:
            if v is not None:
                key = k.decode("utf-8") if isinstance(k, bytes) else str(k)
                val = v.decode("utf-8") if isinstance(v, bytes) else str(v)
                pairs.append((key, val))
    return urlencode(pairs, doseq=True)


def _read_file_bytes(fileobj: Any) -> bytes:
    if isinstance(fileobj, bytes):
        return fileobj
    if isinstance(fileobj, bytearray):
        return bytes(fileobj)
    if isinstance(fileobj, str):
        return fileobj.encode("utf-8")
    if hasattr(fileobj, "read"):
        raw = fileobj.read()
        return raw.encode("utf-8") if isinstance(raw, str) else bytes(raw)
    return str(fileobj).encode("utf-8")


def _encode_multipart_fields(files: Any, data: Any = None) -> list[tuple[Any, ...]]:
    fields: list[tuple[Any, ...]] = []
    if data:
        if isinstance(data, (str, bytes)):
            raise ValueError("Data must not be a string or bytes when uploading files.")
        for k, vs in to_key_val_list(data) or []:
            if isinstance(vs, (str, bytes)) or not hasattr(vs, "__iter__"):
                vs = [vs]
            for v in vs:
                if v is not None:
                    fields.append(("text", str(k), str(v)))

    for k, v in to_key_val_list(files) or []:
        filename: str | None = None
        content_type: str | None = None
        part_headers: list[tuple[str, str]] = []

        if isinstance(v, (tuple, list)):
            if len(v) == 2:
                filename, fileobj = v
            elif len(v) == 3:
                filename, fileobj, content_type = v
            elif len(v) == 4:
                filename, fileobj, content_type, custom_hdrs = v
                if custom_hdrs:
                    part_headers = [(str(hk), str(hv)) for hk, hv in dict(custom_hdrs).items()]
            else:
                raise ValueError(f"Invalid file tuple length for field {k!r}")
        else:
            fileobj = v
            filename = guess_filename(fileobj) or str(k)

        payload = _read_file_bytes(fileobj)
        fields.append(("file", str(k), filename, payload, content_type, part_headers))

    return fields


class RawStream(io.RawIOBase):
    """File-like raw response stream compatible with shutil.copyfileobj(r.raw, dst)."""

    def __init__(self, response: Response) -> None:
        self._response = response
        self._buffer = bytearray()
        self._iter: Iterator[bytes] | None = None
        self._eof = False
        self.decode_content = True

    @property
    def status(self) -> int:
        return self._response.status_code

    @property
    def reason(self) -> str:
        return self._response.reason

    @property
    def headers(self) -> CaseInsensitiveDict:
        return self._response.headers

    def readable(self) -> bool:
        return not self.closed

    def _ensure_iter(self, chunk_size: int = 8192) -> Iterator[bytes]:
        if self._iter is None:
            self._iter = self._response.iter_content(chunk_size=chunk_size)
        return self._iter

    def read(self, size: int | None = -1) -> bytes:
        if self.closed:
            return b""
        if size is None or size < 0:
            chunks = [bytes(self._buffer)] if self._buffer else []
            self._buffer.clear()
            if not self._eof:
                for chunk in self._ensure_iter():
                    chunks.append(chunk)
                self._eof = True
            return b"".join(chunks)

        if size == 0:
            return b""

        while len(self._buffer) < size and not self._eof:
            it = self._ensure_iter(max(size, 8192))
            try:
                chunk = next(it)
            except StopIteration:
                self._eof = True
                break
            self._buffer.extend(chunk)

        out = bytes(self._buffer[:size])
        del self._buffer[:size]
        return out

    def readinto(self, b: Any) -> int:
        data = self.read(len(b))
        n = len(data)
        b[:n] = data
        return n

    def stream(self, amt: int = 65536, decode_content: bool | None = None) -> Iterator[bytes]:
        return self._response.iter_content(chunk_size=amt)

    def close(self) -> None:
        if not self.closed:
            super().close()
            self._response.close()


class RequestHooksMixin:
    hooks: dict[str, list[Callable[..., Any]]]

    def register_hook(self, event: str, hook: Any) -> None:
        if event not in self.hooks:
            raise ValueError(f'Unsupported event specified, with event name "{event}"')
        if callable(hook):
            self.hooks[event].append(hook)
        elif hasattr(hook, "__iter__"):
            self.hooks[event].extend(h for h in hook if callable(h))

    def deregister_hook(self, event: str, hook: Any) -> bool:
        try:
            self.hooks[event].remove(hook)
            return True
        except (KeyError, ValueError):
            return False


class Request(RequestHooksMixin):
    """User-created HTTP Request object, convertible to a PreparedRequest."""

    def __init__(
        self,
        method: str | None = None,
        url: str | None = None,
        headers: Mapping[str, str] | None = None,
        files: Any = None,
        data: Any = None,
        params: Any = None,
        auth: Any = None,
        cookies: Any = None,
        hooks: dict[str, Any] | None = None,
        json: Any = None,
    ) -> None:
        self.hooks = default_hooks()
        for k, v in (hooks or {}).items():
            self.register_hook(event=k, hook=v)

        self.method = method
        self.url = url
        self.headers: dict[str, str] = dict(headers) if headers else {}
        self.files = files
        self.data = data if data is not None else []
        self.json = json
        self.params = params if params is not None else {}
        self.auth = auth
        self.cookies = cookies

    def __repr__(self) -> str:
        return f"<Request [{self.method}]>"

    def prepare(self) -> PreparedRequest:
        p = PreparedRequest()
        p.prepare(
            method=self.method,
            url=self.url,
            headers=self.headers,
            files=self.files,
            data=self.data,
            json=self.json,
            params=self.params,
            auth=self.auth,
            cookies=self.cookies,
            hooks=self.hooks,
        )
        return p


class PreparedRequest(RequestHooksMixin):
    """Fully prepared HTTP request ready to be dispatched by a Session."""

    def __init__(self) -> None:
        self.method: str | None = None
        self.url: str | None = None
        self.headers: CaseInsensitiveDict = CaseInsensitiveDict()
        self._cookies: RequestsCookieJar | None = None
        self.body: Any = None
        self.hooks = default_hooks()
        self._body_position: int | None = None

        self._native_body_bytes: bytes | None = None
        self._native_form_fields: list[tuple[str, str]] | None = None
        self._native_multipart: list[tuple[Any, ...]] | None = None
        self._native_stream_body: Any = None

    def prepare(
        self,
        method: str | None = None,
        url: str | None = None,
        headers: Mapping[str, str] | None = None,
        files: Any = None,
        data: Any = None,
        params: Any = None,
        auth: Any = None,
        cookies: Any = None,
        hooks: dict[str, Any] | None = None,
        json: Any = None,
    ) -> None:
        self.prepare_method(method)
        self.prepare_url(url, params)
        self.prepare_headers(headers)
        self.prepare_cookies(cookies)
        self.prepare_body(data, files, json)
        self.prepare_auth(auth, url)
        self.prepare_hooks(hooks)

    def __repr__(self) -> str:
        return f"<PreparedRequest [{self.method}]>"

    def copy(self) -> PreparedRequest:
        p = PreparedRequest()
        p.method = self.method
        p.url = self.url
        p.headers = self.headers.copy()
        p._cookies = self._cookies.copy() if self._cookies is not None else None
        p.body = self.body
        p.hooks = {k: list(v) for k, v in self.hooks.items()}
        p._body_position = self._body_position
        p._native_body_bytes = self._native_body_bytes
        p._native_form_fields = (
            list(self._native_form_fields) if self._native_form_fields is not None else None
        )
        p._native_multipart = (
            list(self._native_multipart) if self._native_multipart is not None else None
        )
        p._native_stream_body = self._native_stream_body
        return p

    @property
    def path_url(self) -> str:
        if not self.url:
            return "/"
        parts = urlsplit(self.url)
        path = parts.path or "/"
        return f"{path}?{parts.query}" if parts.query else path

    def prepare_method(self, method: str | None) -> None:
        self.method = method.upper() if method is not None else None

    def prepare_url(self, url: str | bytes | None, params: Any) -> None:
        if url is None:
            return
        url_str = (url.decode("utf-8") if isinstance(url, bytes) else str(url)).strip()
        if not url_str:
            raise MissingSchema("Invalid URL '': No scheme supplied.")
        if "://" not in url_str:
            raise MissingSchema(
                f"Invalid URL '{url_str}': No scheme supplied. Perhaps you meant https://{url_str}?"
            )
        parts = urlsplit(url_str)
        scheme = parts.scheme.lower()
        if scheme not in ("http", "https"):
            raise InvalidSchema(f"No connection adapters were found for '{url_str}'")
        if not parts.netloc:
            raise InvalidURL(f"Invalid URL '{url_str}': No host supplied")

        path = parts.path or "/"
        query = parts.query
        if params:
            enc_params = _encode_params(params)
            if enc_params:
                query = f"{query}&{enc_params}" if query else enc_params

        self.url = requote_uri(urlunsplit((scheme, parts.netloc, path, query, parts.fragment)))

    def prepare_headers(self, headers: Mapping[str, str] | None) -> None:
        self.headers = CaseInsensitiveDict()
        if headers:
            for name, value in headers.items():
                if value is None:
                    continue
                check_header_validity((name, value))
                s_name = name.decode("latin-1") if isinstance(name, bytes) else str(name)
                s_val = value.decode("latin-1") if isinstance(value, bytes) else str(value)
                self.headers[s_name] = s_val

    def prepare_body(self, data: Any, files: Any, json: Any = None) -> None:
        self._native_body_bytes = None
        self._native_form_fields = None
        self._native_multipart = None
        self._native_stream_body = None
        self.body = None

        if not data and json is not None:
            encoded = _core.json_dumps(json)
            if "content-type" not in self.headers:
                self.headers["Content-Type"] = "application/json"
            self.body = encoded
            self._native_body_bytes = encoded
            return

        if files:
            self._native_multipart = _encode_multipart_fields(files, data)
            return

        if data is None or data == [] or data == {}:
            return

        if isinstance(data, bytes):
            self.body = data
            self._native_body_bytes = data
        elif isinstance(data, bytearray):
            raw = bytes(data)
            self.body = raw
            self._native_body_bytes = raw
        elif isinstance(data, str):
            raw = data.encode("utf-8")
            self.body = raw
            self._native_body_bytes = raw
        elif hasattr(data, "read"):
            self.body = data
            self._native_stream_body = data
        elif isinstance(data, (Mapping, list, tuple)):
            pairs: list[tuple[str, str]] = []
            items = data.items() if isinstance(data, Mapping) else data
            for k, vs in items:
                if vs is None:
                    continue
                if isinstance(vs, (str, bytes)) or not hasattr(vs, "__iter__"):
                    vs = [vs]
                for v in vs:
                    if v is not None:
                        pairs.append((str(k), str(v)))
            self._native_form_fields = pairs
            self.body = urlencode(pairs)
            if "content-type" not in self.headers:
                self.headers["Content-Type"] = "application/x-www-form-urlencoded"
        elif hasattr(data, "__iter__"):
            self.body = data
            self._native_stream_body = data
        else:
            raw = str(data).encode("utf-8")
            self.body = raw
            self._native_body_bytes = raw

    def prepare_auth(self, auth: Any, url: str | None = "") -> None:
        target = self.url or url or ""
        url_auth = get_auth_from_url(target)
        if any(url_auth):
            if auth is None:
                auth = url_auth
            if self.url:
                self.url = urldefragauth(self.url)
        if auth is None:
            return
        if isinstance(auth, tuple) and len(auth) == 2:
            auth = HTTPBasicAuth(*auth)
        r = auth(self)
        if r is not None and r is not self:
            self.__dict__.update(r.__dict__)

    def prepare_cookies(self, cookies: Any) -> None:
        if isinstance(cookies, RequestsCookieJar):
            self._cookies = cookies
        elif cookies:
            self._cookies = merge_cookies(RequestsCookieJar(), cookies)
        else:
            self._cookies = RequestsCookieJar()

        if self._cookies and self.url:
            header = build_cookie_header(self._cookies, self.url)
            if header and "cookie" not in self.headers:
                self.headers["Cookie"] = header

    def prepare_hooks(self, hooks: dict[str, Any] | None) -> None:
        for event, funcs in (hooks or {}).items():
            self.register_hook(event=event, hook=funcs)


class Response:
    """Thin, zero-overhead facade over Rust `NativeResponse`.

    Properties stay lazy so hot-path calls like `s.get(url).json()` allocate
    zero Python dicts, cookie jars, or timedelta objects.
    """

    __slots__ = (
        "_native",
        "_request",
        "_fast_method",
        "_fast_url",
        "_session",
        "_hooks",
        "_send_kwargs",
        "_resolved",
        "_status_override",
        "_reason_override",
        "_url_override",
        "_headers_cache",
        "_cookies_cache",
        "_elapsed_cache",
        "_history_cache",
        "_encoding_override",
        "_encoding_set",
        "_content_cache",
        "_content_consumed",
        "_raw_stream",
    )

    def __init__(
        self,
        native: _core.NativeResponse | None = None,
        request: PreparedRequest | None = None,
        session: Session | None = None,
        hooks: dict[str, list[Callable[..., Any]]] | None = None,
        send_kwargs: dict[str, Any] | None = None,
        *,
        fast_method: str | None = None,
        fast_url: str | None = None,
    ) -> None:
        self._native = native
        self._request = request
        self._fast_method = fast_method
        self._fast_url = fast_url
        self._session = session
        self._hooks = hooks
        self._send_kwargs = send_kwargs
        self._resolved = native is None
        self._status_override: int | None = None
        self._reason_override: str | None = None
        self._url_override: str | None = None
        self._headers_cache: CaseInsensitiveDict | None = None
        self._cookies_cache: RequestsCookieJar | None = None
        self._elapsed_cache: datetime.timedelta | None = None
        self._history_cache: list[Response] | None = None
        self._encoding_override: str | None = None
        self._encoding_set = False
        self._content_cache: bytes | None = None
        self._content_consumed = False
        self._raw_stream: RawStream | None = None

    @property
    def request(self) -> PreparedRequest | None:
        if self._request is None and self._fast_url is not None:
            p = PreparedRequest()
            p.method = self._fast_method or "GET"
            p.url = self._fast_url
            self._request = p
        return self._request

    @request.setter
    def request(self, value: PreparedRequest | None) -> None:
        self._request = value

    def _sync_session_cookies(self) -> None:
        if self._native is None or self._session is None:
            return
        if self._native.has_set_cookies():
            for hop_url, hdrs in self._native.all_set_cookies():
                apply_set_cookie_headers(self._session.cookies, hdrs, hop_url)

    def _sync_metadata(self, *, run_hooks: bool = True) -> None:
        if self._resolved or self._native is None:
            return
        self._native.resolve()
        self._sync_session_cookies()
        self._resolved = True
        if run_hooks and self._hooks:
            hooks = self._hooks
            self._hooks = None
            dispatch_hook("response", hooks, self, **(self._send_kwargs or {}))

    def _snapshot(self) -> Response:
        snap = Response()
        snap._status_override = self.status_code
        snap._reason_override = self.reason
        snap._url_override = self.url
        snap._headers_cache = self.headers.copy()
        snap._cookies_cache = self.cookies.copy()
        snap._elapsed_cache = self.elapsed
        snap._history_cache = list(self.history)
        snap._encoding_override = self.encoding
        snap._encoding_set = True
        snap._content_cache = self.content
        snap._content_consumed = True
        snap._request = self.request
        return snap

    def _adopt(self, other: Response) -> None:
        for slot in self.__slots__:
            setattr(self, slot, getattr(other, slot))
        self._raw_stream = None

    def __getstate__(self) -> dict[str, Any]:
        self._sync_metadata()
        content = self.content if not self._content_consumed else (self._content_cache or b"")
        return {
            "_status_override": self.status_code,
            "_reason_override": self.reason,
            "_url_override": self.url,
            "_headers_cache": self.headers,
            "_cookies_cache": self.cookies,
            "_elapsed_cache": self.elapsed,
            "_history_cache": self.history,
            "_encoding_override": self.encoding,
            "_encoding_set": True,
            "_content_cache": content,
            "_content_consumed": True,
            "_request": self.request,
        }

    def __setstate__(self, state: dict[str, Any]) -> None:
        for slot in self.__slots__:
            setattr(self, slot, None)
        self._resolved = True
        self._encoding_set = True
        self._content_consumed = True
        for key, value in state.items():
            setattr(self, key, value)

    @property
    def is_ready(self) -> bool:
        return True if self._native is None else self._native.is_ready

    def __await__(self) -> Generator[Any, None, Response]:
        async def _await_self() -> Response:
            if self._native is not None and not self._resolved:
                await self._native.resolve_async()
                self._sync_session_cookies()
                self._resolved = True
                if self._hooks:
                    hooks = self._hooks
                    self._hooks = None
                    kw = self._send_kwargs or {}
                    for hook in hooks.get("response", []):
                        owner = getattr(hook, "__self__", None)
                        async_fn = getattr(owner, "handle_401_async", None)
                        if async_fn is not None and getattr(hook, "__name__", "") == "handle_401":
                            res = await async_fn(self, **kw)
                        else:
                            res = hook(self, **kw)
                            if hasattr(res, "__await__"):
                                res = await res
                        if isinstance(res, Response) and res is not self:
                            self._adopt(res)
            return self

        return _await_self().__await__()

    def __repr__(self) -> str:
        if self._native is not None and not self._resolved and not self._native.is_ready:
            return "<Response [pending]>"
        return f"<Response [{self.status_code}]>"

    def __bool__(self) -> bool:
        return self.ok

    def __enter__(self) -> Response:
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()

    async def __aenter__(self) -> Response:
        await self
        return self

    async def __aexit__(self, *args: Any) -> None:
        self.close()

    def __iter__(self) -> Iterator[bytes]:
        return self.iter_content(128)

    @property
    def raw(self) -> RawStream:
        if self._raw_stream is None:
            self._raw_stream = RawStream(self)
        return self._raw_stream

    @property
    def status_code(self) -> int:
        if self._status_override is not None:
            return self._status_override
        self._sync_metadata()
        return self._native.status_code if self._native is not None else 0

    @status_code.setter
    def status_code(self, value: int) -> None:
        self._status_override = value

    @property
    def reason(self) -> str:
        if self._reason_override is not None:
            return self._reason_override
        self._sync_metadata()
        return self._native.reason if self._native is not None else ""

    @reason.setter
    def reason(self, value: str) -> None:
        self._reason_override = value

    @property
    def url(self) -> str:
        if self._url_override is not None:
            return self._url_override
        self._sync_metadata()
        return self._native.url if self._native is not None else ""

    @url.setter
    def url(self, value: str) -> None:
        self._url_override = value

    @property
    def headers(self) -> CaseInsensitiveDict:
        if self._headers_cache is None:
            self._sync_metadata()
            self._headers_cache = (
                self._native.headers_dict()
                if self._native is not None
                else CaseInsensitiveDict()
            )
        return self._headers_cache

    @headers.setter
    def headers(self, value: Mapping[str, str]) -> None:
        self._headers_cache = CaseInsensitiveDict(value)

    @property
    def cookies(self) -> RequestsCookieJar:
        if self._cookies_cache is None:
            self._sync_metadata()
            jar = RequestsCookieJar()
            if self._native is not None:
                sc = self._native.set_cookies
                if sc:
                    apply_set_cookie_headers(jar, sc, self._native.url)
            self._cookies_cache = jar
        return self._cookies_cache

    @property
    def elapsed(self) -> datetime.timedelta:
        if self._elapsed_cache is None:
            self._sync_metadata()
            secs = self._native.elapsed_secs if self._native is not None else 0.0
            self._elapsed_cache = datetime.timedelta(seconds=secs)
        return self._elapsed_cache

    @property
    def history(self) -> list[Response]:
        if self._history_cache is None:
            self._sync_metadata()
            if self._native is not None:
                self._history_cache = [
                    Response(native=h, request=self._request, session=self._session)
                    for h in self._native.history
                ]
                for hop in self._history_cache:
                    hop._resolved = True
            else:
                self._history_cache = []
        return self._history_cache

    @property
    def encoding(self) -> str | None:
        if self._encoding_set:
            return self._encoding_override
        self._sync_metadata()
        return self._native.header_encoding if self._native is not None else None

    @encoding.setter
    def encoding(self, value: str | None) -> None:
        self._encoding_override = value
        self._encoding_set = True

    @property
    def apparent_encoding(self) -> str:
        self._sync_metadata()
        if self._native is not None:
            return self._native.apparent_encoding
        data = self._content_cache or b""
        try:
            data.decode("utf-8")
            return "UTF-8"
        except UnicodeDecodeError:
            return "ISO-8859-1"

    @property
    def ok(self) -> bool:
        if self._status_override is not None:
            return self._status_override < 400
        self._sync_metadata()
        return self._native.ok if self._native is not None else True

    @property
    def is_redirect(self) -> bool:
        if self._headers_cache is not None or self._status_override is not None:
            return "location" in self.headers and self.status_code in REDIRECT_STATI
        self._sync_metadata()
        return self._native.is_redirect if self._native is not None else False

    @property
    def is_permanent_redirect(self) -> bool:
        if self._headers_cache is not None or self._status_override is not None:
            return "location" in self.headers and self.status_code in (301, 308)
        self._sync_metadata()
        return self._native.is_permanent_redirect if self._native is not None else False

    @property
    def next(self) -> PreparedRequest | None:
        if not self.is_redirect or self.request is None:
            return None
        nxt = self.request.copy()
        nxt.url = urljoin(self.url, self.headers["location"])
        return nxt

    @property
    def content(self) -> bytes:
        if self._content_cache is not None:
            return self._content_cache
        self._sync_metadata()
        if self._native is None:
            return b""
        self._content_cache = self._native.content()
        self._content_consumed = True
        return self._content_cache

    @property
    def text(self) -> str:
        if self._content_cache is not None:
            enc = self.encoding or "utf-8"
            return self._content_cache.decode(enc, errors="replace")
        self._sync_metadata()
        if self._native is None:
            return ""
        return self._native.text(self._encoding_override if self._encoding_set else None)

    def json(self, **kwargs: Any) -> Any:
        if not kwargs and self._content_cache is None and self._native is not None:
            if not self._resolved:
                self._sync_metadata()
            return self._native.json()
        self._sync_metadata()
        if kwargs:
            try:
                return _stdlib_json.loads(self.text, **kwargs)
            except ValueError as e:
                raise JSONDecodeError(str(e), self.text, 0) from e
        if self._content_cache is not None:
            return _core.json_loads(self._content_cache)
        raise JSONDecodeError("Empty response", "", 0)

    async def aread(self) -> bytes:
        await self
        if self._content_cache is not None:
            return self._content_cache
        if self._native is None:
            return b""
        data = await self._native.aread()
        self._content_cache = data
        self._content_consumed = True
        return data

    async def atext(self) -> str:
        await self
        if self._content_cache is not None:
            enc = self.encoding or "utf-8"
            return self._content_cache.decode(enc, errors="replace")
        if self._native is None:
            return ""
        return await self._native.atext(self._encoding_override if self._encoding_set else None)

    async def ajson(self, **kwargs: Any) -> Any:
        await self
        if kwargs:
            txt = await self.atext()
            try:
                return _stdlib_json.loads(txt, **kwargs)
            except ValueError as e:
                raise JSONDecodeError(str(e), txt, 0) from e
        if self._content_cache is not None:
            return _core.json_loads(self._content_cache)
        if self._native is None:
            raise JSONDecodeError("Empty response", "", 0)
        return await self._native.ajson()

    def iter_content(
        self, chunk_size: int | None = 1, decode_unicode: bool = False
    ) -> Iterator[Any]:
        self._sync_metadata()
        size = chunk_size if chunk_size and chunk_size > 0 else 8192

        def _gen() -> Iterator[bytes]:
            if self._content_cache is not None:
                yield from iter_slices(self._content_cache, chunk_size)  # type: ignore[misc]
                return
            if self._native is None:
                return
            if self._native.is_buffered():
                yield from iter_slices(self.content, chunk_size)  # type: ignore[misc]
                return
            while True:
                chunk = self._native.next_chunk(size)
                if chunk is None:
                    self._content_consumed = True
                    break
                yield chunk

        if not decode_unicode:
            return _gen()

        enc = self.encoding or "utf-8"

        def _decoded_gen() -> Iterator[str]:
            decoder = codecs.getincrementaldecoder(enc)(errors="replace")
            for chunk in _gen():
                piece = decoder.decode(chunk, final=False)
                if piece:
                    yield piece
            tail = decoder.decode(b"", final=True)
            if tail:
                yield tail

        return _decoded_gen()

    def iter_lines(
        self,
        chunk_size: int = 512,
        decode_unicode: bool = False,
        delimiter: bytes | str | None = None,
    ) -> Iterator[Any]:
        pending: Any = None
        for chunk in self.iter_content(chunk_size=chunk_size, decode_unicode=decode_unicode):
            if pending is not None:
                chunk = pending + chunk
            lines = chunk.split(delimiter) if delimiter else chunk.splitlines()
            if lines and lines[-1] and chunk and lines[-1][-1] == chunk[-1]:
                pending = lines.pop()
            else:
                pending = None
            yield from lines
        if pending is not None:
            yield pending

    async def aiter_content(
        self, chunk_size: int | None = 8192, decode_unicode: bool = False
    ) -> AsyncIterator[Any]:
        await self
        size = chunk_size if chunk_size and chunk_size > 0 else 8192
        enc = self.encoding or "utf-8"
        decoder = codecs.getincrementaldecoder(enc)(errors="replace") if decode_unicode else None

        if self._content_cache is not None or (
            self._native is not None and self._native.is_buffered()
        ):
            data = await self.aread()
            for piece in iter_slices(data, chunk_size):
                if decoder is not None:
                    decoded = decoder.decode(piece, final=False)  # type: ignore[arg-type]
                    if decoded:
                        yield decoded
                else:
                    yield piece
            if decoder is not None:
                tail = decoder.decode(b"", final=True)
                if tail:
                    yield tail
            return

        if self._native is None:
            return

        while True:
            chunk = await self._native.anext_chunk(size)
            if chunk is None:
                self._content_consumed = True
                break
            if decoder is not None:
                decoded = decoder.decode(chunk, final=False)
                if decoded:
                    yield decoded
            else:
                yield chunk

        if decoder is not None:
            tail = decoder.decode(b"", final=True)
            if tail:
                yield tail

    async def aiter_lines(
        self,
        chunk_size: int = 8192,
        decode_unicode: bool = False,
        delimiter: bytes | str | None = None,
    ) -> AsyncIterator[Any]:
        pending: Any = None
        async for chunk in self.aiter_content(
            chunk_size=chunk_size, decode_unicode=decode_unicode
        ):
            if pending is not None:
                chunk = pending + chunk
            lines = chunk.split(delimiter) if delimiter else chunk.splitlines()
            if lines and lines[-1] and chunk and lines[-1][-1] == chunk[-1]:
                pending = lines.pop()
            else:
                pending = None
            for line in lines:
                yield line
        if pending is not None:
            yield pending

    @property
    def links(self) -> dict[str, dict[str, str]]:
        header = self.headers.get("link")
        resolved: dict[str, dict[str, str]] = {}
        if header:
            for link in parse_header_links(header):
                key = link.get("rel") or link.get("url")
                if key:
                    resolved[key] = link
        return resolved

    def raise_for_status(self) -> None:
        code = self.status_code
        if 400 <= code < 500:
            raise HTTPError(f"{code} Client Error: {self.reason} for url: {self.url}", response=self)
        if 500 <= code < 600:
            raise HTTPError(f"{code} Server Error: {self.reason} for url: {self.url}", response=self)

    def close(self) -> None:
        if self._native is not None:
            self._native.close()
