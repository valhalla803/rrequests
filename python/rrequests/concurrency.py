from __future__ import annotations

import asyncio
import atexit
import os
import threading
from collections.abc import Callable, Iterable, Iterator
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import contextmanager
from typing import TYPE_CHECKING, Any, TypeVar

from . import _core

if TYPE_CHECKING:
    from .models import Response

_T = TypeVar("_T")
_R = TypeVar("_R")

_bg_executor: ThreadPoolExecutor | None = None
_bg_lock = threading.Lock()


def _has_running_loop() -> bool:
    try:
        asyncio.get_running_loop()
        return True
    except RuntimeError:
        return False


def _shutdown_executor() -> None:
    global _bg_executor
    with _bg_lock:
        if _bg_executor is not None:
            _bg_executor.shutdown(wait=False, cancel_futures=True)
            _bg_executor = None


def _get_executor() -> ThreadPoolExecutor:
    global _bg_executor
    if _bg_executor is None:
        with _bg_lock:
            if _bg_executor is None:
                _bg_executor = ThreadPoolExecutor(
                    max_workers=min(32, (os.cpu_count() or 4) * 4),
                    thread_name_prefix="rrequests-bg",
                )
                atexit.register(_shutdown_executor)
    return _bg_executor


def sleep(seconds: float) -> Any:
    """Non-blocking sleep.

    - Inside a running asyncio event loop: returns a Tokio-backed asyncio Future
      so `await rrequests.sleep(1)` yields without blocking the event loop.
    - Outside an event loop: sleeps on Tokio while releasing the Python GIL so
      in-flight auto_async HTTP requests and other threads keep progressing.
    """
    if _has_running_loop():
        return _core.sleep_async(float(seconds))
    _core.sleep_sync(float(seconds))
    return None


def asleep(seconds: float) -> asyncio.Future[None]:
    """Explicit non-blocking async sleep backed by Tokio's timer."""
    return _core.sleep_async(float(seconds))


def sleep_sync(seconds: float) -> None:
    """Sleeps the current thread while releasing the Python GIL."""
    _core.sleep_sync(float(seconds))


def wait(
    responses: Iterable[Response], timeout: float | None = None
) -> list[Response]:
    """Resolves multiple in-flight auto_async responses concurrently in Rust."""
    resp_list = list(responses)
    natives = [r._native for r in resp_list if r._native is not None]
    if natives:
        _core.wait_responses(natives, timeout)
    for r in resp_list:
        r._sync_metadata()
    return resp_list


def gather(*responses: Response) -> Any:
    """Resolves multiple responses concurrently.

    - Inside a running asyncio event loop: resolves all `Response` objects in a
      single Tokio task + single `asyncio.Future` (falling back to `asyncio.gather`
      for arbitrary awaitables).
    - Outside an event loop: waits for all responses in parallel in Rust with
      the GIL released and returns the list of resolved Response objects.
    """
    if _has_running_loop():
        if responses and all(isinstance(r, _core.Response) for r in responses):
            return _core.gather_responses_async(list(responses))
        return asyncio.gather(*responses)
    return wait(responses)


def spawn(fn: Callable[..., _R], *args: Any, **kwargs: Any) -> Future[_R]:
    """Runs a blocking Python callable on a background worker thread."""
    return _get_executor().submit(fn, *args, **kwargs)


def map_concurrent(
    fn: Callable[[_T], _R],
    items: Iterable[_T],
    max_workers: int | None = None,
) -> list[_R]:
    """Executes a synchronous function across items concurrently without blocking a single thread."""
    item_list = list(items)
    if not item_list:
        return []
    workers = max_workers or min(32, len(item_list))
    with ThreadPoolExecutor(max_workers=workers, thread_name_prefix="rrequests-map") as pool:
        return list(pool.map(fn, item_list))


def get_max_concurrency() -> int:
    return _core.max_concurrency()


def set_max_concurrency(limit: int) -> None:
    _core.set_concurrency(limit)


@contextmanager
def auto_async_mode(enabled: bool = True) -> Iterator[None]:
    """Temporarily enables or disables global auto_async mode."""
    import rrequests

    previous = rrequests.auto_async
    rrequests.auto_async = enabled
    try:
        yield
    finally:
        rrequests.auto_async = previous
