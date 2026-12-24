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

import requests
import rrequests


class _FastServer(ThreadingHTTPServer):
    allow_reuse_address = True
    request_queue_size = 256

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

    large_payload = json.dumps(
        {
            "records": [
                {"id": i, "name": f"item-{i}", "tags": ["rust", "http", "python"], "active": i % 2 == 0}
                for i in range(600)
            ]
        }
    ).encode("utf-8")
    large_response = (
        b"HTTP/1.1 200 OK\r\n"
        b"Content-Type: application/json\r\n"
        + f"Content-Length: {len(large_payload)}\r\n".encode("ascii")
        + b"Connection: keep-alive\r\n\r\n"
        + large_payload
    )

    def log_message(self, format: str, *args: Any) -> None:
        return

    def do_GET(self) -> None:
        if self.path == "/slow":
            time.sleep(0.05)
            self.wfile.write(self.small_response)
        elif self.path == "/large":
            self.wfile.write(self.large_response)
        else:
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

    try:
        # Warmup
        with requests.Session() as s:
            s.get(f"{base}/fast").json()
        with rrequests.Session() as s:
            s.get(f"{base}/fast").json()

        # 1. Sequential small JSON GET
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_seq):
                s.get(f"{base}/fast").json()
            t_req_seq = time.perf_counter() - t0

        with rrequests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_seq):
                s.get(f"{base}/fast").json()
            t_rreq_seq = time.perf_counter() - t0

        # 2. Concurrent small JSON GET (burst)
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

        async def run_burst_async() -> float:
            async with rrequests.AsyncSession() as s:
                t0 = time.perf_counter()
                resps = [s.get(f"{base}/fast") for _ in range(n_conc)]
                await rrequests.gather(*resps)
                _ = [r.json() for r in resps]
                return time.perf_counter() - t0

        t_rreq_burst_async = asyncio.run(run_burst_async())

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

        async def run_slow_async() -> float:
            async with rrequests.AsyncSession() as s:
                t0 = time.perf_counter()
                resps = [s.get(f"{base}/slow") for _ in range(n_slow)]
                await rrequests.gather(*resps)
                _ = [r.json() for r in resps]
                return time.perf_counter() - t0

        t_rreq_slow_async = asyncio.run(run_slow_async())

        # 4. Large JSON POST + parse (100 x ~35 KB JSON round-trip)
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_large):
                s.post(f"{base}/post", json=large_obj).json()
            t_req_large = time.perf_counter() - t0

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

        print(f"Environment: {platform.system()} {platform.machine()}, Python {sys.version.split()[0]}, requests {requests.__version__}, rrequests {rrequests.__version__}")
        print()
        print(f"1) {n_seq} sequential JSON GET:")
        print(f"   requests.Session       : {t_req_seq * 1000:8.1f} ms ({n_seq / t_req_seq:7.0f} req/s)")
        print(f"   rrequests.Session      : {t_rreq_seq * 1000:8.1f} ms ({n_seq / t_rreq_seq:7.0f} req/s) -> {t_req_seq / t_rreq_seq:.2f}x faster")
        print()
        print(f"2) {n_conc} burst JSON GET:")
        print(f"   requests.Session       : {t_req_burst * 1000:8.1f} ms ({n_conc / t_req_burst:7.0f} req/s)")
        print(f"   rrequests auto_async   : {t_rreq_burst_auto * 1000:8.1f} ms ({n_conc / t_rreq_burst_auto:7.0f} req/s) -> {t_req_burst / t_rreq_burst_auto:.2f}x faster")
        print(f"   rrequests AsyncSession : {t_rreq_burst_async * 1000:8.1f} ms ({n_conc / t_rreq_burst_async:7.0f} req/s) -> {t_req_burst / t_rreq_burst_async:.2f}x faster")
        print()
        print(f"3) {n_slow} x 50ms latency API requests:")
        print(f"   requests.Session (sync): {t_req_slow * 1000:8.1f} ms")
        print(f"   rrequests auto_async   : {t_rreq_slow_auto * 1000:8.1f} ms -> {t_req_slow / t_rreq_slow_auto:.1f}x faster")
        print(f"   rrequests AsyncSession : {t_rreq_slow_async * 1000:8.1f} ms -> {t_req_slow / t_rreq_slow_async:.1f}x faster")
        print()
        print(f"4) {n_large} large JSON POST + parse (~35 KB each):")
        print(f"   requests.Session (sync): {t_req_large * 1000:8.1f} ms")
        print(f"   rrequests.Session      : {t_rreq_large_sync * 1000:8.1f} ms -> {t_req_large / t_rreq_large_sync:.2f}x faster")
        print(f"   rrequests auto_async   : {t_rreq_large_auto * 1000:8.1f} ms -> {t_req_large / t_rreq_large_auto:.2f}x faster")
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
