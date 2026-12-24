from __future__ import annotations

from typing import Any

from .models import Response
from .sessions import Session, _get_shared_client


def request(method: str, url: str, **kwargs: Any) -> Response:
    """Constructs and sends a Request using the pooled Rust HTTP engine."""
    with Session(_client=_get_shared_client()) as s:
        return s.request(method=method, url=url, **kwargs)


def get(url: str, params: Any = None, **kwargs: Any) -> Response:
    """Sends a GET request."""
    return request("get", url, params=params, **kwargs)


def options(url: str, **kwargs: Any) -> Response:
    """Sends an OPTIONS request."""
    return request("options", url, **kwargs)


def head(url: str, **kwargs: Any) -> Response:
    """Sends a HEAD request."""
    kwargs.setdefault("allow_redirects", False)
    return request("head", url, **kwargs)


def post(
    url: str, data: Any = None, json: Any = None, **kwargs: Any
) -> Response:
    """Sends a POST request."""
    return request("post", url, data=data, json=json, **kwargs)


def put(url: str, data: Any = None, **kwargs: Any) -> Response:
    """Sends a PUT request."""
    return request("put", url, data=data, **kwargs)


def patch(url: str, data: Any = None, **kwargs: Any) -> Response:
    """Sends a PATCH request."""
    return request("patch", url, data=data, **kwargs)


def delete(url: str, **kwargs: Any) -> Response:
    """Sends a DELETE request."""
    return request("delete", url, **kwargs)


# Explicit non-blocking async helpers (always awaitable without toggling global auto_async).


def arequest(method: str, url: str, **kwargs: Any) -> Response:
    """Sends an async HTTP request that can be awaited directly without blocking."""
    kwargs["auto_async"] = True
    return request(method, url, **kwargs)


def aget(url: str, params: Any = None, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable GET request."""
    return arequest("get", url, params=params, **kwargs)


def aoptions(url: str, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable OPTIONS request."""
    return arequest("options", url, **kwargs)


def ahead(url: str, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable HEAD request."""
    kwargs.setdefault("allow_redirects", False)
    return arequest("head", url, **kwargs)


def apost(
    url: str, data: Any = None, json: Any = None, **kwargs: Any
) -> Response:
    """Sends a non-blocking awaitable POST request."""
    return arequest("post", url, data=data, json=json, **kwargs)


def aput(url: str, data: Any = None, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable PUT request."""
    return arequest("put", url, data=data, **kwargs)


def apatch(url: str, data: Any = None, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable PATCH request."""
    return arequest("patch", url, data=data, **kwargs)


def adelete(url: str, **kwargs: Any) -> Response:
    """Sends a non-blocking awaitable DELETE request."""
    return arequest("delete", url, **kwargs)
