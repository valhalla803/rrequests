<div align="center">

<img src="https://raw.githubusercontent.com/valhalla803/rrequests/main/assets/logo.png" alt="rrequests" width="120" height="120" />

# rrequests

**A drop-in replacement for Python's `requests` library built in Rust — featuring transparent `auto_async`, native `async`/`await`, zero-copy JSON, and non-blocking `sleep`.**

<p>
  <a href="https://github.com/valhalla803/rrequests/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/valhalla803/rrequests/ci.yml?style=for-the-badge&label=CI" alt="CI Status" /></a>
  <a href="https://github.com/valhalla803/rrequests/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-0EA5E9?style=for-the-badge" alt="License: Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/Rust-86%25%20Core-E86124?style=for-the-badge&logo=rust&logoColor=white" alt="86% Rust Core" />
  <img src="https://img.shields.io/badge/Python-3.9%E2%80%933.14-1E3A5F?style=for-the-badge&logo=python&logoColor=white" alt="Python 3.9+" />
  <img src="https://img.shields.io/badge/PyO3-0.29-06B6D4?style=for-the-badge" alt="PyO3 0.29" />
</p>

<p>
  <a href="#the-idea">The Idea</a> &nbsp;•&nbsp;
  <a href="#features">Features</a> &nbsp;•&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;•&nbsp;
  <a href="#installation">Installation</a> &nbsp;•&nbsp;
  <a href="#usage-guide">Usage Guide</a> &nbsp;•&nbsp;
  <a href="#how-auto_async-works">How It Works</a> &nbsp;•&nbsp;
  <a href="#architecture">Architecture</a>
</p>

</div>

---

## The Idea

Python's `requests` library set the gold standard for developer ergonomics, but its pure-Python + `urllib3` stack carries two major limitations:

1. **High per-request Python overhead**: Preparing headers, cookies, URLs, proxies, and parsing JSON all happen in Python under the GIL.
2. **The Sync vs. Async split**: Getting true concurrency normally forces you to abandon `requests` and rewrite your entire codebase with `async def`, `await`, and a different library (`aiohttp` or `httpx`).

**`rrequests` solves both at once.**

- **~86% Native Rust Core**: Sessions, connection pooling, HTTP/2, TLS (`rustls` — zero OpenSSL dependency), compression (`gzip`, `brotli`, `deflate`), redirects, retries, cookie parsing, Basic/Digest auth, header structures (`CaseInsensitiveDict`), charset detection (`chardetng`), and **zero-copy streaming JSON** all execute in compiled Rust on a multi-threaded Tokio runtime.
- **Transparent `auto_async = True`**: Flip a single flag and existing synchronous `requests` code immediately runs in parallel on Rust's Tokio runtime — no `async def` rewrite required.
- **First-class manual `async`/`await`**: When you *are* inside `asyncio`, `AsyncSession`, `aget`/`apost`/..., and `await rrequests.get(...)` bridge directly to Tokio futures without blocking the event loop.
- **Nothing stalls the thread**: Both I/O and `rrequests.sleep()` release the Python GIL in sync mode and yield via Tokio timers inside `asyncio`.

---

## Features

