"""config.yaml offers only keys that some code reads, and a file written for an earlier
version (which still carries the retired keys) loads as it always did."""
from __future__ import annotations

import warnings
from pathlib import Path

import pytest
import yaml
from pydantic import BaseModel

from src.config import Config, load_config

_SHIPPED = Path(__file__).resolve().parents[1] / "config.yaml"

# keys that were documented in config.yaml but never read; each with a non-default value
_RETIRED = {
    "ingest": {"ocr": {"enabled": False}, "fidelity_gate": {"enabled": False}},
    "models": {"embedding": {"query_prefix": "query: "},
               "vlm": {"name": "another_vlm"},
               "llm": {"backend": "another_backend"}},
    "index": {"vector_store": "qdrant", "qdrant_url": "http://elsewhere:6333",
              "vectors": ["name"]},
    "matching": {"normalize": {"casefold": False, "strip_punct": False, "nfkd": False,
                               "umlaut_expand": False, "collapse_ws": False},
                 "phonetic": {"double_metaphone": False, "koelner": False},
                 "confidence": {"candidates_min": 1}},
    "answer": {"mode": "generated",
               "llm": {"enabled": False, "require_citations": False,
                       "drop_unverified_sentences": False}},
}


def _paths(tree: dict, prefix: tuple[str, ...] = ()) -> set[tuple[str, ...]]:
    out: set[tuple[str, ...]] = set()
    for key, value in tree.items():
        if isinstance(value, dict) and value:
            out |= _paths(value, (*prefix, key))
        else:
            out.add((*prefix, key))
    return out


def _model_paths(model: type[BaseModel], prefix: tuple[str, ...] = ()) -> set[tuple[str, ...]]:
    out: set[tuple[str, ...]] = set()
    for name, field in model.model_fields.items():
        key = field.alias or name
        if isinstance(field.annotation, type) and issubclass(field.annotation, BaseModel):
            out |= _model_paths(field.annotation, (*prefix, key))
        else:
            out.add((*prefix, key))
    return out


def _merge(base: dict, extra: dict) -> dict:
    out = dict(base)
    for key, value in extra.items():
        out[key] = _merge(out.get(key) or {}, value) if isinstance(value, dict) else value
    return out


@pytest.fixture
def clean_env(monkeypatch):
    for var in ("RAG_CONFIG", "RAG_PDF_DIR", "RAG_INDEX_DIR", "RAG_CACHE_DIR", "RAG_MODELS_DIR",
                "RAG_REPORTS_DIR", "RAG_TMP_DIR", "OLLAMA_BASE_URL", "RAG_TOKEN",
                "MODULE_TOKEN", "RAG_MAX_UPLOAD_MB"):
        monkeypatch.delenv(var, raising=False)
    load_config.cache_clear()
    yield
    load_config.cache_clear()


def _shipped() -> dict:
    return yaml.safe_load(_SHIPPED.read_text(encoding="utf-8"))


def test_the_retired_list_is_complete():
    assert len(_paths(_RETIRED)) == 20


def test_the_model_has_no_retired_key():
    assert not _paths(_RETIRED) & _model_paths(Config)


def test_the_shipped_file_offers_only_keys_the_model_has():
    offered = _paths(_shipped())
    assert not offered & _paths(_RETIRED)
    assert offered <= _model_paths(Config)


def test_a_file_that_still_carries_the_retired_keys_loads_like_one_without(tmp_path, clean_env):
    plain, legacy = tmp_path / "plain" / "config.yaml", tmp_path / "legacy" / "config.yaml"
    for path, content in ((plain, _shipped()), (legacy, _merge(_shipped(), _RETIRED))):
        path.parent.mkdir()
        path.write_text(yaml.safe_dump(content), encoding="utf-8")
    assert _paths(_RETIRED) <= _paths(yaml.safe_load(legacy.read_text(encoding="utf-8")))
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        old, new = load_config(str(legacy)), load_config(str(plain))
    assert old.model_dump() == new.model_dump()
    assert not _paths(_RETIRED) & _paths(old.model_dump())


@pytest.mark.parametrize("section", [
    {"matching": {"normalize": {"casefold": False}}},
    {"matching": {"phonetic": {"koelner": False}}},
    {"models": {"vlm": {"name": "another_vlm"}}},
    {"answer": {"llm": {"enabled": False}}},
    {"ingest": {"ocr": {"enabled": False}}},
])
def test_a_file_with_only_a_retired_section_loads_the_defaults(tmp_path, clean_env, section):
    path = tmp_path / "config.yaml"
    path.write_text(yaml.safe_dump(section), encoding="utf-8")
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        cfg = load_config(str(path))
    assert cfg.model_dump() == Config().model_dump()
