from __future__ import annotations

from collections.abc import Iterator
from typing import Any
from urllib.parse import urlparse

from ._core import (
    AsyncSession,
    Session,
    merge_hooks,
    merge_setting,
    normalize_target_proxies as _normalize_target_proxies,
)
from .exceptions import TooManyRedirects
from .models import PreparedRequest, Response


async def _aenter_session(sess: Session) -> Session:
    return sess


async def _aexit_session(sess: Session) -> None:
    sess.close()


def _resolve_redirects(
    sess: Session,
    resp: Response,
    req: PreparedRequest,
    stream: bool = False,
    timeout: Any = None,
    verify: bool | str = True,
    cert: Any = None,
    proxies: dict[str, str] | None = None,
    yield_requests: bool = False,
) -> Iterator[Response | PreparedRequest]:
    hist: list[Response] = []
    current = resp
    while current.is_redirect:
        if len(hist) >= sess.max_redirects:
            raise TooManyRedirects(f"Exceeded {sess.max_redirects} redirects.", response=current)
        nxt = current.next
        if nxt is None or nxt.url is None:
            break
        cur_p, nxt_p = urlparse(current.url), urlparse(nxt.url)
        if (cur_p.scheme, cur_p.hostname, cur_p.port) != (nxt_p.scheme, nxt_p.hostname, nxt_p.port):
            nxt.headers.pop("Authorization", None)
            nxt.headers.pop("Cookie", None)
        if (current.status_code == 303 and nxt.method != "HEAD") or (
            current.status_code in (301, 302) and nxt.method == "POST"
        ):
            nxt.method = "GET"
            nxt.body = nxt._native_body_bytes = nxt._native_form_fields = nxt._native_stream_body = None
            nxt.headers.pop("Content-Length", None)
            nxt.headers.pop("Content-Type", None)
        nxt.headers.pop("Cookie", None)
        nxt.prepare_cookies(sess.cookies)
        hist.append(current)
        if yield_requests:
            yield nxt
        else:
            current = sess.send(
                nxt, stream=stream, timeout=timeout, verify=verify, cert=cert,
                proxies=proxies, allow_redirects=False, auto_async=False,
            )
            current._history_cache = list(hist)
            yield current


def session() -> Session:
    return Session()


__all__ = ("AsyncSession", "Session", "merge_hooks", "merge_setting", "session")
