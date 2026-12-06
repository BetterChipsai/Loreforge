"""bge-m3 dense embeddings (multilingual, cross-lingual). Loaded offline from
models/bge-m3. Per entity one vector for name/aliases and one for body text, one vector per
page-text passage, and at query time the question's vector.
"""
from __future__ import annotations

import threading

import numpy as np

from src.config import Config
from src.logging_setup import get_logger

log = get_logger(__name__)


class Embedder:
    def __init__(self, cfg: Config):
        from sentence_transformers import SentenceTransformer

        path = cfg.model_path(cfg.models.embedding.local_dir)
        device = self._device()
        log.info("loading embedding model %s on %s", path.name, device)
        self.model = SentenceTransformer(str(path), device=device)
        self.model.max_seq_length = cfg.models.embedding.max_seq_len
        self.dim = cfg.models.embedding.dim

    @staticmethod
    def _device() -> str:
        try:
            import torch

            return "cuda" if torch.cuda.is_available() else "cpu"
        except Exception:
            return "cpu"

    def encode(self, texts: list[str], batch_size: int = 32) -> np.ndarray:
        if not texts:
            return np.zeros((0, self.dim), dtype=np.float32)
        vecs = self.model.encode(
            texts, batch_size=batch_size, normalize_embeddings=True,
            show_progress_bar=False, convert_to_numpy=True,
        )
        return vecs.astype(np.float32)

    def encode_one(self, text: str) -> np.ndarray:
        return self.encode([text])[0]


_CACHE: dict[int, Embedder] = {}
_LOCK = threading.Lock()


def embedder(cfg: Config) -> Embedder:
    """Process-wide singleton per Config (Config is not hashable, so key on id).

    Locked: torch/SentenceTransformer model construction is NOT thread-safe. Concurrent
    first-time loads (FastAPI serves on a threadpool) race and can leave the model on the
    'meta' device — 'Cannot copy out of meta tensor'. Serialize so it loads exactly once."""
    key = id(cfg)
    with _LOCK:
        if key not in _CACHE:
            _CACHE[key] = Embedder(cfg)
        return _CACHE[key]
