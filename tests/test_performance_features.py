from __future__ import annotations

import asyncio
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

import rrequests


class _FeatureHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    hits = 0
    etag_hits = 0
    file_data = b"0123456789abcdef" * 4096  # 64 KiB

    def log_message(self, format: str, *args: Any) -> None:
        return

    def do_GET(self) -> None:
        cls = type(self)
        if self.path.startswith("/item/"):
            item_id = self.path.split("/")[-1]
            payload = json.dumps({"id": item_id}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return

        if self.path == "/cached":
            cls.hits += 1
            payload = json.dumps({"hits": cls.hits}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return

        if self.path == "/etag":
            cls.etag_hits += 1
            if self.headers.get("If-None-Match") == '"v1"':
                self.send_response(304)
                self.send_header("ETag", '"v1"')
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            payload = json.dumps({"version": 1, "hits": cls.etag_hits}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("ETag", '"v1"')
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return

        if self.path == "/file.bin":
            data = cls.file_data
            range_hdr = self.headers.get("Range")
            if range_hdr and range_hdr.startswith("bytes="):
                start = int(range_hdr[6:].split("-")[0])
                if start >= len(data):
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{len(data)}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                chunk = data[start:]
                self.send_response(206)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Range", f"bytes {start}-{len(data) - 1}/{len(data)}")
                self.send_header("Content-Length", str(len(chunk)))
                self.end_headers()
                self.wfile.write(chunk)
                return

            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return

        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length > 0 else b"{}"
        type(self).hits += 1
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@pytest.fixture()
def feature_server() -> str:
    _FeatureHandler.hits = 0
    _FeatureHandler.etag_hits = 0
    server = ThreadingHTTPServer(("127.0.0.1", 0), _FeatureHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{port}"
    finally:
        server.shutdown()
        server.server_close()


def test_download_and_resume(feature_server: str, tmp_path: Path) -> None:
    target = tmp_path / "out.bin"
    progress_events: list[tuple[int, int | None]] = []

    res = rrequests.download(
        f"{feature_server}/file.bin",
        target,
        on_progress=lambda written, total: progress_events.append((written, total)),
    )
    assert res.status_code == 200
    assert res.resumed is False
    assert res.bytes_written == len(_FeatureHandler.file_data)
    assert res.total_bytes == len(_FeatureHandler.file_data)
    assert target.read_bytes() == _FeatureHandler.file_data
    assert progress_events and progress_events[-1][0] == len(_FeatureHandler.file_data)

    # Partial file resume (206 Partial Content)
    partial = tmp_path / "partial.bin"
    half = len(_FeatureHandler.file_data) // 2
    partial.write_bytes(_FeatureHandler.file_data[:half])

    res2 = rrequests.download(f"{feature_server}/file.bin", partial, resume=True)
    assert res2.status_code == 206
    assert res2.resumed is True
    assert res2.bytes_written == len(_FeatureHandler.file_data)
    assert partial.read_bytes() == _FeatureHandler.file_data

    # Already complete resume (416 Range Not Satisfiable)
    res3 = rrequests.download(f"{feature_server}/file.bin", partial, resume=True)
    assert res3.status_code == 416
    assert res3.resumed is True
    assert res3.bytes_written == len(_FeatureHandler.file_data)


def test_adownload(feature_server: str, tmp_path: Path) -> None:
    target = tmp_path / "async_out.bin"

    async def _run() -> rrequests.DownloadResult:
        async with rrequests.AsyncSession() as s:
            return await s.adownload(f"{feature_server}/file.bin", target)

    res = asyncio.run(_run())
    assert res.status_code == 200
    assert res.bytes_written == len(_FeatureHandler.file_data)
    assert target.read_bytes() == _FeatureHandler.file_data


def test_get_many_and_aget_many(feature_server: str) -> None:
    urls = [f"{feature_server}/item/{i}" for i in range(25)]

    resps = rrequests.get_many(urls, concurrency=8)
    assert len(resps) == 25
    assert [r.json()["id"] for r in resps] == [str(i) for i in range(25)]

    # return_exceptions=True preserves valid responses alongside errors
    mixed = [urls[0], "http://127.0.0.1:1/unreachable", urls[1]]
    with rrequests.Session() as s:
        out = s.get_many(mixed, return_exceptions=True, timeout=0.5)
    assert out[0].status_code == 200
    assert isinstance(out[1], Exception)
    assert out[2].status_code == 200

    async def _run() -> list[str]:
        async with rrequests.AsyncSession() as s:
            aresps = await s.aget_many(urls, concurrency=10)
            return [r.json()["id"] for r in aresps]

    assert asyncio.run(_run()) == [str(i) for i in range(25)]


def test_http_cache_ttl_and_etag(feature_server: str) -> None:
    with rrequests.Session(cache_ttl=30.0) as s:
        r1 = s.get(f"{feature_server}/cached")
        assert r1.from_cache is False
        assert r1.json()["hits"] == 1

        r2 = s.get(f"{feature_server}/cached")
        assert r2.from_cache is True
        assert r2.json()["hits"] == 1
        assert _FeatureHandler.hits == 1

        # POST is never cached
        p1 = s.post(f"{feature_server}/cached", json={"a": 1})
        assert p1.from_cache is False
        assert _FeatureHandler.hits == 2

        # Clearing cache forces fresh fetch
        s.clear_cache()
        r3 = s.get(f"{feature_server}/cached")
        assert r3.from_cache is False
        assert r3.json()["hits"] == 3

    # ETag 304 revalidation after TTL expires
    with rrequests.Session(cache_ttl=0.05) as s:
        e1 = s.get(f"{feature_server}/etag")
        assert e1.from_cache is False
        assert e1.json() == {"version": 1, "hits": 1}

        time.sleep(0.08)
        e2 = s.get(f"{feature_server}/etag")
        assert e2.from_cache is True
        assert e2.json() == {"version": 1, "hits": 1}
        assert _FeatureHandler.etag_hits == 2  # server saw If-None-Match and returned 304