| Capability | Details |
| :--- | :--- |
| **Drop-in `requests` API** | `get`, `post`, `put`, `patch`, `delete`, `head`, `options`, `request`, `Session`, `Request`, `PreparedRequest`, `Response`, `Response.raw`, `codes`, `hooks`, `structures`, `exceptions`, `utils`, `certs`, `help`, `packages`, and `pickle`. |
| **Transparent `auto_async`** | Set `rrequests.auto_async = True` (globally, per `Session`, or via `with rrequests.auto_async_mode():`) to execute sync calls concurrently in Rust. |
| **Native `async` / `await`** | `AsyncSession`, `arequest`/`aget`/`apost`/`aput`/`apatch`/`adelete`/`ahead`/`aoptions`, `aread()`, `atext()`, `ajson()`, `aiter_content()`, `aiter_lines()`. |
| **Zero-Copy Rust JSON** | Serializes Python objects directly into UTF-8 JSON bytes using `itoa` & `ryu` and deserializes directly into Python objects via `serde::de::DeserializeSeed` with zero intermediate DOM allocation. |
| **Cached `HeaderMap` & Fat LTO** | Pre-parsed `http::HeaderMap` cached inside `CaseInsensitiveDict`, lock-free `default_client` fast path, direct Rust dispatch on `Session` shortcuts, and full `lto = "fat"` release builds. |
| **Non-Blocking `sleep`** | `rrequests.sleep(s)` yields via Tokio inside `asyncio` (`await rrequests.sleep(1)`) and releases the GIL in sync code so background tasks never freeze. |
| **Modern HTTP & TLS** | Pooled HTTP/1.1 & HTTP/2 via `reqwest` + `hyper`, `rustls` TLS (no OpenSSL), `TCP_NODELAY`, automatic `gzip`/`brotli`/`deflate` decompression. |
| **Rust-Side Retries** | `HTTPAdapter(max_retries=...)` accepts `int`, `rrequests.Retry`, or `urllib3.util.retry.Retry` with exponential backoff and `Retry-After` executed in Tokio. |
| **Streaming Uploads & Downloads** | Backpressured chunked uploads (`data=generator()`), streaming downloads (`iter_content`, `iter_lines`, `aiter_content`, `aiter_lines`), and file-like `r.raw` (`shutil.copyfileobj`). |
| **Zero-Copy Streaming Downloads** | `rrequests.download(url, path, resume=True)` and `s.adownload(...)` stream directly from socket to disk in Rust (`tokio::fs::BufWriter`) with Range/206 resume and zero Python RAM overhead. |
| **Native Rust Batch Execution** | `s.get_many(urls, concurrency=64)` and `await s.aget_many(urls)` run entire URL batches concurrently on Tokio with a single GIL release, preserving order. |
| **Built-in HTTP Cache (`cache_ttl` + `ETag`)** | Opt-in in-memory Rust cache (`Session(cache_ttl=60)`) with automatic `If-None-Match` / `If-Modified-Since` `304 Not Modified` revalidation, `r.from_cache`, and `s.clear_cache()`. |
| **Full Auth & Proxy Support** | Basic, Proxy, sync & async Digest (MD5/SHA-1/SHA-256/SHA-512), `.netrc`, URL-embedded credentials, per-host proxies (`http://host`), SOCKS5, and CIDR `no_proxy` matching. |
| **Cross-Platform Wheels** | Automated CI builds for Python `3.9–3.14` (`abi3`) across 16+ targets: Linux (`x86_64`, `i686`, `aarch64`, `armv7`), musllinux, Windows (`x64`, `x86`, `aarch64`), macOS (`x86_64`, `aarch64`), and Android (Termux & Pydroid 3, 32-bit & 64-bit). |

---

## Benchmarks

Measured locally via `python benchmarks/bench.py` (`Linux x86_64`, `Python 3.12.16`, `rrequests 0.1.0` Fat-LTO release build, `requests 2.34.2`, `urllib3 2.8.1`, `httpx 0.29.0`, `aiohttp 3.14.5`) against the bundled Rust Tokio HTTP/1.1 keep-alive benchmark server (`benchmarks/server`, `TCP_NODELAY`, zero Python GIL overhead).

### 1. Sequential Throughput (500 JSON GET)

| Client | Total Time | Throughput | vs `requests` |
| :--- | ---: | ---: | ---: |
| **`rrequests.Session(cache_ttl=60)`** | **17.6 ms** | **28,353 req/s** | **31.72x faster** |
| **`rrequests.Session`** | **160.3 ms** | **3,119 req/s** | **3.49x faster** |
| `urllib3.PoolManager` | 260.4 ms | 1,920 req/s | 2.15x faster |
| `httpx.Client` | 404.0 ms | 1,238 req/s | 1.38x faster |
| `requests.Session` | 559.4 ms | 894 req/s | 1.00x (baseline) |

### 2. Concurrent Burst (300 JSON GET)

| Client | Total Time | Throughput | vs `requests` |
| :--- | ---: | ---: | ---: |
| **`rrequests.AsyncSession` (`gather`)** | **19.0 ms** | **15,802 req/s** | **16.22x faster** |
| **`rrequests.Session.get_many()`** | **37.9 ms** | **7,907 req/s** | **8.12x faster** |
| **`rrequests.Session(auto_async=True)`** | **56.2 ms** | **5,337 req/s** | **5.48x faster** |
| `aiohttp.ClientSession` | 135.3 ms | 2,217 req/s | 2.28x faster |
| `requests.Session` (sync) | 308.0 ms | 974 req/s | 1.00x (baseline) |
| `httpx.AsyncClient` | 3,576.8 ms | 84 req/s | 0.09x |

