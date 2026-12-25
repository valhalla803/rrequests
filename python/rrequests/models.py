from __future__ import annotations

import codecs
import io
import json as _stdlib_json
from collections.abc import AsyncIterator, Iterator
from typing import Any

from . import _core
from ._core import PreparedRequest, Request, Response
from .exceptions import JSONDecodeError
from .utils import iter_slices

REDIRECT_STATI = (301, 302, 303, 307, 308)


class _JsonDict(dict):  # type: ignore[type-arg]
    """dict subclass supporting attribute access (e.g. `obj.items[0].title`)."""

    def __getattribute__(self, name: str) -> Any:
        if not name.startswith("_") and dict.__contains__(self, name):
            return dict.__getitem__(self, name)
        return super().__getattribute__(name)

    def __getattr__(self, name: str) -> Any:
        raise AttributeError(f"JSON object has no key {name!r}")


def _wrap_json(value: Any) -> Any:
    if isinstance(value, dict):
        return _JsonDict({k: _wrap_json(v) for k, v in value.items()})
    if isinstance(value, list):
        return [_wrap_json(item) for item in value]
    return value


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
    def headers(self) -> Any:
        return self._response.headers

    def readable(self) -> bool:
        return not self.closed

    def _ensure_iter(self, chunk_size: int = 8192) -> Iterator[bytes]:
        if self._iter is None:
            self._iter = self._response.iter_content(chunk_size=chunk_size)
        return self._iter

    def read(self, size: int | None = -1) -> bytes:
        if self.closed or size == 0:
            return b""
        if size is None or size < 0:
            chunks = [bytes(self._buffer)] if self._buffer else []
            self._buffer.clear()
            if not self._eof:
                chunks.extend(self._ensure_iter())
                self._eof = True
            return b"".join(chunks)
        while len(self._buffer) < size and not self._eof:
            try:
                self._buffer.extend(next(self._ensure_iter(max(size, 8192))))
            except StopIteration:
                self._eof = True
                break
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


async def _await_response(resp: Response) -> Response:
    if resp._native is not None and not resp._resolved:
        await resp._native.resolve_async()
        resp._sync_session_cookies()
        resp._resolved = True
        hooks = resp._hooks
        if hooks:
            resp._hooks = None
            kw = resp._send_kwargs or {}
            for hook in hooks.get("response", []):
                owner = getattr(hook, "__self__", None)
                async_fn = getattr(owner, "handle_401_async", None)
                if async_fn is not None and getattr(hook, "__name__", "") == "handle_401":
                    res = await async_fn(resp, **kw)
                else:
                    res = hook(resp, **kw)
                    if hasattr(res, "__await__"):
                        res = await res
                if isinstance(res, Response) and res is not resp:
                    resp._adopt(res)
    return resp


async def _aexit_response(resp: Response) -> None:
    resp.close()


async def _aread_response(resp: Response) -> bytes:
    await resp
    if resp._native is None:
        return resp.content
    data = await resp._native.aread()
    resp._content_consumed = True
    return data


async def _atext_response(resp: Response) -> str:
    await resp
    if resp._native is None:
        return resp.text
    return await resp._native.atext(resp.encoding)


async def _ajson_response(resp: Response, **kwargs: Any) -> Any:
    await resp
    if kwargs:
        txt = await _atext_response(resp)
        try:
            return _stdlib_json.loads(txt, **kwargs)
        except ValueError as e:
            raise JSONDecodeError(str(e), txt, 0) from e
    if resp._native is None:
        return resp.json()
    return await resp._native.ajson()


def _iter_content(resp: Response, chunk_size: int | None = 1, decode_unicode: bool = False) -> Iterator[Any]:
    size = chunk_size if chunk_size and chunk_size > 0 else 8192

    def _gen() -> Iterator[bytes]:
        if resp._native is None or resp._native.is_buffered():
            yield from iter_slices(resp.content, chunk_size)  # type: ignore[misc]
            return
        while (chunk := resp._native.next_chunk(size)) is not None:
            yield chunk
        resp._content_consumed = True

    if not decode_unicode:
        return _gen()
    decoder = codecs.getincrementaldecoder(resp.encoding or "utf-8")(errors="replace")

    def _dec() -> Iterator[str]:
        for chunk in _gen():
            if piece := decoder.decode(chunk, final=False):
                yield piece
        if tail := decoder.decode(b"", final=True):
            yield tail

    return _dec()


def _iter_lines(
    resp: Response, chunk_size: int = 512, decode_unicode: bool = False, delimiter: bytes | str | None = None
) -> Iterator[Any]:
    pending: Any = None
    for chunk in resp.iter_content(chunk_size=chunk_size, decode_unicode=decode_unicode):
        if pending is not None:
            chunk = pending + chunk
        lines = chunk.split(delimiter) if delimiter else chunk.splitlines()
        pending = lines.pop() if (lines and lines[-1] and chunk and lines[-1][-1] == chunk[-1]) else None
        yield from lines
    if pending is not None:
        yield pending


async def _aiter_content(
    resp: Response, chunk_size: int | None = 8192, decode_unicode: bool = False
) -> AsyncIterator[Any]:
    await resp
    size = chunk_size if chunk_size and chunk_size > 0 else 8192
    decoder = codecs.getincrementaldecoder(resp.encoding or "utf-8")(errors="replace") if decode_unicode else None
    if resp._native is None or resp._native.is_buffered():
        for piece in iter_slices(await _aread_response(resp), chunk_size):
            if decoder is not None:
                if dec := decoder.decode(piece, final=False):  # type: ignore[arg-type]
                    yield dec
            else:
                yield piece
    else:
        while (chunk := await resp._native.anext_chunk(size)) is not None:
            if decoder is not None:
                if dec := decoder.decode(chunk, final=False):
                    yield dec
            else:
                yield chunk
        resp._content_consumed = True
    if decoder is not None and (tail := decoder.decode(b"", final=True)):
        yield tail


async def _aiter_lines(
    resp: Response, chunk_size: int = 8192, decode_unicode: bool = False, delimiter: bytes | str | None = None
) -> AsyncIterator[Any]:
    pending: Any = None
    async for chunk in _aiter_content(resp, chunk_size=chunk_size, decode_unicode=decode_unicode):
        if pending is not None:
            chunk = pending + chunk
        lines = chunk.split(delimiter) if delimiter else chunk.splitlines()
        pending = lines.pop() if (lines and lines[-1] and chunk and lines[-1][-1] == chunk[-1]) else None
        for line in lines:
            yield line
    if pending is not None:
        yield pending


__all__ = ("REDIRECT_STATI", "PreparedRequest", "RawStream", "Request", "Response")
