"""
rrequests: Drop-in replacement for Python `requests` built in Rust.

Supports synchronous requests, transparent `auto_async = True` concurrency,
and explicit `async`/`await` via `AsyncSession` or `aget`/`apost`/...
"""

from __future__ import annotations

import logging
import os
import sys
import sysconfig
from logging import NullHandler


def _ensure_android_libpython() -> None:
    """Ensures Android/Termux/Pydroid 3 Bionic linker resolves `libpython3.so` via `$ORIGIN`."""
    prefix = os.environ.get("PREFIX", "")
    sys_prefix = sys.prefix or ""
    is_termux = bool(os.environ.get("TERMUX_VERSION")) or "com.termux" in prefix
    is_android = (
        sys.platform == "android"
        or is_termux
        or hasattr(sys, "getandroidapilevel")
        or "ANDROID_ROOT" in os.environ
        or "ANDROID_DATA" in os.environ
        or "android" in sys_prefix.lower()
        or "pydroid" in sys_prefix.lower()
    )
    if not is_android:
        return

    ldlibrary = sysconfig.get_config_var("LDLIBRARY")
    libdir = sysconfig.get_config_var("LIBDIR")
    ver = f"libpython{sys.version_info.major}.{sys.version_info.minor}.so"
    exe_lib = os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(sys.executable))), "lib"
    )

    search_dirs: list[str] = []
    for d in (
        os.path.join(sys_prefix, "lib") if sys_prefix else "",
        os.path.join(sys.base_prefix, "lib") if getattr(sys, "base_prefix", "") else "",
        exe_lib,
        os.path.join(prefix, "lib") if prefix else "",
        libdir or "",
    ):
        if d and d not in search_dirs:
            search_dirs.append(d)

    names = [n for n in (ldlibrary, ver) if n]
    candidates = [os.path.join(d, n) for d in search_dirs for n in names]

    target = next((p for p in candidates if os.path.isfile(p)), None)
    if not target:
        return

    pkg_link = os.path.join(os.path.dirname(os.path.abspath(__file__)), "libpython3.so")
    try:
        if os.path.islink(pkg_link):
            if os.readlink(pkg_link) != target:
                os.unlink(pkg_link)
                os.symlink(target, pkg_link)
        elif not os.path.exists(pkg_link):
            os.symlink(target, pkg_link)
    except OSError:
        pass


_ensure_android_libpython()

from . import (
    adapters,
    auth,
    certs,
    cookies,
    exceptions,
    help,
    hooks,
    models,
    packages,
    sessions,
    structures,
    utils,
)
from .__version__ import (
    __author__,
    __copyright__,
    __description__,
    __license__,
    __title__,
    __url__,
    __version__,
)
from .adapters import HTTPAdapter, Retry
from .api import (
    DownloadResult,
    Err,
    Ok,
    Result,
    adelete,
    aget,
    ahead,
    aoptions,
    apatch,
    apost,
    aput,
    arequest,
    delete,
    download,
    get,
    get_many,
    head,
    options,
    patch,
    post,
    put,
    request,
    try_delete,
    try_get,
    try_head,
    try_options,
    try_patch,
    try_post,
    try_put,
    try_request,
)
from .concurrency import (
    asleep,
    auto_async_mode,
    gather,
    get_max_concurrency,
    map_concurrent,
    set_max_concurrency,
    sleep,
    sleep_sync,
    spawn,
    wait,
)
from .exceptions import (
    ConnectionError,
    ConnectTimeout,
    FileModeWarning,
    HTTPError,
    JSONDecodeError,
    ReadTimeout,
    RequestException,
    RetryError,
    Timeout,
    TooManyRedirects,
    URLRequired,
)
from .models import PreparedRequest, Request, Response
from .sessions import AsyncSession, Session, session
from .status_codes import codes

from . import _core

__all__ = (
    "AsyncSession", "ConnectionError", "ConnectTimeout", "DownloadResult", "Err",
    "HTTPAdapter", "HTTPError", "JSONDecodeError", "Ok", "PreparedRequest", "ReadTimeout",
    "Request", "RequestException", "Response", "Result", "Retry", "RetryError", "Session",
    "Timeout", "TooManyRedirects", "URLRequired", "adapters", "adelete", "aget", "ahead",
    "aoptions", "apatch", "apost", "aput", "arequest", "asleep", "auth", "auto_async",
    "auto_async_mode", "certs", "codes", "cookies", "delete", "download", "exceptions",
    "gather", "get", "get_many", "get_max_concurrency", "head", "help", "hooks",
    "map_concurrent", "models", "options", "packages", "patch", "post", "put",
    "request", "session", "sessions", "set_max_concurrency", "sleep", "sleep_sync",
    "spawn", "structures", "try_delete", "try_get", "try_head", "try_options",
    "try_patch", "try_post", "try_put", "try_request", "utils", "wait",
)

logging.getLogger(__name__).addHandler(NullHandler())


class _Module(sys.modules[__name__].__class__):
    @property
    def auto_async(self) -> bool:
        return _core.get_auto_async()

    @auto_async.setter
    def auto_async(self, value: bool) -> None:
        _core.set_auto_async(bool(value))


sys.modules[__name__].__class__ = _Module

