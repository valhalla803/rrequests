from __future__ import annotations

import codecs
import datetime
import io
import json as _stdlib_json
from collections.abc import AsyncIterator, Callable, Generator, Iterator, Mapping
from typing import TYPE_CHECKING, Any
from urllib.parse import urlencode, urlsplit, urlunsplit

from . import _core
from .auth import HTTPBasicAuth
from .cookies import RequestsCookieJar, apply_set_cookie_headers, build_cookie_header, merge_cookies
from .exceptions import (
    HTTPError,
    InvalidHeader,
    InvalidSchema,
    InvalidURL,
    JSONDecodeError,
    MissingSchema,
)
from .hooks import default_hooks, dispatch_hook
from .structures import CaseInsensitiveDict
from .utils import (
    check_header_validity,
    guess_filename,
    iter_slices,
    parse_header_links,
    requote_uri,
    to_key_val_list,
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
        if isinstance(raw, str):
            return raw.encode("utf-8")
        return bytes(raw)
    return str(fileobj).encode("utf-8")


def _encode_multipart_fields(
    files: Any, data: Any = None
) -> list[tuple[Any, ...]]:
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
        self.headers: CaseInsensitiveDict[str] = CaseInsensitiveDict()
        self._cookies: RequestsCookieJar | None = None
        self.body: bytes | str | None = None
        self.hooks = default_hooks()
        self._body_position: int | None = None

        # Native fast-path payload fields populated alongside standard body.
        self._native_body_bytes: bytes | None = None
        self._native_form_fields: list[tuple[str, str]] | None = None
        self._native_json_obj: Any = None
        self._has_native_json: bool = False
        self._native_multipart: list[tuple[Any, ...]] | None = None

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
        p._native_json_obj = self._native_json_obj
        p._has_native_json = self._has_native_json
        p._native_multipart = (
            list(self._native_multipart) if self._native_multipart is not None else None
        )
        return p

    @property
    def path_url(self) -> str:
        if not self.url:
            return "/"
        parts = urlsplit(self.url)
        path = parts.path or "/"
        if parts.query:
            return f"{path}?{parts.query}"
        return path

    def prepare_method(self, method: str | None) -> None:
        self.method = method.upper() if method is not None else None

    def prepare_url(self, url: str | bytes | None, params: Any) -> None:
        if url is None:
            return
        url_str = url.decode("utf-8") if isinstance(url, bytes) else str(url)
        url_str = url_str.strip()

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

        rebuilt = urlunsplit((scheme, parts.netloc, path, query, parts.fragment))
        self.url = requote_uri(rebuilt)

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
        self._native_json_obj = None
        self._has_native_json = False
        self._native_multipart = None
        self.body = None

        if not data and json is not None:
            self._native_json_obj = json
            self._has_native_json = True
            if "content-type" not in self.headers:
                self.headers["Content-Type"] = "application/json"
            self.body = _stdlib_json.dumps(json).encode("utf-8")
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
            raw = _read_file_bytes(data)
            self.body = raw
            self._native_body_bytes = raw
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
            chunks: list[bytes] = []
            for item in data:
                if isinstance(item, bytes):
                    chunks.append(item)
                elif isinstance(item, str):
                    chunks.append(item.encode("utf-8"))
                else:
                    chunks.append(bytes(item))
            raw = b"".join(chunks)
            self.body = raw
            self._native_body_bytes = raw
        else:
            raw = str(data).encode("utf-8")
            self.body = raw
            self._native_body_bytes = raw

    def prepare_auth(self, auth: Any, url: str | None = "") -> None:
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
    """HTTP response backed by Rust NativeResponse.

    Supports synchronous access, transparent auto_async lazy resolution,
    and direct `await response` inside asyncio coroutines.
    """

    def __init__(
        self,
        native: _core.NativeResponse | None = None,
        request: PreparedRequest | None = None,
        session: Session | None = None,
        hooks: dict[str, list[Callable[..., Any]]] | None = None,
    ) -> None:
        self._native = native
        self.request = request
        self._session = session
        self._hooks = hooks
        self._metadata_synced = False
        self._status_code: int | None = None
        self._reason: str = ""
        self._url: str = ""
        self._headers: CaseInsensitiveDict[str] = CaseInsensitiveDict()
        self._cookies: RequestsCookieJar = RequestsCookieJar()
        self._elapsed: datetime.timedelta = datetime.timedelta(0)
        self._history: list[Response] = []
        self._encoding: str | None = None
        self._content_cache: bytes | None = None
        self._content_consumed: bool = False
        self.raw: Any = None

    @property
    def is_ready(self) -> bool:
        """True if an in-flight auto_async response has finished receiving headers."""
        if self._native is None:
            return True
        return self._native.is_ready

    def _sync_metadata(self) -> None:
        if self._metadata_synced or self._native is None:
            return
        self._native.resolve()
        self._status_code = self._native.status_code
        self._reason = self._native.reason
        self._url = self._native.url
        self._elapsed = datetime.timedelta(seconds=self._native.elapsed_secs)

        hdrs: CaseInsensitiveDict[str] = CaseInsensitiveDict()
        for name, val in self._native.headers:
            if name in hdrs:
                hdrs[name] = f"{hdrs[name]}, {val}"
            else:
                hdrs[name] = val
        self._headers = hdrs
        self._encoding = self._native.header_encoding

        self._history = []
        for hop_native in self._native.history:
            hop = Response(native=hop_native, request=self.request, session=self._session)
            hop._sync_metadata()
            self._history.append(hop)

        set_cookies = self._native.set_cookies
        if set_cookies:
            apply_set_cookie_headers(self._cookies, set_cookies, self._url)
            if self._session is not None:
                apply_set_cookie_headers(self._session.cookies, set_cookies, self._url)

        self._metadata_synced = True

        if self._hooks:
            dispatch_hook("response", self._hooks, self)

    def __await__(self) -> Generator[Any, None, Response]:
        async def _await_self() -> Response:
            if self._native is not None and not self._metadata_synced:
                await self._native.resolve_async()
                self._sync_metadata()
            return self

        return _await_self().__await__()

    def __repr__(self) -> str:
        if self._native is not None and not self._metadata_synced and not self._native.is_ready:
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
    def status_code(self) -> int:
        self._sync_metadata()
        return self._status_code if self._status_code is not None else 0

    @status_code.setter
    def status_code(self, value: int) -> None:
        self._status_code = value

    @property
    def reason(self) -> str:
        self._sync_metadata()
        return self._reason

    @reason.setter
    def reason(self, value: str) -> None:
        self._reason = value

    @property
    def url(self) -> str:
        self._sync_metadata()
        return self._url

    @url.setter
    def url(self, value: str) -> None:
        self._url = value

    @property
    def headers(self) -> CaseInsensitiveDict[str]:
        self._sync_metadata()
        return self._headers

    @headers.setter
    def headers(self, value: Mapping[str, str]) -> None:
        self._headers = CaseInsensitiveDict(value)

    @property
    def cookies(self) -> RequestsCookieJar:
        self._sync_metadata()
        return self._cookies

    @property
    def elapsed(self) -> datetime.timedelta:
        self._sync_metadata()
        return self._elapsed

    @property
    def history(self) -> list[Response]:
        self._sync_metadata()
        return self._history

    @property
    def encoding(self) -> str | None:
        self._sync_metadata()
        return self._encoding

    @encoding.setter
    def encoding(self, value: str | None) -> None:
        self._sync_metadata()
        self._encoding = value

    @property
    def apparent_encoding(self) -> str:
        data = self.content
        try:
            data.decode("utf-8")
            return "utf-8"
        except UnicodeDecodeError:
            return "ISO-8859-1"

    @property
    def ok(self) -> bool:
        try:
            self.raise_for_status()
        except HTTPError:
            return False
        return True

    @property
    def is_redirect(self) -> bool:
        return "location" in self.headers and self.status_code in REDIRECT_STATI

    @property
    def is_permanent_redirect(self) -> bool:
        return "location" in self.headers and self.status_code in (301, 308)

    @property
    def next(self) -> PreparedRequest | None:
        if not self.is_redirect or self.request is None:
            return None
        from urllib.parse import urljoin

        loc = self.headers["location"]
        nxt = self.request.copy()
        nxt.url = urljoin(self.url, loc)
        return nxt

    @property
    def content(self) -> bytes:
        self._sync_metadata()
        if self._content_cache is not None:
            return self._content_cache
        if self._native is None:
            return b""
        self._content_cache = self._native.content()
        self._content_consumed = True
        return self._content_cache

    @property
    def text(self) -> str:
        self._sync_metadata()
        if self._content_cache is not None:
            enc = self._encoding or "utf-8"
            return self._content_cache.decode(enc, errors="replace")
        if self._native is None:
            return ""
        return self._native.text(self._encoding)

    def json(self, **kwargs: Any) -> Any:
        self._sync_metadata()
        if kwargs:
            try:
                return _stdlib_json.loads(self.text, **kwargs)
            except ValueError as e:
                raise JSONDecodeError(str(e), self.text, 0) from e
        if self._content_cache is not None:
            try:
                return _stdlib_json.loads(self._content_cache)
            except ValueError as e:
                raise JSONDecodeError(str(e), self.text, 0) from e
        if self._native is None:
            raise JSONDecodeError("Empty response", "", 0)
        return self._native.json()

    async def aread(self) -> bytes:
        """Asynchronously reads and caches the full response body."""
        if self._content_cache is not None:
            return self._content_cache
        if self._native is None:
            return b""
        data = await self._native.aread()
        self._sync_metadata()
        self._content_cache = data
        self._content_consumed = True
        return data

    async def atext(self) -> str:
        """Asynchronously reads and decodes the response text."""
        if self._content_cache is not None:
            enc = self._encoding or "utf-8"
            return self._content_cache.decode(enc, errors="replace")
        if self._native is None:
            return ""
        txt = await self._native.atext(self._encoding)
        self._sync_metadata()
        return txt

    async def ajson(self, **kwargs: Any) -> Any:
        """Asynchronously reads and parses the JSON response body."""
        if kwargs:
            txt = await self.atext()
            try:
                return _stdlib_json.loads(txt, **kwargs)
            except ValueError as e:
                raise JSONDecodeError(str(e), txt, 0) from e
        if self._native is None:
            raise JSONDecodeError("Empty response", "", 0)
        val = await self._native.ajson()
        self._sync_metadata()
        return val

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
                data = self.content
                yield from iter_slices(data, chunk_size)  # type: ignore[misc]
                return
            while True:
                chunk = self._native.next_chunk(size)
                if chunk is None:
                    self._content_consumed = True
                    break
                yield chunk

        if not decode_unicode:
            return _gen()

        enc = self._encoding or "utf-8"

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
            if delimiter:
                lines = chunk.split(delimiter)
            else:
                lines = chunk.splitlines()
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
        """Asynchronously streams response body chunks without blocking the event loop."""
        await self
        size = chunk_size if chunk_size and chunk_size > 0 else 8192
        enc = self._encoding or "utf-8"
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
        """Asynchronously streams response lines without blocking the event loop."""
        pending: Any = None
        async for chunk in self.aiter_content(
            chunk_size=chunk_size, decode_unicode=decode_unicode
        ):
            if pending is not None:
                chunk = pending + chunk
            if delimiter:
                lines = chunk.split(delimiter)
            else:
                lines = chunk.splitlines()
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
        http_error_msg = ""
        if 400 <= code < 500:
            http_error_msg = f"{code} Client Error: {self.reason} for url: {self.url}"
        elif 500 <= code < 600:
            http_error_msg = f"{code} Server Error: {self.reason} for url: {self.url}"

        if http_error_msg:
            raise HTTPError(http_error_msg, response=self)

    def close(self) -> None:
        if self._native is not None:
            self._native.close()
