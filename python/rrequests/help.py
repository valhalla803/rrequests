from __future__ import annotations

import json
import platform
import sys
from typing import Any

from .__version__ import __version__


def info() -> dict[str, Any]:
    """Returns environment and rrequests version details for diagnostics."""
    return {
        "platform": {
            "system": platform.system(),
            "release": platform.release(),
        },
        "implementation": {
            "name": platform.python_implementation(),
            "version": platform.python_version(),
        },
        "rrequests": {
            "version": __version__,
            "engine": "rust (reqwest + rustls + tokio)",
        },
        "system_ssl": {
            "version": sys.version,
        },
    }


def main() -> None:
    print(json.dumps(info(), sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
