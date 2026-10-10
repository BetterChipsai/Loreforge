"""The search state the API serves from, swapped atomically after every ingest.

A `Snapshot` bundles what one request needs — the index (SQLite connection, embedder, vector
store), the resolver and the book map — and is never mutated after it is built. The
`SnapshotHolder` replaces it under a lock; the new one is built outside the lock, so requests
keep being answered from the old one meanwhile. Each request takes the current snapshot once
(`with holder.use() as snap:`) and keeps it for the whole request, so a swap mid-request can't
mix two states. A retired snapshot's SQLite connection is closed when its last request is done.
Its LanceDB handles have no close; they are released with the snapshot by the garbage
collector (they hold no lock and no write state).
"""
from __future__ import annotations

import itertools
import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field

from src.api.errors import ApiError
from src.config import Config
from src.ingest.ids import file_slug
from src.logging_setup import get_logger

log = get_logger(__name__)


class NotReady(ApiError):
    def __init__(self) -> None:
        super().__init__(503, "unavailable", "The index is still loading. Try again shortly.")


@dataclass(eq=False)
class Snapshot:
    index: object                      # src.retrieve.search.Index (anything with .con/.close)
    resolver: object | None            # src.retrieve.cascade.Resolver
    books: dict[str, str]              # book id (file_slug) -> path relative to the PDF dir
    seq: int = 0
    _users: int = field(default=0, repr=False)
    _retired: bool = field(default=False, repr=False)
    _closed: bool = field(default=False, repr=False)

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            close = getattr(self.index, "close", None)
            if close:
                try:
                    close()
                except Exception:  # noqa: BLE001 — closing is best effort
                    log.warning("closing a retired index failed", exc_info=True)


def load_books(con) -> dict[str, str]:
    """Book id -> relative path, for every file in the index's `files` table. The page
    endpoint only ever opens a path found here, never one built from the request."""
    return {file_slug(r["path"]): r["path"] for r in con.execute("SELECT path FROM files")}


def build_snapshot(cfg: Config) -> Snapshot:
    """Open the index for serving and warm what would otherwise load lazily (and racily) on a
    request: the embedding model and the resolver's name tables."""
    from src.retrieve.cascade import Resolver
    from src.retrieve.search import Index

    idx = Index(cfg, fresh_reads=True)
    try:
        resolver = Resolver(cfg, idx)
        resolver._load_names()
        return Snapshot(index=idx, resolver=resolver, books=load_books(idx.con))
    except BaseException:
        idx.close()
        raise


class SnapshotHolder:
    def __init__(self, factory: Callable[[], Snapshot]):
        self._factory = factory
        self._lock = threading.Lock()
        self._current: Snapshot | None = None
        self._seq = itertools.count(1)
        self._ready = threading.Event()
        self._stop = threading.Event()

    @property
    def ready(self) -> bool:
        return self._ready.is_set()

    def wait_ready(self, timeout: float | None = None) -> bool:
        return self._ready.wait(timeout)

    def require_ready(self) -> None:
        if not self.ready:
            raise NotReady()

    @contextmanager
    def use(self) -> Iterator[Snapshot]:
        """The current snapshot, held for the duration of the block. NotReady (503) before the
        first one is built."""
        with self._lock:
            snap = self._current
            if snap is None:
                raise NotReady()
            snap._users += 1
        try:
            yield snap
        finally:
            with self._lock:
                snap._users -= 1
                done = snap._retired and snap._users == 0
            if done:
                snap.close()

    def rebuild(self) -> bool:
        """Build a new snapshot (outside the lock) and install it. A build started before one
        that has already been installed is discarded: the startup load must not replace the
        index an ingest finished meanwhile. Returns whether it was installed."""
        with self._lock:
            seq = next(self._seq)
        snap = self._factory()
        snap.seq = seq
        return self.install(snap)

    def install(self, snap: Snapshot) -> bool:
        with self._lock:
            old = self._current
            if old is not None and old.seq > snap.seq:
                stale, old = snap, None
            else:
                stale = None
                self._current = snap
                if old is not None:
                    old._retired = True
                    if old._users:
                        old = None                  # its last request closes it
        if stale is not None:
            log.info("discarded an index snapshot built before the current one")
            stale.close()
            return False
        if old is not None:
            old.close()
        self._ready.set()
        return True

    def load_until_ready(self, retry_s: float = 30.0) -> None:
        """The startup load (run on a background thread): retry until a snapshot is built or
        the holder is closed, so a missing model or index logs clearly instead of killing the
        server; /health and /api/status answer meanwhile."""
        while not self._stop.is_set() and not self.ready:
            try:
                self.rebuild()
                log.info("index loaded; the service is ready")
                return
            except Exception:  # noqa: BLE001 — logged, retried
                log.exception("loading the index failed; retrying in %.0fs", retry_s)
                self._stop.wait(retry_s)

    def close(self) -> None:
        self._stop.set()
        with self._lock:
            snap, self._current = self._current, None
            self._ready.clear()
            if snap is not None:
                snap._retired = True
                if snap._users:
                    snap = None
        if snap is not None:
            snap.close()
