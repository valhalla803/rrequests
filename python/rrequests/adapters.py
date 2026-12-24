from __future__ import annotations

from collections.abc import Iterable
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .models import PreparedRequest, Response

DEFAULT_ALLOWED_METHODS = frozenset(
    {"HEAD", "GET", "PUT", "DELETE", "OPTIONS", "TRACE"}
)


class Retry:
    """Retry configuration compatible with urllib3.util.retry.Retry."""

    def __init__(
        self,
        total: int | None = 10,
        connect: int | None = None,
        read: int | None = None,
        status: int | None = None,
        status_forcelist: Iterable[int] | None = None,
        allowed_methods: Iterable[str] | None = DEFAULT_ALLOWED_METHODS,
        backoff_factor: float = 0.0,
        backoff_max: float = 120.0,
        respect_retry_after_header: bool = True,
        raise_on_status: bool = True,
    ) -> None:
        self.total = total
        self.connect = connect
        self.read = read
        self.status = status
        self.status_forcelist = set(status_forcelist) if status_forcelist else set()
        self.allowed_methods = (
            frozenset(m.upper() for m in allowed_methods)
            if allowed_methods is not None
            else None
        )
        self.backoff_factor = float(backoff_factor)
        self.backoff_max = float(backoff_max)
        self.respect_retry_after_header = bool(respect_retry_after_header)
        self.raise_on_status = bool(raise_on_status)

    def to_dict(self) -> dict[str, Any]:
        return retry_to_dict(self) or {}


def retry_to_dict(max_retries: Any) -> dict[str, Any] | None:
    """Normalizes int, rrequests.Retry, or urllib3.util.retry.Retry to a Rust policy dict."""
    if not max_retries:
        return None
    if isinstance(max_retries, int):
        if max_retries <= 0:
            return None
        return {
            "total": max_retries,
            "connect": max_retries,
            "read": 0,
            "status": 0,
            "status_forcelist": [],
            "allowed_methods": None,
            "backoff_factor": 0.0,
            "backoff_max": 120.0,
            "respect_retry_after_header": True,
            "raise_on_status": True,
        }

    total = getattr(max_retries, "total", None)
    if total is False or total == 0:
        return None
    total_int = int(total) if isinstance(total, int) else 10

    def _opt_int(name: str) -> int | None:
        val = getattr(max_retries, name, None)
        if val is None or val is False:
            return None if val is None else 0
        return int(val)

    forcelist = getattr(max_retries, "status_forcelist", None) or ()
    allowed = getattr(max_retries, "allowed_methods", None)
    if allowed is None:
        allowed = getattr(max_retries, "method_whitelist", None)

    return {
        "total": total_int,
        "connect": _opt_int("connect"),
        "read": _opt_int("read"),
        "status": _opt_int("status"),
        "status_forcelist": [int(c) for c in forcelist],
        "allowed_methods": [str(m).upper() for m in allowed] if allowed is not None else None,
        "backoff_factor": float(getattr(max_retries, "backoff_factor", 0.0) or 0.0),
        "backoff_max": float(getattr(max_retries, "backoff_max", 120.0) or 120.0),
        "respect_retry_after_header": bool(
            getattr(max_retries, "respect_retry_after_header", True)
        ),
        "raise_on_status": bool(getattr(max_retries, "raise_on_status", True)),
    }


class BaseAdapter:
    """Base transport adapter interface compatible with requests.adapters.BaseAdapter."""

    def send(
        self,
        request: PreparedRequest,
        stream: bool = False,
        timeout: float | tuple[float | None, float | None] | None = None,
        verify: bool | str = True,
        cert: str | tuple[str, str] | None = None,
        proxies: dict[str, str] | None = None,
    ) -> Response:
        raise NotImplementedError

    def close(self) -> None:
        raise NotImplementedError


class HTTPAdapter(BaseAdapter):
    """HTTP adapter configuring connection pooling and Rust-side retries."""

    def __init__(
        self,
        pool_connections: int = 10,
        pool_maxsize: int = 64,
        max_retries: int | Retry | Any = 0,
        pool_block: bool = False,
    ) -> None:
        self.pool_connections = pool_connections
        self.pool_maxsize = pool_maxsize
        self.max_retries = max_retries
        self.pool_block = pool_block

    def to_retry_dict(self) -> dict[str, Any] | None:
        return retry_to_dict(self.max_retries)

    def close(self) -> None:
        return None