### 3. Real-World I/O Latency (60 × 50 ms API Requests)

| Client | Total Time | vs `requests` |
| :--- | ---: | ---: |
| **`rrequests.AsyncSession`** (manual `async`/`await`) | **57.7 ms** | **55.83x faster** |
| **`rrequests.Session(auto_async=True)`** (sync code, concurrent Rust) | **58.2 ms** | **55.35x faster** |
| **`rrequests.Session.get_many()`** (native Rust batch) | **61.8 ms** | **52.13x faster** |
| `aiohttp.ClientSession` | 84.6 ms | 38.04x faster |
| `httpx.AsyncClient` | 228.7 ms | 14.08x faster |
| `requests.Session` (sync) | 3,219.1 ms | 1.00x (baseline) |

### 4. Large JSON Round-Trip (100 × ~35 KB POST + JSON Parse)

| Client | Total Time | vs `requests` |
| :--- | ---: | ---: |
| **`rrequests.Session` (sync)** | **142.9 ms** | **1.85x faster** |
| **`rrequests.Session(auto_async=True)`** | **143.1 ms** | **1.85x faster** |
| `urllib3.PoolManager` | 204.6 ms | 1.30x faster |
| `httpx.Client` (sync) | 252.7 ms | 1.05x faster |
| `requests.Session` (sync) | 264.9 ms | 1.00x (baseline) |
| `aiohttp.ClientSession` (concurrent) | 282.2 ms | 0.94x |

> Run `python benchmarks/bench.py` after `maturin develop --release` to reproduce on your machine (automatically builds and starts `benchmarks/server`).

---

## Installation

### Universal Prebuilt Wheel Install (All OS, Termux & Pydroid 3)

