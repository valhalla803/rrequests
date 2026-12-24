from __future__ import annotations

from json import JSONDecodeError as _StdJSONDecodeError
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .models import PreparedRequest, Request, Response


class RequestException(IOError):
    """Base exception for all rrequests errors."""

    response: Response | None
    request: Request | PreparedRequest | None

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        response: Response | None = kwargs.pop("response", None)
        self.response = response
        self.request = kwargs.pop("request", None)
        if response is not None and self.request is None and hasattr(response, "request"):
            self.request = response.request
        super().__init__(*args, **kwargs)


class InvalidJSONError(RequestException):
    """A JSON error occurred."""


class JSONDecodeError(InvalidJSONError, _StdJSONDecodeError):
    """Failed to decode response text into JSON."""

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        _StdJSONDecodeError.__init__(self, *args)
        InvalidJSONError.__init__(self, *self.args, **kwargs)

    def __reduce__(self) -> tuple[Any, ...] | str:
        return _StdJSONDecodeError.__reduce__(self)


class HTTPError(RequestException):
    """An HTTP 4xx or 5xx error occurred."""


class ConnectionError(RequestException):
    """A network connection error occurred."""


class ProxyError(ConnectionError):
    """A proxy connection or configuration error occurred."""


class SSLError(ConnectionError):
    """A TLS/SSL verification or handshake error occurred."""


class Timeout(RequestException):
    """The request timed out (base for ConnectTimeout and ReadTimeout)."""


class ConnectTimeout(ConnectionError, Timeout):
    """Timed out while establishing a connection to the server."""


class ReadTimeout(Timeout):
    """The server did not send data within the allotted time."""


class URLRequired(RequestException):
    """A valid URL is required to make a request."""


class TooManyRedirects(RequestException):
    """The request exceeded the configured maximum number of redirects."""


class MissingSchema(RequestException, ValueError):
    """The URL scheme (e.g. http or https) is missing."""


class InvalidSchema(RequestException, ValueError):
    """The URL scheme is invalid or unsupported."""


class InvalidURL(RequestException, ValueError):
    """The URL is malformed."""


class InvalidHeader(RequestException, ValueError):
    """An HTTP header name or value is invalid."""


class InvalidProxyURL(InvalidURL):
    """The proxy URL is malformed."""


class ChunkedEncodingError(RequestException):
    """Invalid chunked transfer encoding received from the server."""


class ContentDecodingError(RequestException):
    """Failed to decode compressed response content."""


class StreamConsumedError(RequestException, TypeError):
    """The streaming content for this response was already consumed."""


class RetryError(RequestException):
    """Maximum retries exceeded."""


class UnrewindableBodyError(RequestException):
    """Unable to rewind request body for redirect or retry."""


class RequestsWarning(Warning):
    """Base warning for rrequests."""


class FileModeWarning(RequestsWarning, DeprecationWarning):
    """A file was opened in text mode instead of binary mode."""


class RequestsDependencyWarning(RequestsWarning):
    """Optional dependency version mismatch warning."""
