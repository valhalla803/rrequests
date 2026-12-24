<div align="center">

<img src="https://raw.githubusercontent.com/valhalla803/rrequests/main/assets/logo.png" alt="rrequests" width="120" height="120" />

# rrequests

**A drop-in replacement for Python's `requests` library built in Rust — featuring transparent `auto_async`, native `async`/`await`, and non-blocking `sleep`.**

<p>
  <a href="https://github.com/valhalla803/rrequests/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/valhalla803/rrequests/ci.yml?style=for-the-badge&label=CI" alt="CI Status" /></a>
  <a href="https://github.com/valhalla803/rrequests/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-0EA5E9?style=for-the-badge" alt="License: Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/Rust-reqwest%20%2B%20rustls-E86124?style=for-the-badge&logo=rust&logoColor=white" alt="Rust Native" />
  <img src="https://img.shields.io/badge/Python-3.10%E2%80%933.14-1E3A5F?style=for-the-badge&logo=python&logoColor=white" alt="Python 3.10+" />
  <img src="https://img.shields.io/badge/PyO3-0.29-06B6D4?style=for-the-badge" alt="PyO3 0.29" />
</p>

<p>
  <a href="#features">Features</a> &nbsp;•&nbsp;
  <a href="#benchmarks">Benchmarks</a> &nbsp;•&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;•&nbsp;
  <a href="#concurrency-utilities">Concurrency</a> &nbsp;•&nbsp;
  <a href="#architecture">Architecture</a> &nbsp;•&nbsp;
  <a href="#building-from-source">Build</a>
</p>

</div>

---

## Why rrequests?

`rrequests` keeps the familiar, ergonomic API of Python's `requests` while moving HTTP/2 networking, TLS (`rustls`, zero OpenSSL), compression (`gzip`, `brotli`, `deflate`), retries, JSON encoding/decoding (`serde_json`), charset detection (`chardetng`), and streaming into native Rust on a multi-threaded Tokio runtime.

With a single line — `rrequests.auto_async = True` — ordinary synchronous `requests` code runs concurrently in Rust without rewriting functions to `async def`, while full manual `async`/`await` works natively whenever you want explicit control.

## Features

- **Drop-in `requests` compatibility**: `get`, `post`, `put`, `patch`, `delete`, `head`, `options`, `request`, `Session`, `Request`, `PreparedRequest`, `Response`, `Response.raw`, `codes`, `auth` (Basic, Proxy, sync & async Digest, `.netrc`, URL credentials), `cookies` (`RequestsCookieJar`), `exceptions`, `structures`, `hooks`, `adapters`, `certs`, `help`, `utils`, and `pickle`.
- **Transparent `auto_async = True`**: Synchronous request calls return immediately as live handles backed by Tokio futures and resolve transparently on attribute access (`status_code`, `text`, `json()`, etc.) with the Python GIL released.
- **Manual `async` / `await`**: Use `AsyncSession`, `aget`/`apost`/..., or `await rrequests.get(...)` directly inside `asyncio` without blocking the event loop.
- **Non-blocking `sleep` & GIL freedom**: `rrequests.sleep(seconds)` yields via Tokio's timer inside `asyncio` (`await rrequests.sleep(1)`) and releases the GIL in sync code so in-flight requests and other threads never stall.
- **Rust-side retries & streaming**: `HTTPAdapter(max_retries=...)` supports `int`, `rrequests.Retry`, and `urllib3.util.retry.Retry` (with `Retry-After` and exponential backoff in Tokio), alongside backpressured chunked streaming uploads (`data=generator()`) and streaming downloads (`iter_content`, `aiter_content`, `r.raw`).

## Benchmarks

Measured locally via `python benchmarks/bench.py` (`Linux x86_64`, `Python 3.12.16`, `rrequests 0.1.0` release build, `requests 2.34.2`, `urllib3 2.8.1`, `httpx 0.29.0`, `aiohttp 3.14.5`) against a local multithreaded HTTP/1.1 keep-alive server with `TCP_NODELAY`.

### 1. Sequential Throughput (500 JSON GET)

