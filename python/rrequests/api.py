from __future__ import annotations

import os
from typing import Any

from .models import Response
from .sessions import (
    Session,
    _extract_basic_auth_pair,
    _get_shared_client,
    _has_proxy_env,
    _normalize_target_proxies,
    _split_timeout,
)
from .utils import default_headers, get_netrc_auth, resolve_proxies

_DEFAULT_HEADERS = default_headers()


def request(method: str, url: str, **kwargs: Any) -> Response:
    """Constructs and sends a Request directly through the pooled Rust HTTP engine."""
    auth = kwargs.get("auth")
    auth_pair = _extract_basic_auth_pair(auth)
    has_custom_auth = auth is not None and auth_pair is None

    if (
        kwargs.get("files") is None
        and kwargs.get("cookies") is None
        and kwargs.get("hooks") is None
        and not has_custom_auth
    ):
        import rrequests

        if auth_pair is None:
            auth_pair = get_netrc_auth(url)

        verify = kwargs.get("verify", True)
        if verify is True:
            env_ca = os.environ.get("REQUESTS_CA_BUNDLE") or os.environ.get("CURL_CA_BUNDLE")
            if env_ca:
                verify = env_ca

        proxies = kwargs.get("proxies")
        target_proxies: dict[str, str] | None = None
        if proxies or _has_proxy_env():
            target_proxies = _normalize_target_proxies(
                url, resolve_proxies(proxies, None, url, trust_env=True)
            )

        connect_timeout, read_timeout = _split_timeout(kwargs.get("timeout"))
        auto_async_arg = kwargs.get("auto_async")
        use_auto_async = (
            bool(rrequests.auto_async) if auto_async_arg is None else bool(auto_async_arg)
        )

        native = _get_shared_client().request_fast(
            method=method,
            url=url,
            session_headers=_DEFAULT_HEADERS,
            request_headers=kwargs.get("headers"),
            session_params=None,
            request_params=kwargs.get("params"),
            data=kwargs.get("data"),
            json_obj=kwargs.get("json"),
            multipart_fields=None,
            auth_pair=auth_pair,
            cookie_header=None,
            connect_timeout=connect_timeout,
            read_timeout=read_timeout,
            allow_redirects=kwargs.get("allow_redirects", True),
            max_redirects=30,
            stream=bool(kwargs.get("stream", False)),
            verify=verify,
            proxies=target_proxies,
            cert=kwargs.get("cert"),
            retry_policy=None,
            auto_async=use_auto_async,
        )
        resp = Response(native=native, fast_method=method.upper(), fast_url=url)
        if not use_auto_async:
            resp._resolved = True
        return resp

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
