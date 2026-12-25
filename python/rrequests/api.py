from __future__ import annotations

from typing import Any

from ._core import (
    DownloadResult,
    Response,
    api_download as download,
    api_get_many as get_many,
    api_request as request,
)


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
