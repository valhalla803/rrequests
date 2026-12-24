from __future__ import annotations

from ._core import BaseAdapter, HTTPAdapter, Retry, retry_to_dict

DEFAULT_ALLOWED_METHODS = frozenset({"HEAD", "GET", "PUT", "DELETE", "OPTIONS", "TRACE"})

__all__ = ("DEFAULT_ALLOWED_METHODS", "BaseAdapter", "HTTPAdapter", "Retry", "retry_to_dict")
