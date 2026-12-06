"""Offline enforcement helper.

At runtime the service is airgapped: the image sets HF_HUB_OFFLINE=1 and
TRANSFORMERS_OFFLINE=1. `network_allowed()` gates the model-fetch script, the only
step that needs the network (ALLOW_NETWORK=1).
"""
from __future__ import annotations

import os


def network_allowed() -> bool:
    return os.environ.get("ALLOW_NETWORK", "0") == "1"
