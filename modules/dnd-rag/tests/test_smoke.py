"""Phase-0 smoke tests: config loads, CLI imports, schema is sane."""
from __future__ import annotations

from typer.testing import CliRunner

from src.cli import app
from src.config import load_config

runner = CliRunner()


def test_config_loads_with_defaults():
    cfg = load_config()
    assert cfg.models.embedding.repo == "BAAI/bge-m3"
    assert cfg.matching.confidence.auto_answer_min == 0.85
    assert cfg.matching.confidence.auto_answer_margin == 0.10
    assert cfg.ingest.default_parser in {"docling", "pymupdf", "marker"}


def test_cli_version_json():
    result = runner.invoke(app, ["version", "--json"])
    assert result.exit_code == 0
    assert "dnd-rag" in result.stdout


def test_cli_help():
    result = runner.invoke(app, ["--help"])
    assert result.exit_code == 0
    for cmd in ("ingest", "ask", "show", "stats", "export", "eval", "serve", "bakeoff"):
        assert cmd in result.stdout
