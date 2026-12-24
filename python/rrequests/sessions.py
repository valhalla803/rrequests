from __future__ import annotations

import os
from collections import OrderedDict
from collections.abc import Iterator, Mapping
from typing import Any
from urllib.parse import urlparse

from . import _core
from .adapters import BaseAdapter, HTTPAdapter
from .auth import HTTPBasicAuth
from .cookies import (
    RequestsCookieJar,
    build_cookie_header,
    cookiejar_from_dict,
    merge_cookies,
)
from .exceptions import InvalidSchema, TooManyRedirects
from .hooks import default_hooks, dispatch_hook
from .models import PreparedRequest, Request, Response
from .structures import CaseInsensitiveDict
from .utils import (
    default_headers,
    get_netrc_auth,
    resolve_proxies,
    select_proxy,
    to_key_val_list,
)

_PROXY_ENV_KEYS = ("http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY")


def _has_proxy_env() -> bool:
    env = os.environ
    return any(k in env for k in _PROXY_ENV_KEYS)


def merge_setting(
    request_setting: Any,
    session_setting: Any,
    dict_class: type[Any] = OrderedDict,
) -> Any:
    if session_setting is None:
        return request_setting
    if request_setting is None:
        return session_setting
    if not (isinstance(session_setting, Mapping) and isinstance(request_setting, Mapping)):
        return request_setting

    merged = dict_class(to_key_val_list(session_setting))
    merged.update(to_key_val_list(request_setting))
    for k in [k for k, v in merged.items() if v is None]:
        del merged[k]
    return merged


def merge_hooks(
    request_hooks: dict[str, Any] | None,
    session_hooks: dict[str, Any] | None,
    dict_class: type[Any] = OrderedDict,
) -> dict[str, Any]:
    if session_hooks is None or not any(session_hooks.values()):
        return request_hooks or {}
    if request_hooks is None or not any(request_hooks.values()):
        return session_hooks

    merged: dict[str, list[Any]] = dict_class()
    for key in set(session_hooks) | set(request_hooks):
        s_val = session_hooks.get(key) or []
        r_val = request_hooks.get(key) or []
        s_list = [s_val] if callable(s_val) else list(s_val)
        r_list = [r_val] if callable(r_val) else list(r_val)
        merged[key] = s_list + r_list
    return merged


def _split_timeout(
    timeout: float | int | tuple[float | None, float | None] | None,
) -> tuple[float | None, float | None]:
    if timeout is None:
        return None, None
    if isinstance(timeout, tuple):
        if len(timeout) != 2:
            raise ValueError("timeout tuple must be (connect_timeout, read_timeout)")
        c, r = timeout
        return (
            float(c) if c is not None else None,
            float(r) if r is not None else None,
        )
    val = float(timeout)
    return val, val


def _normalize_target_proxies(
    url: str, proxies: Mapping[str, str] | None
) -> dict[str, str] | None:
    if not proxies:
        return None
    selected = select_proxy(url, dict(proxies) if not isinstance(proxies, dict) else proxies)
    scheme = urlparse(url).scheme.lower()
    out: dict[str, str] = {}
    for k, v in proxies.items():
        lk = k.lower()
        if lk in ("http", "https", "all", "http://", "https://", "all://"):
            out[lk.rstrip(":/")] = v
    if selected and scheme in ("http", "https"):
        out[scheme] = selected
    return out or None


def _extract_basic_auth_pair(auth: Any) -> tuple[str, str] | None:
    if auth is None:
        return None
    if isinstance(auth, tuple) and len(auth) == 2:
        u, p = auth
        return (
            u.decode("latin-1") if isinstance(u, bytes) else str(u),
            p.decode("latin-1") if isinstance(p, bytes) else str(p),
        )
    if type(auth) is HTTPBasicAuth:
        u, p = auth.username, auth.password
        return (
            u.decode("latin-1") if isinstance(u, bytes) else str(u),
            p.decode("latin-1") if isinstance(p, bytes) else str(p),
        )
    return None


