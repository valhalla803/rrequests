from __future__ import annotations

import ipaddress
import netrc
import os
import re
from collections.abc import Iterable, Iterator, Mapping
from typing import Any
from urllib.parse import quote, unquote, urldefrag, urlparse, urlunparse

from .__version__ import __version__
from .cookies import RequestsCookieJar, cookiejar_from_dict
from .exceptions import InvalidHeader
from .structures import CaseInsensitiveDict

NETRC_FILES = (".netrc", "_netrc")
UNRESERVED_SET = frozenset(
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
)
_HEADER_ILLEGAL_RE = re.compile(r"[\r\n]")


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

    parsed = urlparse(url)
    host = parsed.hostname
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


def default_user_agent(name: str = "rrequests") -> str:
    return f"{name}/{__version__}"


def default_headers() -> CaseInsensitiveDict[str]:
    return CaseInsensitiveDict(
        {
            "User-Agent": default_user_agent(),
            "Accept-Encoding": "gzip, deflate, br",
            "Accept": "*/*",
            "Connection": "keep-alive",
        }
    )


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


def unquote_header_value(value: str, is_filename: bool = False) -> str:
    if value and value[0] == value[-1] == '"':
        value = value[1:-1]
        if not is_filename or value[:2] != "\\\\":
            return value.replace("\\\\", "\\").replace('\\"', '"')
    return value


def parse_list_header(value: str) -> list[str]:
    result: list[str] = []
    for item in value.split(","):
        cleaned = item.strip()
        if not cleaned:
            continue
        if cleaned[0] == cleaned[-1] == '"':
            cleaned = unquote_header_value(cleaned)
        result.append(cleaned)
    return result


def parse_dict_header(value: str) -> dict[str, str | None]:
    result: dict[str, str | None] = {}
    for item in re.findall(r'[^,\s]+="[^"]*"|[^,\s]+', value):
        if "=" not in item:
            result[item] = None
            continue
        name, val = item.split("=", 1)
        result[name.strip()] = unquote_header_value(val.strip())
    return result


def parse_header_links(value: str) -> list[dict[str, str]]:
    links: list[dict[str, str]] = []
    replace_chars = " '\""
    value = value.strip(replace_chars)
    if not value:
        return links

    for val in re.split(r", *<", value):
        parts = val.split(";")
        url = parts[0].strip("<> '\"")
        link: dict[str, str] = {"url": url}
        for param in parts[1:]:
            if "=" not in param:
                continue
            key, pval = param.split("=", 1)
            link[key.strip(replace_chars)] = pval.strip(replace_chars)
        links.append(link)
    return links


def unquote_unreserved(uri: str) -> str:
    parts = uri.split("%")
    for i in range(1, len(parts)):
        hex_part = parts[i][:2]
        if len(hex_part) == 2 and all(c in "0123456789abcdefABCDEF" for c in hex_part):
            ch = chr(int(hex_part, 16))
            if ch in UNRESERVED_SET:
                parts[i] = ch + parts[i][2:]
            else:
                parts[i] = "%" + parts[i]
        else:
            parts[i] = "%" + parts[i]
    return "".join(parts)


def requote_uri(uri: str) -> str:
    safe_with_percent = "!#$%&'()*+,/:;=?@[]~"
    safe_without_percent = "!#$&'()*+,/:;=?@[]~"
    try:
        return quote(unquote_unreserved(uri), safe=safe_with_percent)
    except ValueError:
        return quote(uri, safe=safe_without_percent)


def prepend_scheme_if_needed(url: str, new_scheme: str) -> str:
    parsed = urlparse(url)
    if not parsed.scheme:
        return f"{new_scheme}://{url.lstrip('/')}"
    return url


def get_auth_from_url(url: str) -> tuple[str, str]:
    parsed = urlparse(url)
    try:
        return (unquote(parsed.username or ""), unquote(parsed.password or ""))
    except TypeError:
        return ("", "")


def urldefragauth(url: str) -> str:
    url = urldefrag(url)[0]
    parsed = urlparse(url)
    if not parsed.netloc:
        return url
    netloc = parsed.netloc.rsplit("@", 1)[-1]
    return urlunparse(
        (parsed.scheme, netloc, parsed.path, parsed.params, parsed.query, "")
    )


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
        if _HEADER_ILLEGAL_RE.search(s_name) or _HEADER_ILLEGAL_RE.search(s_val):
            raise InvalidHeader(f"Invalid header value {value!r} for {name!r}")
    else:
        raise InvalidHeader(
            f"Header value {value!r} must be str or bytes, not {type(value).__name__}"
        )


def is_ipv4_address(string_ip: str) -> bool:
    try:
        ipaddress.IPv4Address(string_ip)
        return True
    except ValueError:
        return False


def is_valid_cidr(string_network: str) -> bool:
    if "/" not in string_network:
        return False
    try:
        ipaddress.IPv4Network(string_network, strict=False)
        return True
    except ValueError:
        return False


def address_in_network(ip: str, net: str) -> bool:
    try:
        return ipaddress.IPv4Address(ip) in ipaddress.IPv4Network(net, strict=False)
    except ValueError:
        return False


def should_bypass_proxies(url: str, no_proxy: str | None = None) -> bool:
    no_proxy_val = no_proxy if no_proxy is not None else (
        os.environ.get("no_proxy") or os.environ.get("NO_PROXY") or ""
    )
    if not no_proxy_val:
        return False
    host = (urlparse(url).hostname or "").lower()
    if not host:
        return False
    for raw_entry in no_proxy_val.split(","):
        entry = raw_entry.strip().lower()
        if not entry:
            continue
        if entry == "*":
            return True
        if is_valid_cidr(entry) and is_ipv4_address(host):
            if address_in_network(host, entry):
                return True
        stripped = entry.lstrip(".")
        if host == stripped or host.endswith(f".{stripped}"):
            return True
    return False


def get_environ_proxies(url: str, no_proxy: str | None = None) -> dict[str, str]:
    if should_bypass_proxies(url, no_proxy=no_proxy):
        return {}
    proxies: dict[str, str] = {}
    for scheme in ("http", "https", "all"):
        val = os.environ.get(f"{scheme}_proxy") or os.environ.get(
            f"{scheme.upper()}_PROXY"
        )
        if val:
            proxies[scheme] = val
    return proxies


def select_proxy(url: str, proxies: Mapping[str, str] | None) -> str | None:
    if not proxies:
        return None
    parsed = urlparse(url)
    scheme = parsed.scheme.lower()
    host = parsed.hostname or ""
    keys = [f"{scheme}://{host}", scheme, f"all://{host}", "all"]
    for key in keys:
        if key in proxies:
            return proxies[key]
    return None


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
    if should_bypass_proxies(url, no_proxy=merged.get("no_proxy")):
        return {}
    return {k: v for k, v in merged.items() if k.lower() != "no_proxy" and v}
