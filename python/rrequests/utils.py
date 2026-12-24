from __future__ import annotations

import netrc
import os
from collections.abc import Iterator, Mapping
from typing import Any
from urllib.parse import urlparse

from . import _core
from .__version__ import __version__
from .cookies import RequestsCookieJar, cookiejar_from_dict
from .exceptions import InvalidHeader
from .structures import CaseInsensitiveDict

NETRC_FILES = (".netrc", "_netrc")

# Native Rust implementations exported directly for drop-in compatibility.
unquote_header_value = _core.unquote_header_value
parse_list_header = _core.parse_list_header
parse_dict_header = _core.parse_dict_header
parse_header_links = _core.parse_header_links
requote_uri = _core.requote_uri
unquote_unreserved = _core.unquote_unreserved
get_auth_from_url = _core.get_auth_from_url
urldefragauth = _core.urldefragauth
is_ipv4_address = _core.is_ipv4_address
is_valid_cidr = _core.is_valid_cidr
address_in_network = _core.address_in_network
should_bypass_proxies = _core.should_bypass_proxies
select_proxy = _core.select_proxy


def default_user_agent(name: str = "rrequests") -> str:
    return f"{name}/{__version__}"


def default_headers() -> CaseInsensitiveDict:
    return CaseInsensitiveDict(
        {
            "User-Agent": default_user_agent(),
            "Accept-Encoding": "gzip, deflate, br",
            "Accept": "*/*",
            "Connection": "keep-alive",
        }
    )


def get_netrc_auth(
    url: str, raise_errors: bool = False
) -> tuple[str, str] | None:
    """Returns HTTP Basic auth credentials from ~/.netrc for the target host."""
    netrc_file = os.environ.get("NETRC")
    locations = (netrc_file,) if netrc_file else tuple(f"~/{f}" for f in NETRC_FILES)

    netrc_path: str | None = None
    for loc in locations:
        try:
            expanded = os.path.expanduser(loc)
        except KeyError:
            return None
        if os.path.exists(expanded):
            netrc_path = expanded
            break

    if netrc_path is None:
        return None

    host = urlparse(url).hostname
    if not host:
        return None

    try:
        authenticators = netrc.netrc(netrc_path).authenticators(host)
    except (netrc.NetrcParseError, OSError):
        if raise_errors:
            raise
        return None

    if authenticators is None:
        return None

    login_idx = 0 if authenticators[0] else 1
    username = authenticators[login_idx]
    password = authenticators[2]
    if username is None or password is None:
        return None
    return (username, password)


def dict_from_cookiejar(cj: Any) -> dict[str, str]:
    return {cookie.name: cookie.value for cookie in cj if cookie.value is not None}


def add_dict_to_cookiejar(
    cj: RequestsCookieJar, cookie_dict: Mapping[str, str]
) -> RequestsCookieJar:
    return cookiejar_from_dict(cookie_dict, cj)


def to_key_val_list(value: Any) -> list[tuple[Any, Any]] | None:
    if value is None:
        return None
    if isinstance(value, (str, bytes, bool, int)):
        raise ValueError("cannot encode objects that are not 2-tuples")
    if isinstance(value, Mapping):
        return list(value.items())
    return list(value)


def from_key_val_list(value: Any) -> dict[Any, Any] | None:
    if value is None:
        return None
    if isinstance(value, (str, bytes, bool, int)):
        raise ValueError("cannot encode objects that are not 2-tuples")
    return dict(value)


def get_encoding_from_headers(headers: Mapping[str, str]) -> str | None:
    content_type = None
    for k, v in headers.items():
        if k.lower() == "content-type":
            content_type = v
            break
    if not content_type:
        return None

    parts = content_type.split(";")
    mime_type = parts[0].strip().lower()
    for param in parts[1:]:
        if "=" in param:
            key, val = param.split("=", 1)
            if key.strip().lower() == "charset":
                return val.strip().strip("'\"")
    if mime_type.startswith("text/"):
        return "ISO-8859-1"
    if "application/json" in mime_type:
        return "utf-8"
    return None


def prepend_scheme_if_needed(url: str, new_scheme: str) -> str:
    parsed = urlparse(url)
    if not parsed.scheme:
        return f"{new_scheme}://{url.lstrip('/')}"
    return url


def guess_filename(obj: Any) -> str | None:
    name = getattr(obj, "name", None)
    if isinstance(name, str) and name and name[0] != "<" and name[-1] != ">":
        return os.path.basename(name)
    return None


def super_len(obj: Any) -> int:
    if hasattr(obj, "__len__"):
        return len(obj)
    if hasattr(obj, "len"):
        return int(obj.len)
    if hasattr(obj, "fileno"):
        try:
            return os.fstat(obj.fileno()).st_size
        except Exception:
            pass
    if hasattr(obj, "getvalue"):
        return len(obj.getvalue())
    return 0


def iter_slices(data: bytes | str, slice_length: int | None) -> Iterator[bytes | str]:
    if not slice_length or slice_length <= 0:
        if data:
            yield data
        return
    pos = 0
    total = len(data)
    while pos < total:
        yield data[pos : pos + slice_length]
        pos += slice_length


def check_header_validity(header: tuple[str, Any]) -> None:
    name, value = header
    if not isinstance(name, (str, bytes)):
        raise InvalidHeader(f"Header name must be str or bytes, not {type(name).__name__}")
    if isinstance(value, (str, bytes)):
        s_name = name.decode("latin-1") if isinstance(name, bytes) else name
        s_val = value.decode("latin-1") if isinstance(value, bytes) else value
        if "\r" in s_name or "\n" in s_name or "\r" in s_val or "\n" in s_val:
            raise InvalidHeader(f"Invalid header value {value!r} for {name!r}")
    else:
        raise InvalidHeader(
            f"Header value {value!r} must be str or bytes, not {type(value).__name__}"
        )


def get_environ_proxies(url: str, no_proxy: str | None = None) -> dict[str, str]:
    if should_bypass_proxies(url, no_proxy):
        return {}
    proxies: dict[str, str] = {}
    for scheme in ("http", "https", "all"):
        val = os.environ.get(f"{scheme}_proxy") or os.environ.get(
            f"{scheme.upper()}_PROXY"
        )
        if val:
            proxies[scheme] = val
    return proxies


def resolve_proxies(
    request_proxies: Mapping[str, str] | None,
    session_proxies: Mapping[str, str] | None,
    url: str,
    trust_env: bool = True,
) -> dict[str, str]:
    merged: dict[str, str] = {}
    if trust_env:
        merged.update(get_environ_proxies(url))
    if session_proxies:
        merged.update(session_proxies)
    if request_proxies:
        merged.update(request_proxies)
    if merged and should_bypass_proxies(url, merged.get("no_proxy")):
        return {}
    return {k: v for k, v in merged.items() if k.lower() != "no_proxy" and v}
