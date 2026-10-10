"""Shared pytest fixtures."""
from __future__ import annotations

import pytest

from src.config import load_config


@pytest.fixture(scope="session")
def cfg():
    return load_config()


@pytest.fixture(autouse=True)
def _keep_pytest_logging(monkeypatch):
    """A CLI command run under CliRunner would point the root logger at that run's stdout, a
    stream closed right after; the API's background threads logging later would hit it."""
    import src.logging_setup as logging_setup

    monkeypatch.setattr(logging_setup, "_CONFIGURED", True)
