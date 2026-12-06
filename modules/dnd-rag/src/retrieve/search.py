"""Hybrid retrieval: BM25 (SQLite FTS5) + dense (LanceDB name & body vectors),
fused with Reciprocal Rank Fusion. Optional cross-encoder rerank behind a flag.

Also the passage corpus for grounded Q&A: BM25 + dense candidates scored by cosine against
their STORED vectors (nothing is re-encoded at query time), reading-order neighbours, and
library word frequencies.
"""
from __future__ import annotations

import re
import sqlite3
from dataclasses import dataclass, field

import numpy as np

from src.config import Config
from src.index import db
from src.index.embed import embedder
from src.index.vectors import VectorStore
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from src.retrieve import topic

_WORD = re.compile(r"[\w']+", re.UNICODE)


def _fts_query(text: str) -> str:
    """Build a safe FTS5 query: OR of quoted word tokens."""
    toks = [t for t in _WORD.findall(text) if len(t) > 1]
    return " OR ".join(f'"{t}"' for t in toks) if toks else '""'


@dataclass
class Hit:
    entity: Entity
    score: float                       # fused RRF score (the reranker's when it is on)
    retrievers: dict = field(default_factory=dict)  # fts/name/body ranks


@dataclass
class PassageCandidates:
    qv: np.ndarray                   # the question's vector
    passages: list[Passage]          # BM25 order, then dense-only by cosine; .score = cosine
    lex_rank: dict[str, int]         # passage id -> 1-based rank in the BM25 list


