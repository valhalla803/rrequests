from __future__ import annotations

import base64
import gzip
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import parse_qs, urlparse

import pytest


class _TestHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: Any) -> None:
        return

    def _read_body(self) -> bytes:
        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            return self.rfile.read(length)
        return b""

    def _send_json(
        self,
        payload: Any,
        status: int = 200,
        extra_headers: list[tuple[str, str]] | None = None,
    ) -> None:
        raw = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        for k, v in extra_headers or []:
            self.send_header(k, v)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(raw)

    def _echo_payload(self, body: bytes) -> dict[str, Any]:
        parsed = urlparse(self.path)
        query = {k: v[0] if len(v) == 1 else v for k, v in parse_qs(parsed.query).items()}
        headers = {k.lower(): v for k, v in self.headers.items()}
        parsed_json = None
        if body and "application/json" in headers.get("content-type", ""):
            try:
                parsed_json = json.loads(body.decode("utf-8"))
            except Exception:
                pass
        return {
            "method": self.command,
            "path": parsed.path,
            "query": query,
            "headers": headers,
            "body": body.decode("utf-8", errors="replace"),
            "json": parsed_json,
        }

    def _handle(self) -> None:
        parsed = urlparse(self.path)
        path = parsed.path
        body = self._read_body()

        if path in ("/get", "/post", "/put", "/patch", "/delete", "/head", "/options", "/echo"):
            self._send_json(self._echo_payload(body))
            return

        if path.startswith("/status/"):
            code = int(path.split("/", 2)[2])
            self._send_json({"status": code}, status=code)
            return

        if path.startswith("/delay/"):
            secs = float(path.split("/", 2)[2])
            time.sleep(secs)
            self._send_json({"delayed": secs, "ts": time.monotonic()})
            return

        if path.startswith("/redirect/"):
            remaining = int(path.split("/", 2)[2])
            if remaining <= 0:
                self._send_json({"redirected": True, "method": self.command})
                return
            next_path = f"/redirect/{remaining - 1}" if remaining > 1 else "/get"
            extra = [("Location", next_path)]
            if "set_cookie" in parse_qs(parsed.query):
                extra.append(("Set-Cookie", f"hop{remaining}=yes; Path=/"))
            self._send_json({"next": next_path}, status=302, extra_headers=extra)
            return

        if path == "/redirect-301":
            self._send_json(
                {"next": "/get"},
                status=301,
                extra_headers=[("Location", "/get")],
            )
            return

        if path == "/cookies/set":
            qs = parse_qs(parsed.query)
            extra = [("Set-Cookie", f"{k}={v[0]}; Path=/") for k, v in qs.items()]
            self._send_json({"set": {k: v[0] for k, v in qs.items()}}, extra_headers=extra)
            return

        if path == "/cookies/echo":
            self._send_json({"cookie": self.headers.get("Cookie", "")})
            return

        if path.startswith("/basic-auth/"):
            _, _, expected_user, expected_pass = path.split("/", 3)
            expected = base64.b64encode(
                f"{expected_user}:{expected_pass}".encode("utf-8")
            ).decode("ascii")
            auth_hdr = self.headers.get("Authorization", "")
            if auth_hdr == f"Basic {expected}":
                self._send_json({"authenticated": True, "user": expected_user})
            else:
                self._send_json(
                    {"authenticated": False},
                    status=401,
                    extra_headers=[("WWW-Authenticate", 'Basic realm="test"')],
                )
            return

        if path == "/gzip":
            raw = gzip.compress(json.dumps({"gzipped": True, "msg": "hello"}).encode("utf-8"))
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Encoding", "gzip")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        if path.startswith("/stream/"):
            count = int(path.split("/", 2)[2])
            chunks = [f"line-{i}\n".encode("utf-8") for i in range(count)]
            total = sum(len(c) for c in chunks)
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(total))
            self.end_headers()
            for chunk in chunks:
                self.wfile.write(chunk)
                self.wfile.flush()
                time.sleep(0.01)
            return

        if path == "/links":
            self._send_json(
                {"ok": True},
                extra_headers=[
                    (
                        "Link",
                        '<https://example.com/page/2>; rel="next", <https://example.com/page/5>; rel="last"',
                    )
                ],
            )
            return

        if path == "/utf8":
            raw = "Hello, café — 日本語 — 🚀".encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        if path == "/invalid-json":
            raw = b"not valid json {"
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return

        self._send_json({"error": "not found"}, status=404)

    do_GET = _handle
    do_POST = _handle
    do_PUT = _handle
    do_PATCH = _handle
    do_DELETE = _handle
    do_HEAD = _handle
    do_OPTIONS = _handle


@pytest.fixture(scope="session")
def http_server() -> Any:
    server = ThreadingHTTPServer(("127.0.0.1", 0), _TestHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{port}"
    server.shutdown()
    server.server_close()


@pytest.fixture(autouse=True)
def reset_auto_async() -> Any:
    import rrequests

    rrequests.auto_async = False
    yield
    rrequests.auto_async = False
