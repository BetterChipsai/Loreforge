"""Environment overrides on top of config.yaml (src.config.apply_env / load_config)."""
from __future__ import annotations

from pathlib import Path

import pytest

from src.config import Config, apply_env, load_config

_VARS = ("RAG_CONFIG", "RAG_PDF_DIR", "RAG_INDEX_DIR", "RAG_CACHE_DIR", "RAG_MODELS_DIR",
         "RAG_REPORTS_DIR", "RAG_TMP_DIR", "OLLAMA_BASE_URL", "RAG_TOKEN", "MODULE_TOKEN",
         "RAG_MAX_UPLOAD_MB")


@pytest.fixture
def clean_env(monkeypatch):
    for var in _VARS:
        monkeypatch.delenv(var, raising=False)
    load_config.cache_clear()
    yield monkeypatch
    load_config.cache_clear()


def _yaml(tmp_path: Path) -> Path:
    path = tmp_path / "config.yaml"
    path.write_text("paths:\n  pdf_dir: books\n  index_dir: idx\n  cache_dir: idx/cache\n"
                    "models:\n  llm:\n    base_url: http://from-yaml:11434\n", encoding="utf-8")
    return path


def test_the_container_layout_comes_from_the_environment(tmp_path, clean_env):
    env = {"RAG_PDF_DIR": "/data/pdfs", "RAG_INDEX_DIR": "/data/state/index",
           "RAG_REPORTS_DIR": "/data/state/reports", "RAG_TMP_DIR": "/data/state/tmp",
           "RAG_MODELS_DIR": "/models", "OLLAMA_BASE_URL": "http://ollama:11434",
           "RAG_TOKEN": "t" * 40, "RAG_MAX_UPLOAD_MB": "200"}
    cfg = apply_env(Config(), env)
    assert cfg.paths.pdf_dir == "/data/pdfs"
    assert cfg.paths.index_dir == "/data/state/index"
    # without RAG_CACHE_DIR the parse cache follows the index dir
    assert Path(cfg.paths.cache_dir) == Path("/data/state/index/cache")
    assert cfg.paths.reports_dir == "/data/state/reports"
    assert cfg.paths.tmp_dir == "/data/state/tmp"
    assert cfg.paths.models_dir == "/models"
    assert cfg.models.llm.base_url == "http://ollama:11434"
    assert cfg.server.token == "t" * 40
    assert cfg.server.max_upload_mb == 200


def test_an_explicit_cache_dir_wins(clean_env):
    cfg = apply_env(Config(), {"RAG_INDEX_DIR": "/a", "RAG_CACHE_DIR": "/b"})
    assert (cfg.paths.index_dir, cfg.paths.cache_dir) == ("/a", "/b")


def test_empty_variables_count_as_unset(clean_env):
    cfg = apply_env(Config(), {"RAG_PDF_DIR": "", "OLLAMA_BASE_URL": "", "RAG_TOKEN": ""})
    assert cfg.paths.pdf_dir == Config().paths.pdf_dir
    assert cfg.models.llm.base_url == Config().models.llm.base_url
    assert cfg.server.token is None


def test_load_config_applies_the_environment_over_the_yaml(tmp_path, clean_env):
    path = _yaml(tmp_path)
    cfg = load_config(str(path))
    assert cfg.pdf_dir == tmp_path / "books"
    assert cfg.models.llm.base_url == "http://from-yaml:11434"
    load_config.cache_clear()
    clean_env.setenv("RAG_CONFIG", str(path))
    clean_env.setenv("RAG_PDF_DIR", str(tmp_path / "elsewhere"))
    clean_env.setenv("OLLAMA_BASE_URL", "http://ollama:11434")
    cfg = load_config()
    assert cfg.root == tmp_path
    assert cfg.pdf_dir == tmp_path / "elsewhere"
    assert cfg.index_dir == tmp_path / "idx"                    # untouched by the environment
    assert cfg.models.llm.base_url == "http://ollama:11434"


def test_tmp_dir_defaults_to_the_system_temp_dir(tmp_path, clean_env):
    import tempfile

    assert Config().tmp_dir == Path(tempfile.gettempdir())
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.tmp_dir = "scratch"
    assert cfg.tmp_dir == tmp_path / "scratch"


def test_the_token_is_never_dumped(clean_env):
    cfg = apply_env(Config(), {"RAG_TOKEN": "s3cret-" * 6})
    assert "s3cret" not in cfg.model_dump_json()
    assert "s3cret" not in repr(cfg)


def test_the_module_managers_token(clean_env):
    assert apply_env(Config(), {"MODULE_TOKEN": "m" * 40}).server.token == "m" * 40
    both = {"MODULE_TOKEN": "m" * 40, "RAG_TOKEN": "r" * 40}
    assert apply_env(Config(), both).server.token == "r" * 40
    assert apply_env(Config(), {"MODULE_TOKEN": "m" * 40, "RAG_TOKEN": ""}).server.token == "m" * 40


@pytest.mark.parametrize("value", ["abc", "0", "-5"])
def test_a_malformed_upload_limit_is_an_error(value, clean_env):
    with pytest.raises(ValueError):
        apply_env(Config(), {"RAG_MAX_UPLOAD_MB": value})
