from __future__ import annotations

from typing import Any

from ._core import CaseInsensitiveDict


class LookupDict(dict[str, Any]):
    """Dictionary supporting attribute-style lookup with None fallback."""

    def __init__(self, name: str | None = None) -> None:
        self.name = name
        super().__init__()

    def __repr__(self) -> str:
        return f"<lookup '{self.name}'>"

    def __getitem__(self, key: str) -> Any:
        return self.__dict__.get(key, None)

    def get(self, key: str, default: Any = None) -> Any:
        return self.__dict__.get(key, default)


__all__ = ("CaseInsensitiveDict", "LookupDict")
