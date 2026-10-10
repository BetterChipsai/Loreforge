"""The vector store keeps reading while an ingest writes and compacts the tables underneath.

`optimize` deletes the files of every superseded table version; a handle still pinned to one
of them failed with a LanceDB IO error (the original server 500'd on the next search after an
upload). Real LanceDB in a temp dir."""
from __future__ import annotations

import threading

import numpy as np
import pytest

from src.config import Config
from src.index.vectors import VectorStore


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "idx"
    cfg.models.embedding.dim = 4
    return cfg


def _vec(i: int) -> np.ndarray:
    v = np.array([1.0, 0.0, 0.0, float(i)], dtype=np.float32)
    return v / np.linalg.norm(v)


def _write_and_compact(cfg: Config, start: int, n: int) -> None:
    """What an ingest does to the vector tables: add rows, delete some, compact + clean up."""
    w = VectorStore(cfg)
    for i in range(start, start + n):
        w.add("body", [(f"e{i}", "t", _vec(i))])
    w.delete_entities([f"e{start}"])
    w.optimize()                               # deletes every superseded version's files


def test_a_serving_store_reads_on_after_an_ingest_compacts_the_tables(tmp_path):
    cfg = _cfg(tmp_path)
    _write_and_compact(cfg, 0, 5)
    serving = VectorStore(cfg, fresh_reads=True)
    assert len(serving.search("body", _vec(0), 50)) == 4
    _write_and_compact(cfg, 5, 5)
    assert len(serving.search("body", _vec(0), 50)) == 8     # sees the new rows, no error
    assert len(serving.fetch("body", [f"e{i}" for i in range(10)])) == 8


def test_a_stale_handle_is_reopened_once(tmp_path):
    cfg = _cfg(tmp_path)
    _write_and_compact(cfg, 0, 5)
    pinned = VectorStore(cfg)                  # no fresh reads: pinned to this version
    pinned.search("body", _vec(0), 50)
    _write_and_compact(cfg, 5, 5)              # the pinned version's files are gone now
    with pytest.raises(Exception):  # noqa: B017 — LanceDB's own IO error
        pinned.tables["body"].search(_vec(0).tolist()).limit(50).to_list()
    assert len(pinned.search("body", _vec(0), 50)) == 8      # VectorStore retries on a fresh one


def test_searches_during_concurrent_compaction_never_fail(tmp_path):
    cfg = _cfg(tmp_path)
    _write_and_compact(cfg, 0, 5)
    serving = VectorStore(cfg, fresh_reads=True)
    errors: list[Exception] = []
    stop = threading.Event()

    def reader():
        while not stop.is_set():
            try:
                serving.search("body", _vec(1), 50)
                serving.fetch("body", ["e1", "e2", "e3"])
            except Exception as exc:  # noqa: BLE001
                errors.append(exc)

    threads = [threading.Thread(target=reader) for _ in range(3)]
    for t in threads:
        t.start()
    for k in range(6):
        _write_and_compact(cfg, 10 + 10 * k, 5)
    stop.set()
    for t in threads:
        t.join(20)
    assert errors == []
