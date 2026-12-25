from __future__ import annotations

import os
import sys
from json import JSONDecodeError as _StdJSONDecodeError
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .models import PreparedRequest, Request, Response

_RESET = "\x1b[0m"
_BOLD = "\x1b[1m"
_BOLD_RED = "\x1b[1;31m"
_BOLD_YELLOW = "\x1b[1;33m"
_BOLD_BLUE = "\x1b[1;34m"
_BOLD_CYAN = "\x1b[1;36m"


def _use_color() -> bool:
    if os.environ.get("NO_COLOR") is not None or os.environ.get("TERM") == "dumb":
        return False
    if os.environ.get("FORCE_COLOR") or os.environ.get("CLICOLOR_FORCE"):
        return True
    return bool(
        (hasattr(sys.stderr, "isatty") and sys.stderr.isatty())
        or (hasattr(sys.stdout, "isatty") and sys.stdout.isatty())
    )


def _format_rustc_diagnostic(
    *,
    code: str,
    cls_name: str,
    message: str,
    method: str | None = None,
    url: str | None = None,
    status_code: int | None = None,
    causes: list[str] | None = None,
    hint: str | None = None,
    snippet: tuple[int, int, str, str] | None = None,
    color: bool | None = None,
) -> str:
    use_color = _use_color() if color is None else color
    c = (lambda style, text: f"{style}{text}{_RESET}") if use_color else (lambda _s, text: text)

    lines = [
        f"{c(_BOLD_RED, f'error[{code}]')}{c(_BOLD, f': {cls_name} — {message}')}"
    ]
    if url:
        loc = f"{method} {url}" if method else url
        lines.append(f"  {c(_BOLD_BLUE, '-->')} {loc}")
    if snippet is not None:
        lineno, colno, line_text, label = snippet
        gutter = str(lineno)
        pad = " " * len(gutter)
        display_line = line_text
        caret_col = max(colno - 1, 0)
        if len(display_line) > 100:
            start = max(caret_col - 40, 0)
            end = min(start + 100, len(display_line))
            prefix = "..." if start > 0 else ""
            suffix = "..." if end < len(display_line) else ""
            display_line = f"{prefix}{display_line[start:end]}{suffix}"
            caret_col = (caret_col - start) + len(prefix)
        bar = c(_BOLD_BLUE, "|")
        lines.append(f"  {pad} {bar}")
        lines.append(f"  {c(_BOLD_BLUE, gutter)} {bar} {display_line}")
        lines.append(f"  {pad} {bar} {' ' * caret_col}{c(_BOLD_RED, f'^ {label}')}")
    if status_code is not None:
        lines.append(f"  {c(_BOLD_YELLOW, '= status:')} {status_code}")
    if causes:
        for i, cause in enumerate(causes):
            tag = "= cause:" if i == 0 else "= caused by:"
            lines.append(f"  {c(_BOLD_YELLOW, tag)} {cause}")
    if hint:
        lines.append(f"  {c(_BOLD_CYAN, '= help:')} {hint}")
    return "\n".join(lines)


