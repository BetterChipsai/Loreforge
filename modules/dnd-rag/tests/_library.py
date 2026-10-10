"""A tiny REAL index for offline retrieval tests: SQLite (+FTS5) and LanceDB in a temp dir,
filled with synthetic passages/entities, and a deterministic bag-of-words "embedder" — no
model, no network. Vectors are stored at build time exactly as ingest does, so a test can
check that retrieval reads them back instead of re-encoding."""
from __future__ import annotations

import numpy as np

from src.config import Config
from src.index import db
from src.index.vectors import VectorStore
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from src.retrieve import search


class FakeEmb:
    """Cosine over vocabulary words present in the text. A tiny constant extra dimension keeps
    a text with no vocabulary word a valid (near-orthogonal) vector."""

    def __init__(self, vocab: list[str]):
        self.vocab = vocab
        self.dim = len(vocab) + 1
        self.encoded: list[str] = []           # every text encoded through the public API

    def vec(self, text: str) -> np.ndarray:
        t = (text or "").lower()
        v = np.array([1.0 if w in t else 0.0 for w in self.vocab] + [1e-3], dtype=np.float32)
        return v / np.linalg.norm(v)

    def encode_one(self, text: str) -> np.ndarray:
        self.encoded.append(text)
        return self.vec(text)

    def encode(self, texts: list[str]) -> np.ndarray:
        self.encoded.extend(texts)
        return np.stack([self.vec(t) for t in texts]) if texts else np.zeros((0, self.dim))


def build_index(tmp_path, monkeypatch, vocab: list[str], passages: list[Passage] = (),
                entities: list[Entity] = (), **ask) -> search.Index:
    """passages: in reading order per file (as ingest stores them). ask: cfg.ask overrides."""
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    emb = FakeEmb(vocab)
    cfg.models.embedding.dim = emb.dim
    for k, v in ask.items():
        setattr(cfg.ask, k, v)
    con = db.connect(cfg.index_dir)
    if passages:
        db.insert_passages(con, list(passages))
    for e in entities:
        db.upsert_entity(con, e)
    con.commit()
    con.close()
    vs = VectorStore(cfg)
    vs.add("passage", [(p.id, p.text, emb.vec(p.text)) for p in passages])
    names = [f"{e.name}. {' '.join(e.aliases)}" for e in entities]
    bodies = [e.body_text or e.raw_span[:2000] for e in entities]
    vs.add("name", [(e.id, n, emb.vec(n)) for e, n in zip(entities, names, strict=True)])
    vs.add("body", [(e.id, b, emb.vec(b)) for e, b in zip(entities, bodies, strict=True)])
    monkeypatch.setattr(search, "embedder", lambda cfg: emb)
    return search.Index(cfg)
