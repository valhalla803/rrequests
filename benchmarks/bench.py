from __future__ import annotations

import asyncio
import json
import platform
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import aiohttp
import httpx
import requests
import rrequests
import urllib3


class _FastServer(ThreadingHTTPServer):
    allow_reuse_address = True
    request_queue_size = 512

    def process_request(self, request: Any, client_address: Any) -> None:
        if isinstance(request, socket.socket):
            request.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        super().process_request(request, client_address)


class _BenchHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    small_payload = json.dumps({"ok": True, "items": list(range(50))}).encode("utf-8")
    small_response = (
        b"HTTP/1.1 200 OK\r\n"
        b"Content-Type: application/json\r\n"
        + f"Content-Length: {len(small_payload)}\r\n".encode("ascii")
        + b"Connection: keep-alive\r\n\r\n"
        + small_payload
    )

    def log_message(self, format: str, *args: Any) -> None:
        return

    def do_GET(self) -> None:
        if self.path == "/slow":
            time.sleep(0.05)
        self.wfile.write(self.small_response)
        self.wfile.flush()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length > 0 else b"{}"
        resp = (
            b"HTTP/1.1 200 OK\r\n"
            b"Content-Type: application/json\r\n"
            + f"Content-Length: {len(body)}\r\n".encode("ascii")
            + b"Connection: keep-alive\r\n\r\n"
            + body
        )
        self.wfile.write(resp)
        self.wfile.flush()


def _fmt(label: str, elapsed: float, baseline: float, count: int | None = None) -> str:
    rate = f" ({count / elapsed:7.0f} req/s)" if count else ""
    speedup = f" -> {baseline / elapsed:5.2f}x vs requests"
    return f"   {label:<26}: {elapsed * 1000:8.1f} ms{rate}{speedup}"


