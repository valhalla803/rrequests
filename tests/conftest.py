from __future__ import annotations

import base64
import gzip
import hashlib
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import parse_qs, urlparse

import pytest

_flaky_lock = threading.Lock()
_flaky_counts: dict[str, int] = {}


class _TestHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: Any) -> None:
        return

    def _read_body(self) -> tuple[bytes, bool]:
        if "chunked" in self.headers.get("Transfer-Encoding", "").lower():
            chunks: list[bytes] = []
            while True:
                line = self.rfile.readline().strip()
                if not line:
                    break
                size = int(line.split(b";", 1)[0], 16)
                if size == 0:
                    self.rfile.readline()
                    break
                chunks.append(self.rfile.read(size))
                self.rfile.read(2)  # trailing CRLF
            return b"".join(chunks), True

        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            return self.rfile.read(length), False
        return b"", False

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

    def _echo_payload(self, body: bytes, chunked: bool) -> dict[str, Any]:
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
            "chunked": chunked,
        }

    def _handle(self) -> None:
        parsed = urlparse(self.path)
        path = parsed.path
        body, chunked = self._read_body()

        if path in (
            "/get",
            "/post",
            "/put",
            "/patch",
            "/delete",
            "/head",
            "/options",
            "/echo",
            "/upload-chunked",
        ):
            self._send_json(self._echo_payload(body, chunked))
            return

        if path.startswith("/flaky/"):
            _, _, key, fail_str = path.split("/", 3)
            fail_count = int(fail_str)
            with _flaky_lock:
                seen = _flaky_counts.get(key, 0) + 1
                _flaky_counts[key] = seen
            if seen <= fail_count:
                qs = parse_qs(parsed.query)
                extra = []
                if "retry_after" in qs:
                    extra.append(("Retry-After", qs["retry_after"][0]))
                self._send_json({"attempt": seen, "ok": False}, status=503, extra_headers=extra)
            else:
                self._send_json({"attempt": seen, "ok": True}, status=200)
            return

        if path.startswith("/digest-auth/"):
            _, _, expected_user, expected_pass = path.split("/", 3)
            realm = "rrequests-test"
            nonce = "dcd98b7102dd2f0e8b11d0f600bfb0c093"
            auth_hdr = self.headers.get("Authorization", "")

            if auth_hdr.startswith("Digest "):
                parsed_fields = {
                    k: (v1 or v2)
                    for k, v1, v2 in re.findall(r'(\w+)=(?:"([^"]+)"|([^,\s]+))', auth_hdr)
                }
                ha1 = hashlib.md5(f"{expected_user}:{realm}:{expected_pass}".encode()).hexdigest()
                ha2 = hashlib.md5(f"{self.command}:{self.path}".encode()).hexdigest()
                nc = parsed_fields.get("nc", "")
                cnonce = parsed_fields.get("cnonce", "")
                qop = parsed_fields.get("qop", "auth")
                expected_resp = hashlib.md5(
                    f"{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}".encode()
                ).hexdigest()
                if (
                    parsed_fields.get("username") == expected_user
                    and parsed_fields.get("response") == expected_resp
                ):
                    self._send_json({"authenticated": True, "user": expected_user})
                    return

            challenge = f'Digest realm="{realm}", qop="auth", nonce="{nonce}", algorithm=MD5'
            self._send_json(
                {"authenticated": False},
                status=401,
                extra_headers=[("WWW-Authenticate", challenge)],
            )
            return

        if path == "/encoding/sjis":
            raw = "こんにちは世界、テスト文字列です。".encode("shift_jis")
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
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
