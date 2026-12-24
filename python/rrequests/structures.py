from __future__ import annotations

from collections import OrderedDict
from collections.abc import Iterator, Mapping, MutableMapping
from typing import Any, Generic, TypeVar

_VT = TypeVar("_VT")


class CaseInsensitiveDict(MutableMapping[str, _VT], Generic[_VT]):
    """Dictionary with case-insensitive string keys that preserves original casing."""

    def __init__(self, data: Any = None, **kwargs: _VT) -> None:
        self._store: OrderedDict[str, tuple[str, _VT]] = OrderedDict()
        if data is None:
            data = {}
        self.update(data, **kwargs)

    def __setitem__(self, key: str, value: _VT) -> None:
        self._store[key.lower()] = (key, value)

    def __getitem__(self, key: str) -> _VT:
        return self._store[key.lower()][1]

    def __delitem__(self, key: str) -> None:
        del self._store[key.lower()]

    def __iter__(self) -> Iterator[str]:
        return (original_key for original_key, _ in self._store.values())

    def __len__(self) -> int:
        return len(self._store)

    def lower_items(self) -> Iterator[tuple[str, _VT]]:
        return ((lower_key, val) for lower_key, (_, val) in self._store.items())

    def __eq__(self, other: object) -> bool:
        if isinstance(other, Mapping):
            other_ci = CaseInsensitiveDict(other)
            return dict(self.lower_items()) == dict(other_ci.lower_items())
        return NotImplemented

    def copy(self) -> CaseInsensitiveDict[_VT]:
        return CaseInsensitiveDict(self._store.values())

    def __repr__(self) -> str:
        return str(dict(self.items()))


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
