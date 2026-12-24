from __future__ import annotations

import threading
import time

import rrequests


def test_auto_async_runs_sync_code_concurrently(http_server: str) -> None:
    rrequests.auto_async = True

    start = time.perf_counter()
    # Five 0.25s requests would take >= 1.25s sequentially; with auto_async they overlap.
    responses = [rrequests.get(f"{http_server}/delay/0.25") for _ in range(5)]
    launch_elapsed = time.perf_counter() - start
    assert launch_elapsed < 0.15, f"auto_async blocked on launch: {launch_elapsed:.3f}s"

    statuses = [r.status_code for r in responses]
    total_elapsed = time.perf_counter() - start

    assert statuses == [200] * 5
    assert total_elapsed < 0.75, f"expected concurrent completion, got {total_elapsed:.3f}s"


def test_auto_async_context_manager(http_server: str) -> None:
    assert rrequests.auto_async is False
    with rrequests.auto_async_mode():
        assert rrequests.auto_async is True
        r1 = rrequests.get(f"{http_server}/delay/0.2")
        r2 = rrequests.get(f"{http_server}/delay/0.2")
        rrequests.wait([r1, r2])
        assert r1.is_ready and r2.is_ready
        assert r1.status_code == 200
        assert r2.status_code == 200
    assert rrequests.auto_async is False


def test_sleep_does_not_stall_inflight_requests_or_threads(http_server: str) -> None:
    rrequests.auto_async = True

    # Launch a 0.3s request, then sleep 0.25s on the main thread.
    # Because sleep releases the GIL and the request runs on Tokio, both overlap.
    start = time.perf_counter()
    resp = rrequests.get(f"{http_server}/delay/0.3")

    other_thread_ticks = 0
    stop = threading.Event()

    def ticker() -> None:
        nonlocal other_thread_ticks
        while not stop.is_set():
            other_thread_ticks += 1
            time.sleep(0.01)

    t = threading.Thread(target=ticker)
    t.start()
    try:
        rrequests.sleep(0.25)
        assert resp.status_code == 200
    finally:
        stop.set()
        t.join()

    total = time.perf_counter() - start
    assert total < 0.55, f"sleep stalled the in-flight request: {total:.3f}s"
    assert other_thread_ticks >= 10, f"GIL was held during sleep: {other_thread_ticks} ticks"


def test_gather_sync_mode(http_server: str) -> None:
    with rrequests.auto_async_mode():
        resps = [rrequests.get(f"{http_server}/delay/0.15") for _ in range(4)]
        start = time.perf_counter()
        resolved = rrequests.gather(*resps)
        elapsed = time.perf_counter() - start
        assert len(resolved) == 4
        assert all(r.status_code == 200 for r in resolved)
        assert elapsed < 0.5


def test_map_concurrent_and_spawn(http_server: str) -> None:
    def blocking_job(i: int) -> int:
        rrequests.sleep(0.1)
        r = rrequests.get(f"{http_server}/get", params={"i": i})
        return int(r.json()["query"]["i"])

    start = time.perf_counter()
    results = rrequests.map_concurrent(blocking_job, range(5), max_workers=5)
    elapsed = time.perf_counter() - start

    assert results == [0, 1, 2, 3, 4]
    assert elapsed < 0.45

    fut = rrequests.spawn(blocking_job, 99)
    assert fut.result(timeout=5) == 99


def test_max_concurrency_control(http_server: str) -> None:
    prev = rrequests.get_max_concurrency()
    try:
        rrequests.set_max_concurrency(2)
        assert rrequests.get_max_concurrency() == 2

        with rrequests.auto_async_mode():
            start = time.perf_counter()
            resps = [rrequests.get(f"{http_server}/delay/0.15") for _ in range(4)]
            rrequests.wait(resps)
            elapsed = time.perf_counter() - start
            # 4 requests of 0.15s with concurrency=2 takes ~0.30s (>= 0.25s)
            assert elapsed >= 0.25
            assert all(r.status_code == 200 for r in resps)
    finally:
        rrequests.set_max_concurrency(prev)
