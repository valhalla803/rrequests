from __future__ import annotations

from collections.abc import Callable
from typing import Any

HOOKS = ["response"]


def default_hooks() -> dict[str, list[Callable[..., Any]]]:
    return {event: [] for event in HOOKS}


def dispatch_hook(key: str, hooks: dict[str, Any] | None, hook_data: Any, **kwargs: Any) -> Any:
    hooks = hooks or {}
    hook_list = hooks.get(key)
    if hook_list:
        if callable(hook_list):
            hook_list = [hook_list]
        for hook in hook_list:
            modified = hook(hook_data, **kwargs)
            if modified is not None:
                hook_data = modified
    return hook_data