| Client | Total Time | Throughput | vs `requests` |
| :--- | ---: | ---: | ---: |
| **`rrequests.Session`** | **270.7 ms** | **1,847 req/s** | **2.26x faster** |
| `urllib3.PoolManager` | 341.5 ms | 1,464 req/s | 1.79x faster |
| `httpx.Client` | 519.3 ms | 963 req/s | 1.18x faster |
| `requests.Session` | 612.9 ms | 816 req/s | 1.00x (baseline) |

### 2. Concurrent Burst (300 JSON GET)

| Client | Total Time | Throughput | vs `requests` |
| :--- | ---: | ---: | ---: |
| **`rrequests.Session(auto_async=True)`** | **207.4 ms** | **1,447 req/s** | **2.01x faster** |
| `aiohttp.ClientSession` | 249.9 ms | 1,200 req/s | 1.67x faster |
| **`rrequests.AsyncSession`** | **270.4 ms** | **1,109 req/s** | **1.54x faster** |
| `requests.Session` (sync) | 417.5 ms | 718 req/s | 1.00x (baseline) |
| `httpx.AsyncClient` | 4,290.8 ms | 70 req/s | 0.10x |

### 3. Real-World I/O Latency (60 × 50 ms API Requests)

| Client | Total Time | vs `requests` |
| :--- | ---: | ---: |
| **`rrequests.Session(auto_async=True)`** (sync code, concurrent Rust) | **88.1 ms** | **35.95x faster** |
| **`rrequests.AsyncSession`** (manual `async`/`await`) | **97.7 ms** | **32.42x faster** |
| `aiohttp.ClientSession` | 135.3 ms | 23.42x faster |
| `httpx.AsyncClient` | 292.5 ms | 10.83x faster |
| `requests.Session` (sync) | 3,168.7 ms | 1.00x (baseline) |

> Run `python benchmarks/bench.py` after `maturin develop --release` to reproduce on your machine.

## Quick Start

### 1. Drop-in Synchronous Replacement

```python
import rrequests as requests

r = requests.get("https://httpbin.org/get", params={"q": "rust"})
print(r.status_code, r.json())
```

### 2. Transparent `auto_async` (Sync Code, Concurrent Execution)

```python
import rrequests as requests

requests.auto_async = True

# All three requests launch immediately in parallel on Rust's Tokio runtime
r1 = requests.get("https://httpbin.org/delay/1")
r2 = requests.get("https://httpbin.org/delay/1")
r3 = requests.get("https://httpbin.org/delay/1")

# Accessing any attribute resolves the response (GIL released while waiting)
print(r1.status_code, r2.status_code, r3.status_code)  # ~1s total instead of ~3s
```

You can also scope `auto_async` to a context block or a single `Session`:

```python
with requests.auto_async_mode():
    responses = [requests.get(url) for url in urls]
    payloads = [r.json() for r in responses]
```

### 3. Manual `async` / `await`

```python
import asyncio
import rrequests

async def main():
    async with rrequests.AsyncSession() as s:
        r1 = s.get("https://httpbin.org/delay/1")
        r2 = s.get("https://httpbin.org/delay/1")
        res1, res2 = await rrequests.gather(r1, r2)
        print(res1.status_code, res2.status_code)

        # Non-blocking Tokio sleep (does not freeze the event loop)
        await rrequests.sleep(0.5)

        # Async streaming
        async with await s.get("https://httpbin.org/stream/5", stream=True) as stream:
            async for line in stream.aiter_lines(decode_unicode=True):
                print(line)

asyncio.run(main())
```

### 4. Retries, Streaming Uploads & `Response.raw`

```python
import shutil
import rrequests
from rrequests.adapters import HTTPAdapter, Retry

with rrequests.Session() as s:
    retry = Retry(total=3, status_forcelist=[429, 502, 503], backoff_factor=0.2)
    s.mount("https://", HTTPAdapter(max_retries=retry))

    # Chunked streaming upload from a generator (constant memory)
    def chunks():
        yield b"part-1-"
        yield b"part-2"

    r = s.post("https://httpbin.org/post", data=chunks())

    # Stream download directly to disk via r.raw
    with s.get("https://httpbin.org/bytes/65536", stream=True) as dl:
        with open("out.bin", "wb") as f:
            shutil.copyfileobj(dl.raw, f)
```

