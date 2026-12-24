from __future__ import annotations

from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .models import PreparedRequest, Response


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
    """Compatibility adapter that configures pool and retry settings on rrequests sessions."""

    def __init__(
        self,
        pool_connections: int = 10,
        pool_maxsize: int = 64,
        max_retries: int | Any = 0,
        pool_block: bool = False,
    ) -> None:
        self.pool_connections = pool_connections
        self.pool_maxsize = pool_maxsize
        self.max_retries = max_retries
        self.pool_block = pool_block

    def close(self) -> None:
        return None
