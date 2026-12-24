from __future__ import annotations

import netrc
import os
from collections.abc import Iterator, Mapping
from typing import Any
from urllib.parse import urlparse

from ._core import (
    address_in_network,
    check_header_validity,
    default_headers,
    default_user_agent,
    from_key_val_list,
    get_auth_from_url,
    get_encoding_from_headers,
    get_environ_proxies,
    guess_filename,
    is_ipv4_address,
    is_valid_cidr,
    parse_dict_header,
    parse_header_links,
    parse_list_header,
    prepend_scheme_if_needed,
    requote_uri,
    resolve_proxies,
    select_proxy,
    should_bypass_proxies,
    to_key_val_list,
    unquote_header_value,
    unquote_unreserved,
    urldefragauth,
)
from .cookies import RequestsCookieJar, cookiejar_from_dict

NETRC_FILES = (".netrc", "_netrc")


def get_netrc_auth(url: str, raise_errors: bool = False) -> tuple[str, str] | None:
    netrc_file = os.environ.get("NETRC")
    locations = (netrc_file,) if netrc_file else tuple(f"~/{f}" for f in NETRC_FILES)
    netrc_path = next((p for loc in locations if os.path.exists(p := os.path.expanduser(loc))), None)
    host = urlparse(url).hostname if netrc_path else None
    if not netrc_path or not host:
        return None
    try:
        auth = netrc.netrc(netrc_path).authenticators(host)
    except (netrc.NetrcParseError, OSError):
        if raise_errors:
            raise
        return None
    if auth is None:
        return None
    user, password = auth[0] or auth[1], auth[2]
    return (user, password) if user is not None and password is not None else None


def dict_from_cookiejar(cj: Any) -> dict[str, str]:
    return {c.name: c.value for c in cj if c.value is not None}


def add_dict_to_cookiejar(cj: RequestsCookieJar, cookie_dict: Mapping[str, str]) -> RequestsCookieJar:
    return cookiejar_from_dict(cookie_dict, cj)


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
    return len(obj.getvalue()) if hasattr(obj, "getvalue") else 0


def iter_slices(data: bytes | str, slice_length: int | None) -> Iterator[bytes | str]:
    if not slice_length or slice_length <= 0:
        if data:
            yield data
        return
    for pos in range(0, len(data), slice_length):
        yield data[pos : pos + slice_length]
