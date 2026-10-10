"""Optional cross-encoder rerank (BAAI/bge-reranker-v2-m3), behind retrieve.rerank.enabled."""
from __future__ import annotations

from src.config import Config
from src.index import db
from src.logging_setup import get_logger

log = get_logger(__name__)

_MODEL_CACHE: dict[int, object] = {}


def _model(cfg: Config):
    if id(cfg) in _MODEL_CACHE:
        return _MODEL_CACHE[id(cfg)]
    from sentence_transformers import CrossEncoder

    path = cfg.model_path(cfg.models.reranker.local_dir)
    device = "cpu"
    try:
        import torch

        device = "cuda" if torch.cuda.is_available() else "cpu"
    except Exception:
        pass
    log.info("loading reranker %s on %s", path.name, device)
    model = CrossEncoder(str(path), device=device, max_length=512)
    _MODEL_CACHE[id(cfg)] = model
    return model


def rerank_ids(cfg: Config, con, query: str, ids: list[str]) -> list[tuple[str, float]]:
    ents = [(i, db.get_entity(con, i)) for i in ids]
    ents = [(i, e) for i, e in ents if e]
    if not ents:
        return []
    model = _model(cfg)
    pairs = [[query, (e.body_text or e.name)[:1000]] for _, e in ents]
    scores = model.predict(pairs)
    ranked = sorted(zip([i for i, _ in ents], scores, strict=False), key=lambda x: -float(x[1]))
    return [(i, float(s)) for i, s in ranked]
