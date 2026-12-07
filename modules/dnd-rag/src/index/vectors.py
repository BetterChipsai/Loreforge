"""LanceDB vector store (embedded, no server). Three tables: `name` (name + aliases
vector) and `body` (descriptive text vector) per entity, and `passage` (page-text chunks,
keyed by passage id in the entity_id column). Cosine similarity. `add` only appends:
ingest deletes a file's old ids (or resets the tables) before it adds the new rows.
"""
from __future__ import annotations

from datetime import timedelta
from pathlib import Path

import numpy as np
import pyarrow as pa

from src.config import Config
from src.logging_setup import get_logger

log = get_logger(__name__)


def _schema(dim: int) -> pa.Schema:
    return pa.schema([
        pa.field("entity_id", pa.string()),
        pa.field("text", pa.string()),
        pa.field("vector", pa.list_(pa.float32(), dim)),
    ])


def id_filter(ids: list[str]) -> str:
    """The filter that matches exactly the rows with these ids. An id is data: its apostrophes
    are doubled, so none of them can end the quoted value early or add a condition. Every
    filter built from ids comes from here."""
    quoted = ",".join("'" + i.replace("'", "''") + "'" for i in ids)
    return f"entity_id IN ({quoted})"


class VectorStore:
    """`fresh_reads=True` (the API server's long-lived store) makes every read check for a newer
    table version, so a store opened before an ingest sees its rows, and never reads a version
    the ingest's compaction (`optimize`, which deletes superseded versions) has removed. A read
    that still fails is retried once on a freshly opened table."""

    def __init__(self, cfg: Config, fresh_reads: bool = False):
        import lancedb

        self.dim = cfg.models.embedding.dim
        path = Path(cfg.index_dir) / "lancedb"
        path.mkdir(parents=True, exist_ok=True)
        self.db = lancedb.connect(str(path), read_consistency_interval=(
            timedelta(0) if fresh_reads else None))
        self.tables = {}
        # "passage" holds page-text chunks (entity_id column carries the passage id).
        for name in ("name", "body", "passage"):
            if name in self.db.table_names():
                self.tables[name] = self.db.open_table(name)
            else:
                self.tables[name] = self.db.create_table(name, schema=_schema(self.dim))

    def delete_entities(self, entity_ids: list[str]) -> None:
        if not entity_ids:
            return
        where = id_filter(entity_ids)
        for name, tbl in self.tables.items():
            if name == "passage":            # passages keyed by their own ids; cleared separately
                continue
            tbl.delete(where)

    def delete_passages(self, passage_ids: list[str]) -> None:
        if not passage_ids:
            return
        self.tables["passage"].delete(id_filter(passage_ids))

    def add(self, table: str, rows: list[tuple[str, str, np.ndarray]]) -> None:
        """rows = [(entity_id, text, vector), ...]"""
        if not rows:
            return
        data = [{"entity_id": eid, "text": txt, "vector": vec.tolist()}
                for eid, txt, vec in rows]
        self.tables[table].add(data)

    def _read(self, table: str, read):
        """`read(tbl)`, retried once on a re-opened table if it fails: another writer (an ingest)
        may have compacted the version this handle was reading."""
        try:
            return read(self.tables[table])
        except Exception as exc:  # noqa: BLE001 — retried once, then raised
            log.info("vector table %s read failed (%s); reopening it", table, exc)
            self.tables[table] = self.db.open_table(table)
            return read(self.tables[table])

    def search(self, table: str, query: np.ndarray, k: int) -> list[tuple[str, float]]:
        res = self._read(table, lambda tbl: tbl.search(query.tolist())
                         .metric("cosine").limit(k).to_list())
        # cosine distance -> similarity
        return [(r["entity_id"], 1.0 - float(r["_distance"])) for r in res]

    def fetch(self, table: str, ids: list[str]) -> dict[str, np.ndarray]:
        """Stored vectors by id -> {id: vector}, so retrieval scores text without re-encoding
        it. Ids with no row are left out."""
        ids = list(dict.fromkeys(i for i in ids if i))
        out: dict[str, np.ndarray] = {}
        for k in range(0, len(ids), 500):                # bounded IN-lists
            part = ids[k:k + 500]
            where = id_filter(part)
            limit = 4 * len(part)
            res = self._read(table, lambda tbl, w=where, n=limit: (
                tbl.search().where(w)
                .select(["entity_id", "vector"]).limit(n).to_arrow()))
            if res.num_rows:
                vecs = res.column("vector").combine_chunks().flatten().to_numpy()
                vecs = vecs.reshape(res.num_rows, -1).astype(np.float32)
                out.update(zip(res.column("entity_id").to_pylist(), vecs, strict=True))
        return out

    def optimize(self) -> None:
        """Compact every table into few fragments and drop superseded versions. Each add/delete
        writes a new fragment + manifest; without compaction a full ingest leaves ~1000 fragments
        per table, and every later delete and search scans them all — very slow when the index
        sits on a bind-mounted host folder."""
        for name, tbl in self.tables.items():
            try:
                tbl.optimize(cleanup_older_than=timedelta(0))
            except Exception as exc:  # noqa: BLE001 — an optimization, never a failure
                log.warning("vector table %s optimize failed: %s", name, exc)

    def reset(self, tables: tuple[str, ...] | None = None) -> None:
        """Drop and recreate tables empty — all of them by default (clean-slate rebuild)."""
        for name in tables or tuple(self.tables):
            self.db.drop_table(name, ignore_missing=True)
            self.tables[name] = self.db.create_table(name, schema=_schema(self.dim))

    def count(self, table: str = "body") -> int:
        try:
            return self.tables[table].count_rows()
        except Exception:
            return 0