def main() -> None:
    server = _FastServer(("127.0.0.1", 0), _BenchHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{port}"

    n_seq = 500
    n_conc = 300
    n_slow = 60
    n_large = 100

    large_obj = {
        "records": [
            {"id": i, "name": f"item-{i}", "tags": ["rust", "http", "python"], "active": i % 2 == 0}
            for i in range(400)
        ]
    }
    large_bytes = json.dumps(large_obj).encode("utf-8")

    try:
        # Warmup
        with requests.Session() as s:
            s.get(f"{base}/fast").json()
        with rrequests.Session() as s:
            s.get(f"{base}/fast").json()
        with httpx.Client() as c:
            c.get(f"{base}/fast").json()
        http_pool = urllib3.PoolManager(maxsize=64)
        json.loads(http_pool.request("GET", f"{base}/fast").data)

        # 1. Sequential 500 small JSON GET
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_seq):
                s.get(f"{base}/fast").json()
            t_req_seq = time.perf_counter() - t0

        t0 = time.perf_counter()
        for _ in range(n_seq):
            json.loads(http_pool.request("GET", f"{base}/fast").data)
        t_u3_seq = time.perf_counter() - t0

        with httpx.Client() as c:
            t0 = time.perf_counter()
            for _ in range(n_seq):
                c.get(f"{base}/fast").json()
            t_httpx_seq = time.perf_counter() - t0

        with rrequests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_seq):
                s.get(f"{base}/fast").json()
            t_rreq_seq = time.perf_counter() - t0

        # 2. Burst 300 concurrent small JSON GET
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_conc):
                s.get(f"{base}/fast").json()
            t_req_burst = time.perf_counter() - t0

        with rrequests.Session(auto_async=True) as s:
            t0 = time.perf_counter()
            resps = [s.get(f"{base}/fast") for _ in range(n_conc)]
            _ = [r.json() for r in resps]
            t_rreq_burst_auto = time.perf_counter() - t0

        async def _rreq_burst_async() -> float:
            async with rrequests.AsyncSession() as s:
                t0 = time.perf_counter()
                resps = [s.get(f"{base}/fast") for _ in range(n_conc)]
                await rrequests.gather(*resps)
                _ = [r.json() for r in resps]
                return time.perf_counter() - t0

        async def _aiohttp_burst() -> float:
            conn = aiohttp.TCPConnector(limit=64)
            async with aiohttp.ClientSession(connector=conn) as s:
                async def fetch() -> Any:
                    async with s.get(f"{base}/fast") as r:
                        return await r.json()
                t0 = time.perf_counter()
                await asyncio.gather(*(fetch() for _ in range(n_conc)))
                return time.perf_counter() - t0

        async def _httpx_burst() -> float:
            limits = httpx.Limits(max_connections=64, max_keepalive_connections=64)
            async with httpx.AsyncClient(limits=limits) as c:
                async def fetch() -> Any:
                    return (await c.get(f"{base}/fast")).json()
                t0 = time.perf_counter()
                await asyncio.gather(*(fetch() for _ in range(n_conc)))
                return time.perf_counter() - t0

        t_rreq_burst_async = asyncio.run(_rreq_burst_async())
        t_aiohttp_burst = asyncio.run(_aiohttp_burst())
        t_httpx_burst = asyncio.run(_httpx_burst())

        # 3. I/O-bound 60 x 50ms simulated API latency
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_slow):
                s.get(f"{base}/slow").json()
            t_req_slow = time.perf_counter() - t0

        with rrequests.Session(auto_async=True) as s:
            t0 = time.perf_counter()
            resps = [s.get(f"{base}/slow") for _ in range(n_slow)]
            _ = [r.json() for r in resps]
            t_rreq_slow_auto = time.perf_counter() - t0

        async def _rreq_slow_async() -> float:
            async with rrequests.AsyncSession() as s:
                t0 = time.perf_counter()
                resps = [s.get(f"{base}/slow") for _ in range(n_slow)]
                await rrequests.gather(*resps)
                _ = [r.json() for r in resps]
                return time.perf_counter() - t0

        async def _aiohttp_slow() -> float:
            conn = aiohttp.TCPConnector(limit=64)
            async with aiohttp.ClientSession(connector=conn) as s:
                async def fetch() -> Any:
                    async with s.get(f"{base}/slow") as r:
                        return await r.json()
                t0 = time.perf_counter()
                await asyncio.gather(*(fetch() for _ in range(n_slow)))
                return time.perf_counter() - t0

        async def _httpx_slow() -> float:
            limits = httpx.Limits(max_connections=64, max_keepalive_connections=64)
            async with httpx.AsyncClient(limits=limits) as c:
                async def fetch() -> Any:
                    return (await c.get(f"{base}/slow")).json()
                t0 = time.perf_counter()
                await asyncio.gather(*(fetch() for _ in range(n_slow)))
                return time.perf_counter() - t0

        t_rreq_slow_async = asyncio.run(_rreq_slow_async())
        t_aiohttp_slow = asyncio.run(_aiohttp_slow())
        t_httpx_slow = asyncio.run(_httpx_slow())

        # 4. Large JSON POST + parse (100 x ~35 KB JSON round-trip)
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_large):
                s.post(f"{base}/post", json=large_obj).json()
            t_req_large = time.perf_counter() - t0

        t0 = time.perf_counter()
        for _ in range(n_large):
            json.loads(
                http_pool.request(
                    "POST",
                    f"{base}/post",
                    body=json.dumps(large_obj).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                ).data
            )
        t_u3_large = time.perf_counter() - t0

        with httpx.Client() as c:
            t0 = time.perf_counter()
            for _ in range(n_large):
                c.post(f"{base}/post", json=large_obj).json()
            t_httpx_large = time.perf_counter() - t0

        async def _aiohttp_large() -> float:
            conn = aiohttp.TCPConnector(limit=64)
            async with aiohttp.ClientSession(connector=conn) as s:
                async def post() -> Any:
                    async with s.post(f"{base}/post", json=large_obj) as r:
                        return await r.json()
                t0 = time.perf_counter()
                await asyncio.gather(*(post() for _ in range(n_large)))
                return time.perf_counter() - t0

        t_aiohttp_large = asyncio.run(_aiohttp_large())

        with rrequests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_large):
                s.post(f"{base}/post", json=large_obj).json()
            t_rreq_large_sync = time.perf_counter() - t0

        with rrequests.Session(auto_async=True) as s:
            t0 = time.perf_counter()
            resps = [s.post(f"{base}/post", json=large_obj) for _ in range(n_large)]
            _ = [r.json() for r in resps]
            t_rreq_large_auto = time.perf_counter() - t0

        print(
            f"Environment: {platform.system()} {platform.machine()}, Python {sys.version.split()[0]} | "
            f"rrequests {rrequests.__version__}, requests {requests.__version__}, "
            f"urllib3 {urllib3.__version__}, httpx {httpx.__version__}, aiohttp {aiohttp.__version__}"
        )
        print()
        print(f"1) {n_seq} sequential JSON GET:")
        print(_fmt("requests.Session", t_req_seq, t_req_seq, n_seq))
        print(_fmt("urllib3.PoolManager", t_u3_seq, t_req_seq, n_seq))
        print(_fmt("httpx.Client", t_httpx_seq, t_req_seq, n_seq))
        print(_fmt("rrequests.Session", t_rreq_seq, t_req_seq, n_seq))
        print()
        print(f"2) {n_conc} burst JSON GET (concurrent):")
        print(_fmt("requests.Session (sync)", t_req_burst, t_req_burst, n_conc))
        print(_fmt("httpx.AsyncClient", t_httpx_burst, t_req_burst, n_conc))
        print(_fmt("aiohttp.ClientSession", t_aiohttp_burst, t_req_burst, n_conc))
        print(_fmt("rrequests AsyncSession", t_rreq_burst_async, t_req_burst, n_conc))
        print(_fmt("rrequests auto_async", t_rreq_burst_auto, t_req_burst, n_conc))
        print()
        print(f"3) {n_slow} x 50ms latency API requests:")
        print(_fmt("requests.Session (sync)", t_req_slow, t_req_slow))
        print(_fmt("httpx.AsyncClient", t_httpx_slow, t_req_slow))
        print(_fmt("aiohttp.ClientSession", t_aiohttp_slow, t_req_slow))
        print(_fmt("rrequests AsyncSession", t_rreq_slow_async, t_req_slow))
        print(_fmt("rrequests auto_async", t_rreq_slow_auto, t_req_slow))
        print()
        print(f"4) {n_large} large JSON POST + parse (~35 KB each):")
        print(_fmt("requests.Session (sync)", t_req_large, t_req_large))
        print(_fmt("urllib3.PoolManager", t_u3_large, t_req_large))
        print(_fmt("httpx.Client (sync)", t_httpx_large, t_req_large))
        print(_fmt("aiohttp (concurrent)", t_aiohttp_large, t_req_large))
        print(_fmt("rrequests.Session (sync)", t_rreq_large_sync, t_req_large))
        print(_fmt("rrequests auto_async", t_rreq_large_auto, t_req_large))
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
