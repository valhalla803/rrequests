from __future__ import annotations

from typing import Any

from ._core import (
    DownloadResult,
    Err,
    Ok,
    Response,
    api_download as download,
    api_get_many as get_many,
    api_request as request,
)

Result = Ok | Err


def get(url: str, params: Any = None, **kwargs: Any) -> Response:
    return request("get", url, params=params, **kwargs)


def options(url: str, **kwargs: Any) -> Response:
    return request("options", url, **kwargs)


def head(url: str, **kwargs: Any) -> Response:
    kwargs.setdefault("allow_redirects", False)
    return request("head", url, **kwargs)


def post(url: str, data: Any = None, json: Any = None, **kwargs: Any) -> Response:
    return request("post", url, data=data, json=json, **kwargs)


def put(url: str, data: Any = None, **kwargs: Any) -> Response:
    return request("put", url, data=data, **kwargs)


def patch(url: str, data: Any = None, **kwargs: Any) -> Response:
    return request("patch", url, data=data, **kwargs)


def delete(url: str, **kwargs: Any) -> Response:
    return request("delete", url, **kwargs)


def arequest(method: str, url: str, **kwargs: Any) -> Response:
    kwargs["auto_async"] = True
    return request(method, url, **kwargs)


def aget(url: str, params: Any = None, **kwargs: Any) -> Response:
    return arequest("get", url, params=params, **kwargs)


def aoptions(url: str, **kwargs: Any) -> Response:
    return arequest("options", url, **kwargs)


def ahead(url: str, **kwargs: Any) -> Response:
    kwargs.setdefault("allow_redirects", False)
    return arequest("head", url, **kwargs)


def apost(url: str, data: Any = None, json: Any = None, **kwargs: Any) -> Response:
    return arequest("post", url, data=data, json=json, **kwargs)


def aput(url: str, data: Any = None, **kwargs: Any) -> Response:
    return arequest("put", url, data=data, **kwargs)


def apatch(url: str, data: Any = None, **kwargs: Any) -> Response:
    return arequest("patch", url, data=data, **kwargs)


def adelete(url: str, **kwargs: Any) -> Response:
    return arequest("delete", url, **kwargs)


def try_request(
    method: str,
    url: str,
    *,
    raise_for_status: bool = False,
    **kwargs: Any,
) -> Ok | Err:
    """Rust-style request that never raises: returns `Ok(Response)` or `Err(RequestException)`."""
    try:
        resp = request(method, url, **kwargs)
    except Exception as exc:
        if getattr(exc, "method", None) is None:
            try:
                exc.method = method.upper()  # type: ignore[attr-defined]
            except Exception:
                pass
        if getattr(exc, "url", None) is None:
            try:
                exc.url = url  # type: ignore[attr-defined]
            except Exception:
                pass
        return Err(exc)
    if raise_for_status:
        return resp.error_for_status()
    return Ok(resp)


def try_get(url: str, params: Any = None, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    return try_request("get", url, params=params, raise_for_status=raise_for_status, **kwargs)


def try_post(
    url: str,
    data: Any = None,
    json: Any = None,
    *,
    raise_for_status: bool = False,
    **kwargs: Any,
) -> Ok | Err:
    return try_request("post", url, data=data, json=json, raise_for_status=raise_for_status, **kwargs)


def try_put(url: str, data: Any = None, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    return try_request("put", url, data=data, raise_for_status=raise_for_status, **kwargs)


def try_patch(url: str, data: Any = None, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    return try_request("patch", url, data=data, raise_for_status=raise_for_status, **kwargs)


def try_delete(url: str, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    return try_request("delete", url, raise_for_status=raise_for_status, **kwargs)


def try_head(url: str, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    kwargs.setdefault("allow_redirects", False)
    return try_request("head", url, raise_for_status=raise_for_status, **kwargs)


def try_options(url: str, *, raise_for_status: bool = False, **kwargs: Any) -> Ok | Err:
    return try_request("options", url, raise_for_status=raise_for_status, **kwargs)