class RequestException(IOError):
    """Base exception for all rrequests errors with Rust-style diagnostics."""

    code: str = "E0001"
    kind: str = "request"
    default_hint: str | None = None

    response: Response | None
    request: Request | PreparedRequest | None
    url: str | None
    method: str | None
    status_code: int | None
    causes: list[str]
    hint: str | None
    detail: str

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        response: Response | None = kwargs.pop("response", None)
        self.response = response
        self.request = kwargs.pop("request", None)
        if response is not None and self.request is None and hasattr(response, "request"):
            self.request = response.request

        self.url = kwargs.pop("url", None)
        self.method = kwargs.pop("method", None)
        self.status_code = kwargs.pop("status_code", None)
        self.causes = list(kwargs.pop("causes", ()))
        self.hint = kwargs.pop("hint", self.default_hint)

        if response is not None:
            if self.url is None:
                try:
                    self.url = response.url
                except Exception:
                    pass
            if self.status_code is None:
                try:
                    self.status_code = response.status_code
                except Exception:
                    pass
        if self.request is not None:
            if self.method is None:
                self.method = getattr(self.request, "method", None)
            if self.url is None:
                self.url = getattr(self.request, "url", None)

        self.detail = str(args[0]) if args else self.__class__.__name__
        super().__init__(*args, **kwargs)

    @property
    def is_timeout(self) -> bool:
        return isinstance(self, Timeout)

    @property
    def is_connect(self) -> bool:
        return isinstance(self, ConnectionError)

    @property
    def is_status(self) -> bool:
        return isinstance(self, HTTPError)

    @property
    def is_decode(self) -> bool:
        return isinstance(self, (JSONDecodeError, ContentDecodingError))

    @property
    def is_redirect(self) -> bool:
        return isinstance(self, TooManyRedirects)

    @property
    def is_retryable(self) -> bool:
        if isinstance(self, (Timeout, ConnectionError, ChunkedEncodingError)):
            return not isinstance(self, SSLError)
        if isinstance(self, HTTPError) and self.status_code is not None:
            return self.status_code == 429 or self.status_code >= 500
        return False

    def format_diagnostic(self, *, color: bool | None = None) -> str:
        return _format_rustc_diagnostic(
            code=self.code,
            cls_name=self.__class__.__name__,
            message=self.detail,
            method=self.method,
            url=self.url,
            status_code=self.status_code,
            causes=self.causes,
            hint=self.hint,
            color=color,
        )

    def __str__(self) -> str:
        return self.format_diagnostic()


class InvalidJSONError(RequestException):
    """A JSON error occurred."""

    code = "E0400"
    kind = "invalid_json"


class JSONDecodeError(InvalidJSONError, _StdJSONDecodeError):
    """Failed to decode response text into JSON."""

    code = "E0401"
    kind = "json_decode"
    default_hint = "response body is not valid JSON — inspect r.text or Content-Type"

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        _StdJSONDecodeError.__init__(self, *args)
        InvalidJSONError.__init__(self, *self.args, **kwargs)

    def format_diagnostic(self, *, color: bool | None = None) -> str:
        doc_lines = self.doc.splitlines() if self.doc else []
        snippet = None
        if doc_lines and 1 <= self.lineno <= len(doc_lines):
            snippet = (self.lineno, self.colno, doc_lines[self.lineno - 1], self.msg)
        return _format_rustc_diagnostic(
            code=self.code,
            cls_name=self.__class__.__name__,
            message=f"{self.msg} at line {self.lineno} column {self.colno}",
            method=self.method,
            url=self.url,
            status_code=self.status_code,
            causes=self.causes,
            hint=self.hint,
            snippet=snippet,
            color=color,
        )

    def __str__(self) -> str:
        return self.format_diagnostic()

    def __reduce__(self) -> tuple[Any, ...] | str:
        return _StdJSONDecodeError.__reduce__(self)


class HTTPError(RequestException):
    """An HTTP 4xx or 5xx error occurred."""

    code = "E0301"
    kind = "http_status"

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        super().__init__(*args, **kwargs)
        if self.hint is None and self.status_code is not None:
            if self.status_code in (401, 403):
                self.hint = "check authentication credentials, API key, or permissions"
            elif self.status_code == 404:
                self.hint = "verify the endpoint path or resource identifier"
            elif self.status_code == 429:
                self.hint = "rate limited — respect Retry-After or configure HTTPAdapter(max_retries=...)"
            elif self.status_code >= 500:
                self.hint = "upstream server error — safe to retry with exponential backoff"


class ConnectionError(RequestException):
    """A network connection error occurred."""

    code = "E0101"
    kind = "connection"
    default_hint = "check the hostname, DNS, firewall, or server availability"


