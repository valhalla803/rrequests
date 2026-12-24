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
    """Ensures Android/Termux's Bionic linker resolves `libpython3.so` via `$ORIGIN`."""
    prefix = os.environ.get("PREFIX", "")
    is_termux = bool(os.environ.get("TERMUX_VERSION")) or "com.termux" in prefix
    is_android = sys.platform == "android" or is_termux or hasattr(sys, "getandroidapilevel")
    if not is_android:
        return

    ldlibrary = sysconfig.get_config_var("LDLIBRARY")
    libdir = sysconfig.get_config_var("LIBDIR")
    ver = f"libpython{sys.version_info.major}.{sys.version_info.minor}.so"

    candidates: list[str] = []
    if ldlibrary:
        if libdir:
            candidates.append(os.path.join(libdir, ldlibrary))
        if prefix:
            candidates.append(os.path.join(prefix, "lib", ldlibrary))
    if prefix:
        candidates.append(os.path.join(prefix, "lib", ver))
    if libdir:
        candidates.append(os.path.join(libdir, ver))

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
    adelete,
    aget,
    ahead,
    aoptions,
    apatch,
    apost,
    aput,
    arequest,
    delete,
    get,
    head,
    options,
    patch,
    post,
    put,
    request,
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

# Set `rrequests.auto_async = True` to run synchronous request calls concurrently
# on the Rust Tokio runtime without modifying existing synchronous code.
auto_async: bool = False

__all__ = (
    "AsyncSession",
    "ConnectionError",
    "ConnectTimeout",
    "HTTPAdapter",
    "HTTPError",
    "JSONDecodeError",
    "PreparedRequest",
    "ReadTimeout",
    "Request",
    "RequestException",
    "Response",
    "Retry",
    "RetryError",
    "Session",
    "Timeout",
    "TooManyRedirects",
    "URLRequired",
    "adapters",
    "adelete",
    "aget",
    "ahead",
    "aoptions",
    "apatch",
    "apost",
    "aput",
    "arequest",
    "asleep",
    "auth",
    "auto_async",
    "auto_async_mode",
    "certs",
    "codes",
    "cookies",
    "delete",
    "exceptions",
    "gather",
    "get",
    "get_max_concurrency",
    "head",
    "help",
    "hooks",
    "map_concurrent",
    "models",
    "options",
    "packages",
    "patch",
    "post",
    "put",
    "request",
    "session",
    "sessions",
    "set_max_concurrency",
    "sleep",
    "sleep_sync",
    "spawn",
    "structures",
    "utils",
    "wait",
)

logging.getLogger(__name__).addHandler(NullHandler())
