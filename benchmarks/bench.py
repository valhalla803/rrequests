from __future__ import annotations

import asyncio
import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import requests
import rrequests


class _FastServer(ThreadingHTTPServer):
    allow_reuse_address = True

    def process_request(self, request: Any, client_address: Any) -> None:
        if isinstance(request, socket.socket):
            request.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        super().process_request(request, client_address)


class _BenchHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    payload = json.dumps({"ok": True, "items": list(range(50))}).encode("utf-8")
    raw_response = (
        b"HTTP/1.1 200 OK\r\n"
        b"Content-Type: application/json\r\n"
        + f"Content-Length: {len(payload)}\r\n".encode("ascii")
        + b"Connection: keep-alive\r\n\r\n"
        + payload
    )

    def log_message(self, format: str, *args: Any) -> None:
        return

    def do_GET(self) -> None:
        if self.path == "/slow":
            time.sleep(0.05)
        self.wfile.write(self.raw_response)
        self.wfile.flush()


def main() -> None:
    server = _FastServer(("127.0.0.1", 0), _BenchHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{port}"

    n_fast = 500
    n_slow = 40

    try:
        # 1. Sequential JSON requests (pooled session)
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_fast):
                s.get(f"{base}/fast").json()
            t_req_sync = time.perf_counter() - t0

        with rrequests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_fast):
                s.get(f"{base}/fast").json()
            t_rreq_sync = time.perf_counter() - t0

        # 2. 40 x 50ms I/O-bound requests: requests vs rrequests auto_async vs AsyncSession
        with requests.Session() as s:
            t0 = time.perf_counter()
            for _ in range(n_slow):
                s.get(f"{base}/slow").json()
            t_req_slow = time.perf_counter() - t0

        with rrequests.Session(auto_async=True) as s:
            t0 = time.perf_counter()
            resps = [s.get(f"{base}/slow") for _ in range(n_slow)]
            _ = [r.json() for r in resps]
            t_rreq_auto = time.perf_counter() - t0

        async def run_async() -> float:
            async with rrequests.AsyncSession() as s:
                t0 = time.perf_counter()
                resps = [s.get(f"{base}/slow") for _ in range(n_slow)]
                await rrequests.gather(*resps)
                _ = [r.json() for r in resps]
                return time.perf_counter() - t0

        t_rreq_async = asyncio.run(run_async())

        print(f"--- {n_fast} sequential JSON requests ---")
        print(f"requests.Session       : {t_req_sync * 1000:8.1f} ms")
        print(f"rrequests.Session      : {t_rreq_sync * 1000:8.1f} ms  ({t_req_sync / t_rreq_sync:.2f}x faster)")
        print()
        print(f"--- {n_slow} x 50ms latency requests ---")
        print(f"requests.Session (sync): {t_req_slow * 1000:8.1f} ms")
        print(f"rrequests auto_async   : {t_rreq_auto * 1000:8.1f} ms  ({t_req_slow / t_rreq_auto:.1f}x faster)")
        print(f"rrequests AsyncSession : {t_rreq_async * 1000:8.1f} ms  ({t_req_slow / t_rreq_async:.1f}x faster)")
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
