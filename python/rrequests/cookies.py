from __future__ import annotations

import copy
import http.cookiejar as cookielib
import time
from collections.abc import Iterator, Mapping, MutableMapping
from http.cookies import SimpleCookie
from typing import Any
from urllib.parse import urlparse


class CookieConflictError(RuntimeError):
    """Multiple cookies match the requested name across different domains or paths."""


class RequestsCookieJar(cookielib.CookieJar, MutableMapping[str, str]):
    """Drop-in replacement for requests.cookies.RequestsCookieJar."""

    def get(
        self,
        name: str,
        default: str | None = None,
        domain: str | None = None,
        path: str | None = None,
    ) -> str | None:
        try:
            return self._find_no_duplicates(name, domain, path)
        except KeyError:
            return default

    def set(self, name: str, value: str | None, **kwargs: Any) -> cookielib.Cookie | None:
        if value is None:
            remove_cookie_by_name(
                self, name, domain=kwargs.get("domain"), path=kwargs.get("path")
            )
            return None
        cookie = create_cookie(name, value, **kwargs)
        self.set_cookie(cookie)
        return cookie

    def iterkeys(self) -> Iterator[str]:
        for cookie in iter(self):
            yield cookie.name

    def keys(self) -> list[str]:  # type: ignore[override]
        return list(self.iterkeys())

    def itervalues(self) -> Iterator[str | None]:
        for cookie in iter(self):
            yield cookie.value

    def values(self) -> list[str | None]:  # type: ignore[override]
        return list(self.itervalues())

    def iteritems(self) -> Iterator[tuple[str, str | None]]:
        for cookie in iter(self):
            yield cookie.name, cookie.value

    def items(self) -> list[tuple[str, str | None]]:  # type: ignore[override]
        return list(self.iteritems())

    def list_domains(self) -> list[str]:
        domains: list[str] = []
        for cookie in iter(self):
            if cookie.domain not in domains:
                domains.append(cookie.domain)
        return domains

    def list_paths(self) -> list[str]:
        paths: list[str] = []
        for cookie in iter(self):
            if cookie.path not in paths:
                paths.append(cookie.path)
        return paths

    def multiple_domains(self) -> bool:
        seen: set[str] = set()
        for cookie in iter(self):
            if cookie.domain in seen:
                continue
            seen.add(cookie.domain)
            if len(seen) > 1:
                return True
        return False

    def get_dict(
        self, domain: str | None = None, path: str | None = None
    ) -> dict[str, str]:
        result: dict[str, str] = {}
        for cookie in iter(self):
            if domain is not None and cookie.domain != domain:
                continue
            if path is not None and cookie.path != path:
                continue
            if cookie.value is not None:
                result[cookie.name] = cookie.value
        return result

    def __contains__(self, name: object) -> bool:
        if not isinstance(name, str):
            return False
        try:
            return self._find_no_duplicates(name) is not None
        except CookieConflictError:
            return True
        except KeyError:
            return False

    def __getitem__(self, name: str) -> str:
        val = self._find_no_duplicates(name)
        if val is None:
            raise KeyError(name)
        return val

    def __setitem__(self, name: str, value: str | None) -> None:
        self.set(name, value)

    def __delitem__(self, name: str) -> None:
        remove_cookie_by_name(self, name)

    def update(self, other: Any = (), **kwargs: Any) -> None:  # type: ignore[override]
        if isinstance(other, cookielib.CookieJar):
            for cookie in other:
                self.set_cookie(copy.copy(cookie))
        elif isinstance(other, Mapping):
            for k, v in other.items():
                self.set(k, v)
        else:
            for k, v in other:
                self.set(k, v)
        for k, v in kwargs.items():
            self.set(k, v)

    def _find_no_duplicates(
        self, name: str, domain: str | None = None, path: str | None = None
    ) -> str | None:
        found: str | None = None
        matched = False
        for cookie in iter(self):
            if cookie.name != name:
                continue
            if domain is not None and cookie.domain != domain:
                continue
            if path is not None and cookie.path != path:
                continue
            if matched:
                raise CookieConflictError(
                    f"There are multiple cookies with name, {name!r}"
                )
            found = cookie.value
            matched = True
        if not matched:
            raise KeyError(f"name={name!r}, domain={domain!r}, path={path!r}")
        return found

    def __getstate__(self) -> dict[str, Any]:
        state = self.__dict__.copy()
        state.pop("_cookies_lock", None)
        return state

    def __setstate__(self, state: dict[str, Any]) -> None:
        import threading

        self.__dict__.update(state)
        if "_cookies_lock" not in self.__dict__:
            self._cookies_lock = threading.RLock()  # type: ignore[attr-defined]

    def copy(self) -> RequestsCookieJar:
        clone = RequestsCookieJar()
        clone.set_policy(self.get_policy())
        clone.update(self)
        return clone

    def get_policy(self) -> cookielib.CookiePolicy:
        return self._policy  # type: ignore[attr-defined]