class ProxyError(ConnectionError):
    """A proxy connection or configuration error occurred."""

    code = "E0102"
    kind = "proxy"
    default_hint = "verify your proxy URL, credentials, or proxy server status"


class SSLError(ConnectionError):
    """A TLS/SSL verification or handshake error occurred."""

    code = "E0103"
    kind = "ssl"
    default_hint = "verify the server TLS certificate or pass verify='/path/to/ca.pem'"


class Timeout(RequestException):
    """The request timed out (base for ConnectTimeout and ReadTimeout)."""

    code = "E0200"
    kind = "timeout"
    default_hint = "increase the timeout value or retry the request"


class ConnectTimeout(ConnectionError, Timeout):
    """Timed out while establishing a connection to the server."""

    code = "E0201"
    kind = "connect_timeout"
    default_hint = "increase the connect timeout or check network reachability"


class ReadTimeout(Timeout):
    """The server did not send data within the allotted time."""

    code = "E0202"
    kind = "read_timeout"
    default_hint = "increase the read timeout (e.g. timeout=(3.0, 30.0))"


class URLRequired(RequestException):
    """A valid URL is required to make a request."""

    code = "E0506"
    kind = "url_required"
    default_hint = "provide a non-empty URL string"


class TooManyRedirects(RequestException):
    """The request exceeded the configured maximum number of redirects."""

    code = "E0302"
    kind = "too_many_redirects"
    default_hint = "increase session.max_redirects or pass allow_redirects=False"


class MissingSchema(RequestException, ValueError):
    """The URL scheme (e.g. http or https) is missing."""

    code = "E0501"
    kind = "missing_schema"
    default_hint = "prepend 'https://' or 'http://' to the URL"


class InvalidSchema(RequestException, ValueError):
    """The URL scheme is invalid or unsupported."""

    code = "E0502"
    kind = "invalid_schema"
    default_hint = "use a supported URL scheme such as 'http://' or 'https://'"


class InvalidURL(RequestException, ValueError):
    """The URL is malformed."""

    code = "E0503"
    kind = "invalid_url"
    default_hint = "check URL syntax, host, and percent-encoding"


class InvalidHeader(RequestException, ValueError):
    """An HTTP header name or value is invalid."""

    code = "E0505"
    kind = "invalid_header"
    default_hint = "ensure header names are valid ASCII tokens without CR/LF characters"


class InvalidProxyURL(InvalidURL):
    """The proxy URL is malformed."""

    code = "E0504"
    kind = "invalid_proxy_url"
    default_hint = "use a valid proxy URL like 'http://host:port' or 'socks5://host:port'"


class ChunkedEncodingError(RequestException):
    """Invalid chunked transfer encoding received from the server."""

    code = "E0403"
    kind = "chunked_encoding"
    default_hint = "connection dropped mid-stream; consider retrying the request"


class ContentDecodingError(RequestException):
    """Failed to decode compressed response content."""

    code = "E0402"
    kind = "content_decoding"
    default_hint = "server returned a malformed compressed body (gzip/brotli/deflate)"


class StreamConsumedError(RequestException, TypeError):
    """The streaming content for this response was already consumed."""

    code = "E0404"
    kind = "stream_consumed"
    default_hint = "streaming body can only be read once; buffer with r.content if reuse is needed"


class RetryError(RequestException):
    """Maximum retries exceeded."""

    code = "E0303"
    kind = "retry"
    default_hint = "increase Retry(total=...) or inspect the upstream error status"


class UnrewindableBodyError(RequestException):
    """Unable to rewind request body for redirect or retry."""

    code = "E0405"
    kind = "unrewindable_body"
    default_hint = "pass bytes/str instead of a generator when redirects or retries are enabled"


class RequestsWarning(Warning):
    """Base warning for rrequests."""


class FileModeWarning(RequestsWarning, DeprecationWarning):
    """A file was opened in text mode instead of binary mode."""


class RequestsDependencyWarning(RequestsWarning):
    """Optional dependency version mismatch warning."""