class Index:
    """Holds the SQLite connection, embedder, and vector store for querying. `fresh_reads`: a
    long-lived index (the API server's) that must keep reading while an ingest writes and
    compacts the vector tables (see VectorStore)."""

    def __init__(self, cfg: Config, fresh_reads: bool = False):
        self.cfg = cfg
        self.con = db.connect(cfg.index_dir)
        self.emb = embedder(cfg)
        self.vs = VectorStore(cfg, fresh_reads=fresh_reads)
        self._last_q: tuple[str, np.ndarray] | None = None
        self._df: dict[str, int] = {}

    def _qvec(self, query: str) -> np.ndarray:
        """The query's vector; one question is encoded once, not once per retriever."""
        last = self._last_q
        if last is None or last[0] != query:
            last = self._last_q = (query, self.emb.encode_one(query))
        return last[1]

    def qvec(self, query: str) -> np.ndarray:
        """The question's vector, encoded once per question: the one the retrievers use."""
        return self._qvec(query)

    # --- individual retrievers ---
    def fts(self, query: str, k: int) -> list[str]:
        try:
            rows = self.con.execute(
                "SELECT entity_id FROM entities_fts WHERE entities_fts MATCH ? "
                "ORDER BY bm25(entities_fts) LIMIT ?",
                (_fts_query(query), k),
            ).fetchall()
            return [r["entity_id"] for r in rows]
        except Exception:
            return []

    def dense(self, table: str, query: str, k: int) -> list[tuple[str, float]]:
        return self.vs.search(table, self._qvec(query), k)

    # --- fusion ---
    def hybrid(self, query: str, k: int | None = None) -> list[Hit]:
        top_k = self.cfg.retrieve.top_k
        final_k = k or self.cfg.retrieve.final_k
        rrf_k = self.cfg.retrieve.rrf_k

        fts_ids = self.fts(query, top_k)
        name_hits = self.dense("name", query, top_k)
        body_hits = self.dense("body", query, top_k)

        ranklists = {
            "fts": fts_ids,
            "name": [e for e, _ in name_hits],
            "body": [e for e, _ in body_hits],
        }
        fused: dict[str, float] = {}
        ranks: dict[str, dict] = {}
        for src, rl in ranklists.items():
            for rank, eid in enumerate(rl):
                fused[eid] = fused.get(eid, 0.0) + 1.0 / (rrf_k + rank + 1)
                ranks.setdefault(eid, {})[src] = rank + 1

        ordered = sorted(fused.items(), key=lambda kv: -kv[1])
        if self.cfg.retrieve.rerank.enabled:
            ordered = self._rerank(query, [e for e, _ in ordered][: self.cfg.retrieve.rerank.top_n], fused)

        hits: list[Hit] = []
        for eid, sc in ordered[:final_k]:
            ent = db.get_entity(self.con, eid)
            if ent:
                hits.append(Hit(entity=ent, score=sc, retrievers=ranks.get(eid, {})))
        return hits

    def _rerank(self, query: str, ids: list[str], fused: dict) -> list[tuple[str, float]]:
        from src.retrieve.rerank import rerank_ids

        scored = rerank_ids(self.cfg, self.con, query, ids)
        return scored or [(i, fused.get(i, 0.0)) for i in ids]

    # --- passage corpus (page-text chunks; grounded Q&A) ---
    def _passage_fts(self, query: str, k: int) -> list[str]:
        """BM25 over the question's light-stemmed content words (topic.fts_query)."""
        try:
            rows = self.con.execute(
                "SELECT passage_id FROM passages_fts WHERE passages_fts MATCH ? "
                "ORDER BY bm25(passages_fts) LIMIT ?", (topic.fts_query(query), k)).fetchall()
            return [r["passage_id"] for r in rows]
        except Exception:
            return []

    def passage_candidates(self, query: str, k: int) -> PassageCandidates:
        """BM25 top-k ∪ dense top-k passages, each scored by its cosine to the question. The
        dense search returns its cosines; BM25-only hits are scored against their stored
        vectors (a passage without a stored vector cannot be scored and is left out)."""
        qv = self._qvec(query)
        lex = self._passage_fts(query, k)
        dense = self.vs.search("passage", qv, k)
        cos = dict(dense)
        ids = list(dict.fromkeys(lex + [i for i, _ in dense]))
        for pid, v in self.passage_vectors([i for i in ids if i not in cos]).items():
            cos[pid] = float(v @ qv)
        rows = self._passages_by_id([i for i in ids if i in cos])
        out = []
        for pid in ids:
            if pid in rows:
                rows[pid].score = cos[pid]
                out.append(rows[pid])
        return PassageCandidates(qv, out, {pid: r for r, pid in enumerate(lex, 1)})

    def _passages_by_id(self, ids: list[str]) -> dict[str, Passage]:
        out: dict[str, Passage] = {}
        for k in range(0, len(ids), 500):
            part = ids[k:k + 500]
            rows = self.con.execute(
                f"SELECT id, source_pdf, page, text FROM passages WHERE id IN "
                f"({','.join('?' * len(part))})", part).fetchall()
            out.update((r["id"], Passage(r["id"], r["source_pdf"], r["page"], r["text"]))
                       for r in rows)
        return out

    def passage_vectors(self, ids: list[str]) -> dict[str, np.ndarray]:
        """Stored passage vectors by id (the same vectors the dense search ranks)."""
        return self.vs.fetch("passage", ids)

    def reading_order(self, pid: str, before: int, after: int) -> list[tuple[int, Passage]]:
        """`pid` with up to `before` / `after` passages of its file around it, in reading
        order, as (position, passage). A file's chunks are stored in reading order (page, then
        chunk), so position = rowid; these are index seeks, never a scan of the file."""
        row = self.con.execute("SELECT rowid, source_pdf FROM passages WHERE id=?",
                               (pid,)).fetchone()
        if not row:
            return []
        cols = "SELECT rowid, id, source_pdf, page, text FROM passages WHERE source_pdf=? AND "
        head = self.con.execute(cols + "rowid < ? ORDER BY rowid DESC LIMIT ?",
                                (row["source_pdf"], row["rowid"], before)).fetchall()
        tail = self.con.execute(cols + "rowid >= ? ORDER BY rowid LIMIT ?",
                                (row["source_pdf"], row["rowid"], after + 1)).fetchall()
        return [(r["rowid"], Passage(r["id"], r["source_pdf"], r["page"], r["text"]))
                for r in [*reversed(head), *tail]]

    def last_page(self, pdf: str) -> int:
        """The page of a file's last passage — its length, for front/back-matter checks."""
        row = self.con.execute("SELECT page FROM passages WHERE source_pdf=? "
                               "ORDER BY rowid DESC LIMIT 1", (pdf,)).fetchone()
        return int(row["page"] or 0) if row else 0

    def entity_hits(self, query: str, k: int) -> list[tuple[Hit, float]]:
        """Hybrid entity hits with each entity's cosine to the question, from its stored body
        vector. An entity without one (index built before body vectors) is encoded from the
        same text ingest embeds."""
        hits = self.hybrid(query, k)
        if not hits:
            return []
        qv = self._qvec(query)
        vecs = self.vs.fetch("body", [h.entity.id for h in hits])
        missing = [h.entity for h in hits if h.entity.id not in vecs]
        if missing:
            enc = self.emb.encode([e.body_text or e.raw_span[:2000] or e.name for e in missing])
            vecs.update((e.id, v) for e, v in zip(missing, enc, strict=True))
        return [(h, float(vecs[h.entity.id] @ qv)) for h in hits]

    def term_df(self, stem: str) -> int | None:
        """Library document frequency of a word stem: how many passages contain a word with that
        stem. The stem's inflections come from the FTS vocabulary (a connection-local TEMP
        fts5vocab table — nothing is written to the index); the passages holding any of them
        are counted once each. Memoised; None if the FTS index can't be read."""
        if stem in self._df:
            return self._df[stem]
        prefix = stem[:-1] if stem.endswith("y") else stem       # injury <- injuries
        try:
            self.con.execute("CREATE VIRTUAL TABLE IF NOT EXISTS temp.passages_vocab "
                             "USING fts5vocab(main, passages_fts, row)")
            rows = self.con.execute(
                "SELECT term FROM temp.passages_vocab WHERE term >= ? AND term < ?",
                (prefix, prefix + "￿")).fetchall()
            terms = ['"' + r["term"].replace('"', '""') + '"' for r in rows
                     if topic.stem(r["term"]) == stem]
            n = self.con.execute("SELECT count(*) FROM passages_fts WHERE passages_fts MATCH ?",
                                 (" OR ".join(terms),)).fetchone()[0] if terms else 0
        except sqlite3.Error:
            return None
        self._df[stem] = n
        return n

    def close(self) -> None:
        self.con.close()