def create_cookie(name: str, value: str | None, **kwargs: Any) -> cookielib.Cookie:
    defaults: dict[str, Any] = {
        "version": 0,
        "name": name,
        "value": value,
        "port": None,
        "domain": "",
        "path": "/",
        "secure": False,
        "expires": None,
        "discard": True,
        "comment": None,
        "comment_url": None,
        "rest": {"HttpOnly": None},
        "rfc2109": False,
    }
    defaults.update(kwargs)
    defaults["port_specified"] = bool(defaults["port"])
    defaults["domain_specified"] = bool(defaults["domain"])
    defaults["domain_initial_dot"] = defaults["domain"].startswith(".")
    defaults["path_specified"] = bool(defaults["path"])
    return cookielib.Cookie(**defaults)


def remove_cookie_by_name(
    cookiejar: cookielib.CookieJar,
    name: str,
    domain: str | None = None,
    path: str | None = None,
) -> None:
    to_remove: list[tuple[str, str, str]] = []
    for cookie in cookiejar:
        if cookie.name != name:
            continue
        if domain is not None and cookie.domain != domain:
            continue
        if path is not None and cookie.path != path:
            continue
        to_remove.append((cookie.domain, cookie.path, cookie.name))
    for d, p, n in to_remove:
        cookiejar.clear(d, p, n)


def cookiejar_from_dict(
    cookie_dict: Mapping[str, str] | None,
    cookiejar: RequestsCookieJar | None = None,
    overwrite: bool = True,
) -> RequestsCookieJar:
    jar = RequestsCookieJar() if cookiejar is None else cookiejar
    if cookie_dict is not None:
        existing = {c.name for c in jar}
        for name, value in cookie_dict.items():
            if overwrite or name not in existing:
                jar.set_cookie(create_cookie(name, value))
    return jar


def merge_cookies(
    cookiejar: RequestsCookieJar,
    cookies: Mapping[str, str] | cookielib.CookieJar | None,
) -> RequestsCookieJar:
    if cookies is None:
        return cookiejar
    if isinstance(cookies, cookielib.CookieJar):
        for cookie in cookies:
            cookiejar.set_cookie(copy.copy(cookie))
    elif isinstance(cookies, Mapping):
        cookiejar_from_dict(cookies, cookiejar=cookiejar, overwrite=True)
    return cookiejar


def apply_set_cookie_headers(
    jar: RequestsCookieJar, set_cookie_headers: list[str], request_url: str
) -> None:
    """Parses Set-Cookie response headers in Rust into a RequestsCookieJar."""
    from . import _core

    for (
        name,
        value,
        domain,
        path,
        secure,
        http_only,
        expires,
        deleted,
    ) in _core.parse_set_cookies(set_cookie_headers, request_url):
        if deleted:
            remove_cookie_by_name(jar, name, domain=domain, path=path)
            continue
        jar.set_cookie(
            create_cookie(
                name=name,
                value=value,
                domain=domain,
                path=path,
                secure=secure,
                expires=expires,
                discard=expires is None,
                rest={"HttpOnly": True} if http_only else {},
            )
        )


def build_cookie_header(jar: cookielib.CookieJar, request_url: str) -> str | None:
    """Builds the Cookie HTTP header for cookies matching the target URL in Rust."""
    if not jar:
        return None
    from . import _core

    items = [
        (
            c.name,
            c.value,
            c.domain or "",
            c.path or "/",
            bool(c.secure),
            int(c.expires) if c.expires is not None else None,
        )
        for c in jar
        if c.value is not None
    ]
    if not items:
        return None
    return _core.build_cookie_header_native(items, request_url)