_shared_native_client: _core.NativeClient | None = None


def _get_shared_client() -> _core.NativeClient:
    global _shared_native_client
    if _shared_native_client is None:
        _shared_native_client = _core.NativeClient()
    return _shared_native_client


class Session:
    """Persistent HTTP session backed by a pooled Rust HTTP/2 client.

    Dispatches standard requests directly through Rust's single-call fast path
    without allocating intermediate Python Request/PreparedRequest objects.
    """

    __attrs__ = [
        "headers",
        "cookies",
        "auth",
        "proxies",
        "hooks",
        "params",
        "verify",
        "cert",
        "adapters",
        "stream",
        "trust_env",
        "max_redirects",
    ]

    def __init__(
        self,
        *,
        auto_async: bool | None = None,
        _client: _core.NativeClient | None = None,
    ) -> None:
        self.headers: CaseInsensitiveDict = default_headers()
        self.auth: Any = None
        self.proxies: dict[str, str] = {}
        self.hooks: dict[str, Any] = default_hooks()
        self.params: dict[str, Any] = {}
        self.stream: bool = False
        self.verify: bool | str = True
        self.cert: str | tuple[str, str] | None = None
        self.max_redirects: int = 30
        self.trust_env: bool = True
        self.cookies: RequestsCookieJar = cookiejar_from_dict({})
        self.adapters: OrderedDict[str, BaseAdapter] = OrderedDict()
        self.mount("https://", HTTPAdapter())
        self.mount("http://", HTTPAdapter())

        self._auto_async_override: bool | None = auto_async
        self._owns_client: bool = _client is None
        self._client: _core.NativeClient = _client if _client is not None else _core.NativeClient()

    def __getstate__(self) -> dict[str, Any]:
        state = {attr: getattr(self, attr, None) for attr in self.__attrs__}
        state["_auto_async_override"] = self._auto_async_override
        return state

    def __setstate__(self, state: dict[str, Any]) -> None:
        for attr, value in state.items():
            setattr(self, attr, value)
        self._owns_client = True
        self._client = _core.NativeClient()

    def _effective_auto_async(self, request_override: bool | None = None) -> bool:
        if request_override is not None:
            return request_override
        if self._auto_async_override is not None:
            return self._auto_async_override
        import rrequests

        return bool(rrequests.auto_async)

    def __enter__(self) -> Session:
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()

    async def __aenter__(self) -> Session:
        return self

    async def __aexit__(self, *args: Any) -> None:
        self.close()

    def mount(self, prefix: str, adapter: BaseAdapter) -> None:
        self.adapters[prefix] = adapter
        keys_to_move = [k for k in self.adapters if len(k) < len(prefix)]
        for key in keys_to_move:
            self.adapters[key] = self.adapters.pop(key)

    def get_adapter(self, url: str) -> BaseAdapter:
        for prefix, adapter in self.adapters.items():
            if url.lower().startswith(prefix.lower()):
                return adapter
        raise InvalidSchema(f"No connection adapters were found for {url!r}")

    def prepare_request(self, request: Request) -> PreparedRequest:
        cookies = request.cookies or {}
        if not isinstance(cookies, RequestsCookieJar):
            cookies = cookiejar_from_dict(cookies)

        merged_cookies = merge_cookies(
            merge_cookies(RequestsCookieJar(), self.cookies), cookies
        )

        auth = request.auth
        if self.trust_env and not auth and not self.auth and request.url:
            auth = get_netrc_auth(request.url)

        p = PreparedRequest()
        p.prepare(
            method=(request.method or "GET").upper(),
            url=request.url,
            files=request.files,
            data=request.data,
            json=request.json,
            headers=merge_setting(
                request.headers, self.headers, dict_class=CaseInsensitiveDict
            ),
            params=merge_setting(request.params, self.params),
            auth=merge_setting(auth, self.auth),
            cookies=merged_cookies,
            hooks=merge_hooks(request.hooks, self.hooks),
        )
        return p

    def merge_environment_settings(
        self,
        url: str,
        proxies: Mapping[str, str] | None,
        stream: bool | None,
        verify: bool | str | None,
        cert: str | tuple[str, str] | None,
    ) -> dict[str, Any]:
        merged_proxies = resolve_proxies(
            proxies, self.proxies, url, trust_env=self.trust_env
        )
        merged_verify = merge_setting(verify, self.verify)
        if self.trust_env and merged_verify is True:
            env_ca = os.environ.get("REQUESTS_CA_BUNDLE") or os.environ.get(
                "CURL_CA_BUNDLE"
            )
            if env_ca:
                merged_verify = env_ca

        return {
            "proxies": merged_proxies,
            "stream": merge_setting(stream, self.stream),
            "verify": merged_verify,
            "cert": merge_setting(cert, self.cert),
        }

    def resolve_redirects(
        self,
        resp: Response,
        req: PreparedRequest,
        stream: bool = False,
        timeout: float | int | tuple[float | None, float | None] | None = None,
        verify: bool | str = True,
        cert: str | tuple[str, str] | None = None,
        proxies: dict[str, str] | None = None,
        yield_requests: bool = False,
        **adapter_kwargs: Any,
    ) -> Iterator[Response | PreparedRequest]:
        """Manually resolves redirect responses step-by-step like requests.Session."""
        hist: list[Response] = []
        current = resp
        while current.is_redirect:
            if len(hist) >= self.max_redirects:
                raise TooManyRedirects(
                    f"Exceeded {self.max_redirects} redirects.", response=current
                )
            nxt = current.next
            if nxt is None or nxt.url is None:
                break

            cur_parts = urlparse(current.url)
            nxt_parts = urlparse(nxt.url)
            same_origin = (
                cur_parts.scheme == nxt_parts.scheme
                and cur_parts.hostname == nxt_parts.hostname
                and cur_parts.port == nxt_parts.port
            )
            if not same_origin:
                nxt.headers.pop("Authorization", None)
                nxt.headers.pop("Cookie", None)

            if (current.status_code == 303 and nxt.method != "HEAD") or (
                current.status_code in (301, 302) and nxt.method == "POST"
            ):
                nxt.method = "GET"
                nxt.body = None
                nxt._native_body_bytes = None
                nxt._native_form_fields = None
                nxt._native_stream_body = None
                nxt.headers.pop("Content-Length", None)
                nxt.headers.pop("Content-Type", None)

            nxt.headers.pop("Cookie", None)
            nxt.prepare_cookies(self.cookies)

            hist.append(current)
            if yield_requests:
                yield nxt
            else:
                current = self.send(
                    nxt,
                    stream=stream,
                    timeout=timeout,
                    verify=verify,
                    cert=cert,
                    proxies=proxies,
                    allow_redirects=False,
                    auto_async=False,
                )
                current._history_cache = list(hist)
                yield current

    def request(
        self,
        method: str,
        url: str,
        params: Any = None,
        data: Any = None,
        headers: Mapping[str, str] | None = None,
        cookies: Any = None,
        files: Any = None,
        auth: Any = None,
        timeout: float | int | tuple[float | None, float | None] | None = None,
        allow_redirects: bool = True,
        proxies: Mapping[str, str] | None = None,
        hooks: dict[str, Any] | None = None,
        stream: bool | None = None,
        verify: bool | str | None = None,
        cert: str | tuple[str, str] | None = None,
        json: Any = None,
        *,
        auto_async: bool | None = None,
    ) -> Response:
        # Fast path: bypass Python Request/PreparedRequest allocation and build in Rust.
        effective_auth = auth if auth is not None else self.auth
        auth_pair = _extract_basic_auth_pair(effective_auth)
        has_custom_auth = effective_auth is not None and auth_pair is None
        has_hooks = bool(hooks) or bool(self.hooks.get("response"))

        if files is None and not has_custom_auth and not has_hooks:
            adapter = self.get_adapter(url) if "://" in url else None
            if adapter is None or type(adapter) is HTTPAdapter:
                if self.trust_env and auth_pair is None:
                    netrc_creds = get_netrc_auth(url)
                    if netrc_creds is not None:
                        auth_pair = netrc_creds

                eff_verify = self.verify if verify is None else verify
                if self.trust_env and eff_verify is True:
                    env_ca = os.environ.get("REQUESTS_CA_BUNDLE") or os.environ.get(
                        "CURL_CA_BUNDLE"
                    )
                    if env_ca:
                        eff_verify = env_ca

                target_proxies: dict[str, str] | None = None
                if proxies or self.proxies or (self.trust_env and _has_proxy_env()):
                    merged_p = resolve_proxies(
                        proxies, self.proxies, url, trust_env=self.trust_env
                    )
                    target_proxies = _normalize_target_proxies(url, merged_p)

                cookie_hdr: str | None = None
                if cookies or len(self.cookies) > 0:
                    jar = (
                        merge_cookies(merge_cookies(RequestsCookieJar(), self.cookies), cookies)
                        if cookies
                        else self.cookies
                    )
                    cookie_hdr = build_cookie_header(jar, url)

                connect_timeout, read_timeout = _split_timeout(timeout)
                use_auto_async = self._effective_auto_async(auto_async)
                retry_policy = adapter.to_retry_dict() if isinstance(adapter, HTTPAdapter) else None

                session_hdrs = (
                    self.headers
                    if isinstance(self.headers, CaseInsensitiveDict)
                    else CaseInsensitiveDict(self.headers)
                )

                native = self._client.request_fast(
                    method=method,
                    url=url,
                    session_headers=session_hdrs,
                    request_headers=headers,
                    session_params=self.params or None,
                    request_params=params,
                    data=data,
                    json_obj=json,
                    multipart_fields=None,
                    auth_pair=auth_pair,
                    cookie_header=cookie_hdr,
                    connect_timeout=connect_timeout,
                    read_timeout=read_timeout,
                    allow_redirects=allow_redirects,
                    max_redirects=self.max_redirects,
                    stream=bool(self.stream if stream is None else stream),
                    verify=eff_verify,
                    proxies=target_proxies,
                    cert=self.cert if cert is None else cert,
                    retry_policy=retry_policy,
                    auto_async=use_auto_async,
                )

                resp = Response(
                    native=native,
                    session=self,
                    fast_method=method.upper(),
                    fast_url=url,
                )
                if not use_auto_async:
                    resp._resolved = True
                    if native.has_set_cookies():
                        resp._sync_session_cookies()
                return resp

        req = Request(
            method=method.upper(),
            url=url,
            headers=headers,
            files=files,
            data=data if data is not None else {},
            json=json,
            params=params or {},
            auth=auth,
            cookies=cookies,
            hooks=hooks,
        )
        prep = self.prepare_request(req)
        settings = self.merge_environment_settings(
            prep.url or url, proxies, stream, verify, cert
        )
        return self.send(
            prep,
            timeout=timeout,
            allow_redirects=allow_redirects,
            auto_async=auto_async,
            **settings,
        )

    def send(
        self,
        request: PreparedRequest,
        *,
        stream: bool = False,
        timeout: float | int | tuple[float | None, float | None] | None = None,
        verify: bool | str = True,
        cert: str | tuple[str, str] | None = None,
        proxies: dict[str, str] | None = None,
        allow_redirects: bool = True,
        auto_async: bool | None = None,
    ) -> Response:
        if request.url is None or request.method is None:
            raise ValueError("PreparedRequest must have both method and url")

        adapter = self.get_adapter(request.url)
        if type(adapter) is not HTTPAdapter:
            resp = adapter.send(
                request,
                stream=stream,
                timeout=timeout,
                verify=verify,
                cert=cert,
                proxies=proxies,
            )
            return dispatch_hook("response", request.hooks, resp)

        connect_timeout, read_timeout = _split_timeout(timeout)
        use_auto_async = self._effective_auto_async(auto_async)
        target_proxies = _normalize_target_proxies(request.url, proxies)
        retry_policy = adapter.to_retry_dict()

        headers_list = [(k, v) for k, v in request.headers.items()]
        stream_body = request._native_stream_body

        body_bytes = request._native_body_bytes
        if (
            body_bytes is None
            and stream_body is None
            and request._native_form_fields is None
            and request._native_multipart is None
            and request.body is not None
        ):
            body_bytes = (
                request.body.encode("utf-8")
                if isinstance(request.body, str)
                else bytes(request.body)
            )

        native = self._client.send(
            method=request.method,
            url=request.url,
            headers=headers_list,
            body_bytes=body_bytes,
            form_fields=request._native_form_fields,
            json_obj=None,
            multipart_fields=request._native_multipart,
            stream_body=stream_body,
            connect_timeout=connect_timeout,
            read_timeout=read_timeout,
            allow_redirects=allow_redirects,
            max_redirects=self.max_redirects,
            stream=bool(stream),
            verify=verify,
            proxies=target_proxies,
            cert=cert,
            retry_policy=retry_policy,
            auto_async=use_auto_async,
        )

        send_kwargs: dict[str, Any] = {
            "stream": stream,
            "timeout": timeout,
            "verify": verify,
            "cert": cert,
            "proxies": proxies,
            "allow_redirects": allow_redirects,
        }

        if use_auto_async:
            return Response(
                native=native,
                request=request,
                session=self,
                hooks=request.hooks,
                send_kwargs=send_kwargs,
            )

        response = Response(
            native=native,
            request=request,
            session=self,
            send_kwargs=send_kwargs,
        )
        response._sync_metadata(run_hooks=False)
        response = dispatch_hook("response", request.hooks, response, **send_kwargs)
        return response

    def get(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", True)
        return self.request("GET", url, **kwargs)

    def options(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", True)
        return self.request("OPTIONS", url, **kwargs)

    def head(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", False)
        return self.request("HEAD", url, **kwargs)

    def post(
        self, url: str, data: Any = None, json: Any = None, **kwargs: Any
    ) -> Response:
        return self.request("POST", url, data=data, json=json, **kwargs)

    def put(self, url: str, data: Any = None, **kwargs: Any) -> Response:
        return self.request("PUT", url, data=data, **kwargs)

    def patch(self, url: str, data: Any = None, **kwargs: Any) -> Response:
        return self.request("PATCH", url, data=data, **kwargs)

    def delete(self, url: str, **kwargs: Any) -> Response:
        return self.request("DELETE", url, **kwargs)

    def arequest(self, method: str, url: str, **kwargs: Any) -> Response:
        kwargs["auto_async"] = True
        return self.request(method, url, **kwargs)

    def aget(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", True)
        return self.arequest("GET", url, **kwargs)

    def aoptions(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", True)
        return self.arequest("OPTIONS", url, **kwargs)

    def ahead(self, url: str, **kwargs: Any) -> Response:
        kwargs.setdefault("allow_redirects", False)
        return self.arequest("HEAD", url, **kwargs)

    def apost(
        self, url: str, data: Any = None, json: Any = None, **kwargs: Any
    ) -> Response:
        return self.arequest("POST", url, data=data, json=json, **kwargs)

    def aput(self, url: str, data: Any = None, **kwargs: Any) -> Response:
        return self.arequest("PUT", url, data=data, **kwargs)

    def apatch(self, url: str, data: Any = None, **kwargs: Any) -> Response:
        return self.arequest("PATCH", url, data=data, **kwargs)

    def adelete(self, url: str, **kwargs: Any) -> Response:
        return self.arequest("DELETE", url, **kwargs)

    def close(self) -> None:
        for adapter in self.adapters.values():
            adapter.close()
        if self._owns_client:
            self._client.close()


class AsyncSession(Session):
    """Session whose requests are always non-blocking and directly awaitable."""

    def __init__(self, *, _client: _core.NativeClient | None = None) -> None:
        super().__init__(auto_async=True, _client=_client)


def session() -> Session:
    return Session()