## Concurrency Utilities

| Function | Behavior |
| :--- | :--- |
| `rrequests.auto_async = True` | Enables transparent parallel execution for synchronous request calls. |
| `rrequests.auto_async_mode(True)` | Context manager to temporarily toggle `auto_async`. |
| `rrequests.sleep(seconds)` | Yields via Tokio inside `asyncio` (`await rrequests.sleep(1)`), or sleeps releasing the GIL in sync code. |
| `rrequests.asleep(seconds)` | Always returns an awaitable Tokio timer future. |
| `rrequests.wait(responses, timeout=None)` | Waits for multiple in-flight responses concurrently in Rust. |
| `rrequests.gather(*responses)` | Works both synchronously and with `await` inside `asyncio`. |
| `rrequests.set_max_concurrency(limit)` | Caps maximum concurrent in-flight requests (default `128`). |
| `rrequests.spawn(fn, *args)` / `map_concurrent(fn, items)` | Offloads blocking Python callables onto background worker threads. |

## Architecture

`rrequests` is **~85% Rust / ~15% Python**: the entire HTTP core, models, session engine, adapters, structures, auth, cookies, status codes, JSON, and Tokio runtime live in native Rust, with only a minimal Python compatibility layer on top.

```text
rrequests/
├── assets/logo.png           # Project emblem
├── src/                      # Native Rust PyO3 extension (rrequests._core)
│   ├── session.rs            # Native Session, AsyncSession, atomic auto_async flag, top-level api_request
│   ├── models.rs             # Native Request, PreparedRequest, and lazy Response
│   ├── client.rs             # Pooled reqwest/rustls HTTP/2 engine, redirects, retries, chunked uploads
│   ├── fast_path.rs          # Single-call Rust request builder bypassing Request/PreparedRequest
│   ├── response.rs           # NativeResponse (sync, auto_async watch slot, asyncio, chardetng, streaming)
│   ├── adapters.rs           # Native Retry, BaseAdapter, and HTTPAdapter
│   ├── status_codes.rs       # Native LookupDict and HTTP status code registry
│   ├── structures.rs         # Native Rust CaseInsensitiveDict
│   ├── cookies.rs            # Native RFC 6265 Set-Cookie parser & Cookie header matcher
│   ├── auth.rs               # Native AuthBase, HTTPBasicAuth, HTTPProxyAuth, and Digest hash builders
│   ├── utils.rs              # Native header/URL/proxy/CIDR/timeout/settings utilities
│   ├── runtime.rs            # Multi-threaded Tokio runtime, concurrency semaphore, asyncio Future bridge
│   ├── json.rs               # GIL-free Rust serde_json encoder/decoder
│   ├── sleep.rs              # GIL-free sync sleep and non-blocking Tokio asyncio sleep
│   ├── request.rs            # RequestSpec, URL validation, RetryPolicy
│   └── errors.rs             # Exact mapping to rrequests.exceptions.*
├── python/rrequests/         # Minimal Python bindings, async generators, cookie jar, and type stubs
├── tests/                    # Automated test suite (sync, auto_async, asyncio, parity, regressions)
├── benchmarks/bench.py       # Reproducible rrequests vs requests/urllib3/httpx/aiohttp benchmarks
└── .github/workflows/ci.yml  # Automated test and multi-platform 32/64-bit wheel builds
```

## Building from Source

Requires Rust (stable), Python `>= 3.10`, and `maturin`:

```bash
git clone https://github.com/valhalla803/rrequests.git
cd rrequests
python3 -m venv .venv
source .venv/bin/activate
pip install maturin pytest pytest-asyncio requests
maturin develop --release
pytest -v
python benchmarks/bench.py
```

## License

Apache License 2.0 — see [LICENSE](LICENSE).
