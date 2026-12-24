"""
rrequests: Drop-in replacement for Python `requests` built in Rust.

Supports synchronous requests, transparent `auto_async = True` concurrency,
and explicit `async`/`await` via `AsyncSession` or `aget`/`apost`/...
"""

from __future__ import annotations

import logging
from logging import NullHandler

from . import adapters, auth, cookies, exceptions, hooks, models, sessions, structures, utils
from .__version__ import (
    __author__,
    __copyright__,
    __description__,
    __license__,
    __title__,
    __url__,
    __version__,
)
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
    "HTTPError",
    "JSONDecodeError",
    "PreparedRequest",
    "ReadTimeout",
    "Request",
    "RequestException",
    "Response",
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
    "codes",
    "cookies",
    "delete",
    "exceptions",
    "gather",
    "get",
    "get_max_concurrency",
    "head",
    "hooks",
    "map_concurrent",
    "models",
    "options",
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
