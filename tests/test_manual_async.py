from __future__ import annotations

import asyncio
import time

import pytest

import rrequests


@pytest.mark.asyncio
async def test_manual_async_session_and_nonblocking_event_loop(http_server: str) -> None:
    ticks = 0

    async def heartbeat() -> None:
        nonlocal ticks
        while True:
            ticks += 1
            await asyncio.sleep(0.01)

    hb_task = asyncio.create_task(heartbeat())
    try:
        start = time.perf_counter()
        async with rrequests.AsyncSession() as s:
            r1 = s.get(f"{http_server}/delay/0.2")
            r2 = s.get(f"{http_server}/delay/0.2")
            r3 = s.get(f"{http_server}/delay/0.2")
            resps = await rrequests.gather(r1, r2, r3)

        elapsed = time.perf_counter() - start
        assert [r.status_code for r in resps] == [200, 200, 200]
        assert elapsed < 0.55
        # Heartbeat ran freely on the event loop while requests were in flight.
        assert ticks >= 10, f"event loop was blocked during HTTP requests (ticks={ticks})"
    finally:
        hb_task.cancel()


@pytest.mark.asyncio
async def test_manual_aget_apost_and_ajson(http_server: str) -> None:
    # Works even when global auto_async is False.
    assert rrequests.auto_async is False
    r = await rrequests.aget(f"{http_server}/get", params={"mode": "manual"})
    data = await r.ajson()
    assert data["query"]["mode"] == "manual"

    r_post = await rrequests.apost(f"{http_server}/post", json={"async": True})
    assert (await r_post.ajson())["json"] == {"async": True}


@pytest.mark.asyncio
async def test_await_get_with_auto_async_enabled(http_server: str) -> None:
    rrequests.auto_async = True
    r = await rrequests.get(f"{http_server}/get", params={"x": "1"})
    assert r.status_code == 200
    assert (await r.ajson())["query"]["x"] == "1"


@pytest.mark.asyncio
async def test_async_sleep_never_blocks_event_loop() -> None:
    ticks = 0

    async def heartbeat() -> None:
        nonlocal ticks
        while True:
            ticks += 1
            await asyncio.sleep(0.01)

    hb = asyncio.create_task(heartbeat())
    try:
        start = time.perf_counter()
        await rrequests.sleep(0.15)
        await rrequests.asleep(0.10)
        elapsed = time.perf_counter() - start
        assert elapsed >= 0.22
        assert ticks >= 15, f"rrequests.sleep blocked the asyncio event loop (ticks={ticks})"
    finally:
        hb.cancel()


@pytest.mark.asyncio
async def test_async_streaming(http_server: str) -> None:
    async with rrequests.AsyncSession() as s:
        async with await s.get(f"{http_server}/stream/4", stream=True) as r:
            lines = [line async for line in r.aiter_lines(decode_unicode=True)]
    assert lines == ["line-0", "line-1", "line-2", "line-3"]