`pip` automatically detects your OS, CPU architecture (32-bit or 64-bit), and Python version (`3.9–3.14`) from [GitHub Releases](https://github.com/valhalla803/rrequests/releases):

```bash
pip install --no-index --find-links https://github.com/valhalla803/rrequests/releases/expanded_assets/v0.1.0 rrequests
```

### Building from Source

Requires Rust (stable), Python `>= 3.9`, and `maturin`:

```bash
git clone https://github.com/valhalla803/rrequests.git
cd rrequests
python3 -m venv .venv
source .venv/bin/activate
pip install maturin pytest pytest-asyncio requests aiohttp httpx
maturin develop --release
pytest -v
python benchmarks/bench.py
```

---

## Usage Guide

### 1. Drop-in Replacement & Direct JSON Dot-Access

Change one import line — existing code works unchanged, and you can also read JSON fields directly with dot or bracket access:

```python
import rrequests as requests

r = requests.get("https://api.example.com/mangas", params={"page": 0})
r.raise_for_status()

# Classic requests style works identically
print(r.json()["page"])

# Or access JSON keys directly (nested objects and lists supported)
print(r.page)
print(r.items[0].title)

# If a JSON key collides with a Response attribute (e.g. "url"), use r["url"] or r.j.url
print(r.url)      # HTTP request URL
print(r["url"])   # JSON "url" field
print(r.j.url)    # JSON "url" field via dot-access
```

### 2. Transparent `auto_async` (Sync Code, Concurrent Execution)

Enable `auto_async` to fire requests immediately on Rust's Tokio runtime without changing your functions to `async def`:

```python
import rrequests as requests

requests.auto_async = True

# All 3 requests start immediately in parallel on Rust's Tokio worker threads
r1 = requests.get("https://httpbin.org/delay/1")
r2 = requests.get("https://httpbin.org/delay/1")
r3 = requests.get("https://httpbin.org/delay/1")

# Accessing any attribute transparently resolves the response (GIL released)
print(r1.status_code, r2.status_code, r3.status_code)  # ~1s total instead of ~3s
```

You can also scope `auto_async` to a context block or a single `Session`:

```python
with requests.auto_async_mode(True):
    responses = [requests.get(url) for url in urls]
    payloads = [r.json() for r in responses]

# Or per-session:
with requests.Session(auto_async=True) as s:
    resps = [s.get(url) for url in urls]
    requests.wait(resps)
```

### 3. Manual `async` / `await` (`AsyncSession` & `aget`/`apost`)

```python
import asyncio
import rrequests

async def main():
    async with rrequests.AsyncSession() as s:
        r1, r2 = await rrequests.gather(
            s.get("https://httpbin.org/delay/1"),
            s.post("https://httpbin.org/post", json={"engine": "rust"}),
        )
        print(r1.status_code, await r2.ajson())

        # Non-blocking async streaming
        async with s.get("https://httpbin.org/stream-bytes/32768", stream=True) as resp:
            async for chunk in resp.aiter_content(chunk_size=4096):
                process(chunk)

asyncio.run(main())
```

### 4. Non-Blocking `sleep` & Concurrency Controls

```python
import rrequests

# Cap maximum concurrent in-flight requests globally (default: 128)
rrequests.set_max_concurrency(32)

# Sync mode: releases the Python GIL while sleeping so in-flight requests progress
rrequests.auto_async = True
r = rrequests.get("https://httpbin.org/delay/1")
rrequests.sleep(1)  # Request finishes in Rust during this sleep (~1s total)
print(r.status_code)

# Async mode: yields via Tokio's timer without blocking the event loop
# await rrequests.sleep(1)
```

### 5. Retries, Auth, Streaming Uploads & `Response.raw`

```python
import shutil
import rrequests
from rrequests.adapters import HTTPAdapter, Retry
from rrequests.auth import HTTPDigestAuth

with rrequests.Session() as s:
    # Rust-side retries with exponential backoff & Retry-After
    retry = Retry(total=3, status_forcelist=[429, 502, 503], backoff_factor=0.2)
    s.mount("https://", HTTPAdapter(max_retries=retry))

    # Digest auth (works in sync, auto_async, and AsyncSession)
    r = s.get("https://httpbin.org/digest-auth/auth/user/pass", auth=HTTPDigestAuth("user", "pass"))

    # Backpressured chunked streaming upload
    def chunks():
        yield b"chunk-1-"
        yield b"chunk-2"
    s.post("https://httpbin.org/post", data=chunks())

    # Stream download directly to disk via r.raw
    with s.get("https://httpbin.org/bytes/65536", stream=True) as dl:
        with open("out.bin", "wb") as f:
            shutil.copyfileobj(dl.raw, f)
```

### 6. Zero-Copy Downloads, Native Batch (`get_many`) & HTTP Cache

```python
import rrequests

# 1. Zero-copy file download directly in Rust (supports resume=True and progress callback)
res = rrequests.download(
    "https://example.com/archive.zip",
    "archive.zip",
    resume=True,
    on_progress=lambda written, total: print(f"{written}/{total}"),
)
print(res.bytes_written, res.resumed)

# 2. Native Rust batch execution (single GIL release, preserves URL order)
urls = [f"https://httpbin.org/get?i={i}" for i in range(50)]
responses = rrequests.get_many(urls, concurrency=32, return_exceptions=True)

# 3. Built-in HTTP cache with TTL + automatic ETag / Last-Modified 304 revalidation
with rrequests.Session(cache_ttl=60.0) as s:
    r1 = s.get("https://httpbin.org/etag/v1")   # r1.from_cache == False
    r2 = s.get("https://httpbin.org/etag/v1")   # r2.from_cache == True (~17 ms / 500 req)
    s.clear_cache()
```

### 7. Rust-Style `Result` (`Ok` / `Err`) & `rustc`-Style Diagnostics

Handle errors without `try/except` using native Rust `Ok`/`Err` types, `match`/`case`, `error_for_status()`, and `try_json()`:

```python
import rrequests
from rrequests import Ok, Err

match rrequests.try_get("https://httpbin.org/status/404", raise_for_status=True):
    case Ok(resp):
        print(resp.try_json().unwrap_or({}))
    case Err(err):
        print(err)              # rustc-style diagnostic with E0301 code, URL, status, and help hint
        print(err.code, err.kind, err.is_retryable)

# Chain Rust combinators
data = (
    rrequests.try_get("https://httpbin.org/get")
    .and_then(lambda r: r.error_for_status())
    .and_then(lambda r: r.try_json())
    .unwrap_or({})
)
```

---

## How `auto_async` Works

When `auto_async` is enabled:

1. Calling `s.get(url)` builds the request spec in Rust and spawns the HTTP task onto a global multi-threaded Tokio runtime, bounded by a lock-free semaphore (`set_max_concurrency`).
2. It returns a native Rust `Response` handle immediately (in microseconds), holding a lock-free `OnceLock + Notify` response slot.
3. While Python continues launching more requests or running CPU work, Tokio executes all network I/O, TLS handshakes, redirects, retries, and decompression concurrently on background Rust threads.
4. The first time your code reads `r.status_code`, `r.json()`, `r.text`, `r.headers`, or calls `rrequests.wait(resps)`, Rust releases the Python GIL and waits on the notification slot until the response arrives.
5. Inside `asyncio`, `await rrequests.gather(*resps)` resolves the entire batch via a single Tokio task and a single `asyncio.Future`.

---

## Concurrency Utilities Reference

| Function | Behavior |
| :--- | :--- |
| `rrequests.auto_async = True` | Toggles global `auto_async` via a lock-free Rust `AtomicBool`. |
| `rrequests.auto_async_mode(True)` | Context manager to temporarily toggle `auto_async`. |
| `rrequests.sleep(seconds)` | Yields via Tokio inside `asyncio` (`await rrequests.sleep(1)`), or sleeps releasing the GIL in sync code. |
| `rrequests.asleep(seconds)` | Always returns an awaitable Tokio timer future. |
| `rrequests.wait(responses, timeout=None)` | Waits for multiple in-flight responses concurrently in Rust with the GIL released. |
| `rrequests.gather(*responses)` | Works both synchronously and with `await` inside `asyncio`. |
| `rrequests.set_max_concurrency(limit)` | Caps maximum concurrent in-flight requests (default `128`). |
| `rrequests.spawn(fn, *args)` / `map_concurrent(fn, items)` | Offloads blocking Python callables onto background worker threads. |

---

## Architecture

`rrequests` is **~86% Rust / ~14% Python**: the entire HTTP core, models, session engine, adapters, structures, auth, cookies, status codes, JSON, and Tokio runtime live in native Rust, with only a minimal Python compatibility layer on top.

```text
rrequests/
├── assets/logo.png           # Project emblem
├── src/                      # Native Rust PyO3 extension (rrequests._core)
│   ├── session.rs            # Native Session, AsyncSession, atomic auto_async flag, top-level api_request
│   ├── models.rs             # Native Request, PreparedRequest, and lazy Response
│   ├── client.rs             # Pooled reqwest/rustls HTTP/2 engine, redirects, retries, chunked uploads
│   ├── fast_path.rs          # Single-call Rust request builder bypassing Request/PreparedRequest
│   ├── response.rs           # NativeResponse (sync, auto_async watch slot, asyncio, chardetng, streaming)
│   ├── json.rs               # Zero-copy streaming JSON serializer & DeserializeSeed parser
│   ├── adapters.rs           # Native Retry, BaseAdapter, and HTTPAdapter
│   ├── status_codes.rs       # Native LookupDict and HTTP status code registry
│   ├── structures.rs         # Native Rust CaseInsensitiveDict
│   ├── cookies.rs            # Native RFC 6265 Set-Cookie parser & Cookie header matcher
│   ├── auth.rs               # Native AuthBase, HTTPBasicAuth, HTTPProxyAuth, and Digest hash builders
│   ├── utils.rs              # Native header/URL/proxy/CIDR/timeout/settings utilities
│   ├── runtime.rs            # Multi-threaded Tokio runtime, concurrency semaphore, asyncio Future bridge
│   ├── sleep.rs              # GIL-free sync sleep and non-blocking Tokio asyncio sleep
│   ├── request.rs            # RequestSpec, URL validation, RetryPolicy
│   └── errors.rs             # Exact mapping to rrequests.exceptions.*
├── python/rrequests/         # Minimal Python bindings, async generators, cookie jar, and type stubs
├── tests/                    # Automated test suite (sync, auto_async, asyncio, parity, regressions)
├── benchmarks/bench.py       # Reproducible rrequests vs requests/urllib3/httpx/aiohttp benchmarks
└── .github/workflows/        # Automated multi-platform 32/64-bit wheel builds & releases
```

---

## License

Apache License 2.0 — see [LICENSE](LICENSE).
