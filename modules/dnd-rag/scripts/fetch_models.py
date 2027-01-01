"""Fetch all model weights, and PyTorch with NVIDIA's libraries, into the models dir
(RAG_MODELS_DIR, `/models` in the container) for airgapped use.

This is the ONLY step of the service that needs the network. Run it once, e.g. in a
one-off container that has network access and the models volume mounted:

    ALLOW_NETWORK=1 HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0 python -m scripts.fetch_models

After this the service runs fully offline (the image sets HF_HUB_OFFLINE=1 and
TRANSFORMERS_OFFLINE=1).

PyTorch comes first, since docling's downloader needs it, and only where Python doesn't have it
yet: the image leaves it out (src/gpu_packages.py).

Weights fetched:
  - BAAI/bge-m3                (dense multilingual embeddings)
  - BAAI/bge-reranker-v2-m3    (cross-encoder rerank)
  - granite-docling            (docling VLM pipeline; cached under HF_HOME=models/hf)
  - (optional) the language model (Inkling 2 Mini) is pulled separately into the ollama volume.

Tesseract language packs (eng+deu) are installed at image build (apt), not here.
"""
from __future__ import annotations

import sys
from pathlib import Path

from src import gpu_packages
from src.config import load_config
from src.offline import network_allowed


def _refuse_if_offline() -> None:
    if not network_allowed():
        print(
            "ERROR: fetch-models needs network. Run it with ALLOW_NETWORK=1 "
            "HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0. Refusing to run airgapped.",
            file=sys.stderr,
        )
        raise SystemExit(2)


def fetch_st_model(repo: str, dest: Path) -> None:
    """Download a HF model snapshot to an explicit local dir (offline-loadable later)."""
    from huggingface_hub import snapshot_download

    dest.mkdir(parents=True, exist_ok=True)
    print(f"  -> {repo}  =>  {dest}")
    snapshot_download(repo_id=repo, local_dir=str(dest))


def fetch_docling_models(models_dir: Path) -> None:
    """Download docling artifacts (layout, TableFormer, granite-docling VLM) into
    the mounted models volume (settings.cache_dir = models/docling) so they load
    fully offline afterwards."""
    from docling.utils.model_downloader import download_models

    from src.ingest.parser_docling import configure_docling_cache

    cache = configure_docling_cache(models_dir)
    print(f"  -> docling models (layout, tableformer, granite-docling) => {cache}")
    download_models(
        with_layout=True,
        with_tableformer=True,
        with_granitedocling=True,   # VLM for in-image content
        with_code_formula=True,
        with_picture_classifier=True,
        with_rapidocr=False,        # we use Tesseract for OCR, not rapidocr
        with_easyocr=False,
        progress=True,
    )


def main() -> int:
    _refuse_if_offline()
    cfg = load_config()
    models_dir = cfg.models_dir
    models_dir.mkdir(parents=True, exist_ok=True)
    print(f"Fetching models into {models_dir} ...", flush=True)

    gpu_packages.install(models_dir)
    fetch_st_model(cfg.models.embedding.repo, cfg.model_path(cfg.models.embedding.local_dir))
    fetch_st_model(cfg.models.reranker.repo, cfg.model_path(cfg.models.reranker.local_dir))
    fetch_docling_models(cfg.models_dir)

    print("Done. You can now run airgapped (HF_HUB_OFFLINE=1 / TRANSFORMERS_OFFLINE=1).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
