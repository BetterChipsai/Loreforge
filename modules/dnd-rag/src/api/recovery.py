"""Startup recovery of uploads whose ingest never finished.

Jobs live in memory only, so a restart (an update, a reboot, an OOM kill) loses every queued or
running job, and its book would sit in the library un-indexed, its name refused by every new
upload (409 `exists`). At startup the service therefore queues an ingest job for every PDF in the
library (dot-folders such as `.incoming/` and `.failed/` excluded, as in ingest discovery) that
has no row in the index's `files` table. A suppressed duplicate has a row (its `duplicate_of`
is set), so it is not re-queued on every start; a file whose ingest failed loses its row, but its
job moves it to `.failed/` (app.py), so it isn't retried forever either.

The library is listed in the lifespan, before the first request, so an upload made while the
index is still loading is never listed (a same-name upload gets 409 `exists`) and can't get a
second job. The listed files are queued once the index is ready, each one re-checked just
before (a CLI `rag ingest` may have indexed it meanwhile). They take queue slots only while
fewer than RECOVER_MAX_WAITING jobs wait, so a large backlog trickles in as the worker drains it
and uploads keep the other half of the queue. The recovered jobs are ordinary jobs in
`GET /api/jobs`, their `files` the library-relative path.
"""
from __future__ import annotations

import threading
from pathlib import Path

from src.api.jobs import MAX_QUEUED, JobQueue
from src.api.state import SnapshotHolder
from src.config import Config
from src.logging_setup import get_logger

log = get_logger(__name__)

RECOVER_MAX_WAITING = MAX_QUEUED // 2


class Recovery:
    def __init__(self, cfg: Config, holder: SnapshotHolder, jobs: JobQueue,
                 max_waiting: int = RECOVER_MAX_WAITING, poll_s: float = 1.0):
        self.cfg, self.holder, self.jobs = cfg, holder, jobs
        self.max_waiting, self.poll_s = max_waiting, poll_s
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.finished = threading.Event()        # set once the pass is over (tests wait on it)
        self.queued: list[str] = []              # the files it queued, in order

    def start(self) -> None:
        """List the library now (call it before the first request is served); queue the
        un-indexed books on a background thread once the index is loaded."""
        from src.index.ingest import discover_pdfs

        try:
            listed = discover_pdfs(self.cfg) if self.cfg.pdf_dir.is_dir() else []
        except OSError:
            log.exception("could not list the library %s for unfinished uploads",
                          self.cfg.pdf_dir)
            listed = []
        if not listed:
            self.finished.set()
            return
        self._thread = threading.Thread(target=self._run, args=(listed,), name="rag-recovery",
                                        daemon=True)
        self._thread.start()

    def stop(self, timeout: float = 5.0) -> None:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout)

    def _indexed(self) -> set[str]:
        with self.holder.use() as snap:
            return {r[0] for r in snap.index.con.execute("SELECT path FROM files")}

    def _run(self, listed: list[Path]) -> None:
        from src.index.ingest import _rel_key

        try:
            while not self.holder.wait_ready(self.poll_s):
                if self._stop.is_set():
                    return
            known = self._indexed()
            todo = [(p, _rel_key(self.cfg, p)) for p in listed]
            todo = [(p, key) for p, key in todo if key not in known]
            if not todo:
                return
            log.info("%d PDF(s) in the library are not in the index; queueing their ingest: "
                     "%s", len(todo), ", ".join(key for _p, key in todo))
            for path, key in todo:
                res = self.jobs.reserve_when(self.max_waiting, self._stop, self.poll_s)
                if res is None:
                    return
                try:
                    if not path.is_file() or key in self._indexed():   # gone, or indexed
                        continue
                    job = self.jobs.submit(res, [key], path=path)
                    self.queued.append(key)
                    log.info("queued ingest job %s for %s (not in the index)", job["id"], key)
                finally:
                    self.jobs.release(res)            # a no-op once submitted
        except Exception:  # noqa: BLE001 — recovery must never take the service down
            log.exception("queueing the un-indexed PDFs failed")
        finally:
            self.finished.set()
