"""The network gate of the model-fetch script: it runs only with ALLOW_NETWORK=1 and refuses,
before loading anything, otherwise."""
from __future__ import annotations

import pytest

import scripts.fetch_models as fetch_models
from src.offline import network_allowed

REFUSAL = ("ERROR: fetch-models needs network. Run it with ALLOW_NETWORK=1 "
           "HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0. Refusing to run airgapped.\n")


@pytest.mark.parametrize(("value", "allowed"), [
    (None, False), ("", False), ("0", False), ("1", True), ("true", False), ("yes", False),
    (" 1", False), ("1 ", False), ("01", False), ("11", False)])
def test_network_allowed_only_for_exactly_1(monkeypatch, value, allowed):
    if value is None:
        monkeypatch.delenv("ALLOW_NETWORK", raising=False)
    else:
        monkeypatch.setenv("ALLOW_NETWORK", value)
    assert network_allowed() is allowed


@pytest.mark.parametrize("flags", ["0", "1", None])
def test_network_allowed_ignores_the_hub_offline_flags(monkeypatch, flags):
    for name in ("HF_HUB_OFFLINE", "TRANSFORMERS_OFFLINE"):
        if flags is None:
            monkeypatch.delenv(name, raising=False)
        else:
            monkeypatch.setenv(name, flags)
    monkeypatch.setenv("ALLOW_NETWORK", "1")
    assert network_allowed() is True
    monkeypatch.delenv("ALLOW_NETWORK")
    assert network_allowed() is False


@pytest.mark.parametrize("value", [None, "0", "true"])
def test_fetch_models_refuses_without_the_network_flag(monkeypatch, capsys, value):
    if value is None:
        monkeypatch.delenv("ALLOW_NETWORK", raising=False)
    else:
        monkeypatch.setenv("ALLOW_NETWORK", value)

    def never(*a, **kw):
        raise AssertionError("the refusal comes before anything is loaded or fetched")

    monkeypatch.setattr(fetch_models, "load_config", never)
    monkeypatch.setattr(fetch_models.gpu_packages, "install", never)
    monkeypatch.setattr(fetch_models, "fetch_st_model", never)
    monkeypatch.setattr(fetch_models, "fetch_docling_models", never)
    with pytest.raises(SystemExit) as exc:
        fetch_models.main()
    assert exc.value.code == 2
    captured = capsys.readouterr()
    assert (captured.out, captured.err) == ("", REFUSAL)


def test_fetch_models_runs_with_the_network_flag(monkeypatch, capsys, tmp_path):
    from src.config import Config

    cfg = Config()
    cfg.root = tmp_path
    fetched: list[tuple] = []
    monkeypatch.setenv("ALLOW_NETWORK", "1")
    monkeypatch.setattr(fetch_models, "load_config", lambda: cfg)
    monkeypatch.setattr(fetch_models.gpu_packages, "install",
                        lambda models_dir: fetched.append(("PyTorch", models_dir)))
    monkeypatch.setattr(fetch_models, "fetch_st_model",
                        lambda repo, dest: fetched.append((repo, dest)))
    monkeypatch.setattr(fetch_models, "fetch_docling_models",
                        lambda models_dir: fetched.append(("docling", models_dir)))
    assert fetch_models.main() == 0
    models = tmp_path / "models"
    assert models.is_dir()
    # PyTorch first: docling's downloader can't be imported without it.
    assert fetched == [("PyTorch", models),
                       ("BAAI/bge-m3", models / "bge-m3"),
                       ("BAAI/bge-reranker-v2-m3", models / "bge-reranker-v2-m3"),
                       ("docling", models)]
    captured = capsys.readouterr()
    assert captured.err == ""
    assert captured.out == (f"Fetching models into {models} ...\n"
                            "Done. You can now run airgapped (HF_HUB_OFFLINE=1 / "
                            "TRANSFORMERS_OFFLINE=1).\n")
