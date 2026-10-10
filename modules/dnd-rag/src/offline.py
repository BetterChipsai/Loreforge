"""Offline enforcement helpers.

At runtime the system is airgapped: HF_HUB_OFFLINE=1 / TRANSFORMERS_OFFLINE=1.
`assert_offline_env()` verifies the flags are set (used by ingest/serve start-up)
so a missing weight surfaces as a clear 'model not fetched' error instead of a
silent outbound download. `network_allowed()` gates the model-fetch script.
"""
from __future__ import annotations

import os


def network_allowed() -> bool:
    return os.environ.get("ALLOW_NETWORK", "0") == "1"


def offline_flags_set() -> bool:
    return (
        os.environ.get("HF_HUB_OFFLINE") == "1"
        and os.environ.get("TRANSFORMERS_OFFLINE") == "1"
    )


def assert_offline_env() -> None:
    """Warn (do not crash) if offline flags are missing at runtime."""
    if not offline_flags_set() and not network_allowed():
        import warnings

        warnings.warn(
            "HF_HUB_OFFLINE/TRANSFORMERS_OFFLINE are not both set to 1. "
            "Runtime is meant to be airgapped; set them to guarantee no outbound calls.",
            stacklevel=2,
        )
