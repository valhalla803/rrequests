from __future__ import annotations

import os

_SYSTEM_CA_CANDIDATES = (
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
)


def where() -> str:
    """Returns the path to the preferred CA certificate bundle."""
    try:
        import certifi  # type: ignore[import-not-found]

        return str(certifi.where())
    except ImportError:
        pass

    for candidate in _SYSTEM_CA_CANDIDATES:
        if os.path.exists(candidate):
            return candidate
    return ""
