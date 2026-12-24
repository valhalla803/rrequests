# rrequests

A drop-in replacement for Python's `requests` library rewritten in Rust (`tokio` + `reqwest` + `rustls` + `PyO3`), featuring transparent `auto_async` concurrency, native `async`/`await` support, and non-blocking `sleep`.

## Features

- **Drop-in `requests` API**: `get`, `post`, `put`, `patch`, `delete`, `head`, `options`, `request`, `Session`, `Request`, `PreparedRequest`, `Response`, `Response.raw`, `codes`, `auth` (Basic, Proxy, sync & async Digest, `.netrc`, URL credentials), `cookies`, `exceptions`, `structures`, `hooks`, `adapters`, `certs`, `help`, `utils`, and `pickle` support.
- **Rust-side retries & backoff**: `HTTPAdapter(max_retries=...)` supports integers, `rrequests.Retry`, and `urllib3.util.retry.Retry` with `Retry-After` and exponential backoff executed non-blockingly on Tokio.
- **Transparent `auto_async = True`**: Flip a single flag and existing synchronous `requests` code runs concurrently on Rust's multi-threaded Tokio runtime without rewriting functions to `async def`.
- **Manual `async`/`await`**: Use `AsyncSession`, `aget`/`apost`/... or `await rrequests.get(...)` directly inside `asyncio` coroutines without ever blocking the event loop.
- **Non-blocking `sleep` & GIL release**: All network I/O, JSON decoding, decompression, `chardetng` charset detection, and `rrequests.sleep()` release the Python GIL in sync mode and yield to the `asyncio` event loop in async mode.
- **Pure Rust TLS, HTTP/2 & Streaming**: Built on `reqwest` + `rustls` (zero OpenSSL dependency), connection pooling, gzip/brotli/deflate decompression, multipart uploads, backpressured chunked streaming uploads (`data=generator()`), streaming downloads (`iter_content` / `aiter_content` / `r.raw`), and per-host proxy rules.

## Installation

```bash
pip install rrequests
```

To build from source (requires Rust and `maturin`):

```bash
pip install maturin
maturin develop --release
```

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

# Accessing any attribute resolves the in-flight response (GIL released)
print(r1.status_code, r2.status_code, r3.status_code)  # finishes in ~1s instead of ~3s
```

You can also scope `auto_async` to a block or a single `Session`:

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

### 4. Non-Blocking `sleep` and Concurrency Helpers

- `rrequests.sleep(seconds)`: Yields via Tokio's timer inside `asyncio` (`await rrequests.sleep(1)`) or releases the GIL in sync code so in-flight `auto_async` requests and other threads never stall.
- `rrequests.asleep(seconds)`: Always returns an awaitable Tokio timer future.
- `rrequests.wait(responses, timeout=None)`: Waits for multiple in-flight responses in parallel inside Rust.
- `rrequests.gather(*responses)`: Works both synchronously and with `await` inside `asyncio`.
- `rrequests.set_max_concurrency(limit)`: Bounds maximum concurrent in-flight requests (default `128`).
- `rrequests.spawn(fn, *args)` / `rrequests.map_concurrent(fn, items)`: Offloads blocking Python functions onto background worker threads.

## Development & Testing

```bash
maturin develop --release
pytest -v
python benchmarks/bench.py
```

## License

Apache License 2.0 — see [LICENSE](LICENSE).
