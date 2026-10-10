"""Background ingest jobs: one worker thread, first in first out, at most 8 waiting; the last
50 jobs are kept for `GET /api/jobs`.

An upload reserves its queue slot before its body is streamed (`reserve`), so a file is never
published without room for its job; the reservation becomes the job (`submit`) or is given
back (`release`). The startup recovery (recovery.py) waits for a slot instead
(`reserve_when`), and only while fewer than half the queue is waiting, so uploads keep room.
"""
from __future__ import annotations

import re
import threading
import time
import uuid
from collections import OrderedDict, deque
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path

from src.logging_setup import get_logger

log = get_logger(__name__)

JOB_ID = re.compile(r"^[0-9a-f]{12,32}$")
MAX_QUEUED = 8
KEEP = 50


def now_ms() -> int:
    return int(time.time() * 1000)


class QueueFull(Exception):
    """No room for another job (MAX_QUEUED are already waiting)."""


class JobFailed(Exception):
    """A job's own, user-facing failure message: one of the fixed sentences of
    `src.api.app` (never an exception's text, which can hold paths and internals)."""


@dataclass(eq=False)
class Job:
    id: str
    files: list[str]
    created_at: int
    path: Path | None = field(default=None, repr=False)   # the published PDF (not serialized)
    status: str = "queued"                                # queued | running | done | error
    entities: int | None = None
    error: str | None = None
    finished_at: int | None = None
    duplicate_of: str | None = None   # the upload duplicates this book and was suppressed

    def to_dict(self) -> dict:
        return {"id": self.id, "status": self.status, "files": list(self.files),
                "entities": self.entities, "error": self.error,
                "created_at": self.created_at, "finished_at": self.finished_at,
                "duplicate_of": self.duplicate_of}


@dataclass(eq=False)
class Reservation:
    used: bool = False


class JobQueue:
    """`runner(job)` does the work and returns {"entities": int, "duplicate_of": str | None};
    it raises JobFailed (its message is shown) or anything else (logged, shown generically)."""

    def __init__(self, runner: Callable[[Job], dict], max_queued: int = MAX_QUEUED,
                 keep: int = KEEP, clock_ms: Callable[[], int] = now_ms):
        self._runner, self.max_queued, self.keep, self._clock_ms = runner, max_queued, keep, \
            clock_ms
        self._lock = threading.Lock()
        self._wake = threading.Condition(self._lock)          # a job was queued (or stop)
        self._room = threading.Condition(self._lock)          # the waiting count went down
        self._queue: deque[Job] = deque()
        self._jobs: OrderedDict[str, Job] = OrderedDict()     # oldest first
        self._reserved = 0
        self._running: Job | None = None
        self._stop = False
        self._thread: threading.Thread | None = None

    # --- lifecycle --------------------------------------------------------------------
    def start(self) -> None:
        with self._lock:
            if self._thread is not None:
                return
            self._stop = False
            self._thread = threading.Thread(target=self._work, name="rag-ingest", daemon=True)
            self._thread.start()

    def stop(self, timeout: float = 5.0) -> None:
        """Stop after the running job (an ingest can't be interrupted; the thread is a daemon,
        so a long one does not hold up the process exit)."""
        with self._lock:
            self._stop = True
            self._wake.notify_all()
            self._room.notify_all()
            thread, self._thread = self._thread, None
        if thread is not None:
            thread.join(timeout)

    # --- queueing ---------------------------------------------------------------------
    def has_room(self) -> bool:
        with self._lock:
            return len(self._queue) + self._reserved < self.max_queued

    def reserve(self) -> Reservation:
        with self._lock:
            if len(self._queue) + self._reserved >= self.max_queued:
                raise QueueFull()
            self._reserved += 1
            return Reservation()

    def reserve_when(self, limit: int, stop: threading.Event,
                     poll_s: float = 1.0) -> Reservation | None:
        """Wait until fewer than `limit` jobs (and reservations) are waiting, then reserve a
        slot; None once `stop` is set. For background work that must leave uploads room."""
        limit = min(limit, self.max_queued)
        with self._lock:
            while not stop.is_set() and not self._stop:
                if len(self._queue) + self._reserved < limit:
                    self._reserved += 1
                    return Reservation()
                self._room.wait(poll_s)
        return None

    def release(self, res: Reservation) -> None:
        with self._lock:
            if not res.used:
                res.used = True
                self._reserved -= 1
                self._room.notify_all()

    def submit(self, res: Reservation, files: list[str], path: Path | None = None) -> dict:
        """Queue the job; returns it as queued (the worker may start it at once)."""
        with self._lock:
            if res.used:
                raise RuntimeError("reservation already used")
            res.used = True
            self._reserved -= 1
            job = Job(id=uuid.uuid4().hex[:12], files=list(files), path=path,
                      created_at=self._clock_ms())
            self._queue.append(job)
            self._jobs[job.id] = job
            self._trim()
            self._wake.notify()
            return job.to_dict()

    # --- reading ----------------------------------------------------------------------
    def get(self, job_id: str) -> dict | None:
        with self._lock:
            job = self._jobs.get(job_id)
            return job.to_dict() if job else None

    def recent(self) -> list[dict]:
        """The kept jobs, newest first."""
        with self._lock:
            return [j.to_dict() for j in reversed(self._jobs.values())]

    def running_id(self) -> str | None:
        with self._lock:
            return self._running.id if self._running else None

    def queued(self) -> int:
        with self._lock:
            return len(self._queue)

    # --- worker -----------------------------------------------------------------------
    def _trim(self) -> None:
        """Keep the last `keep` jobs; only finished ones are dropped."""
        excess = len(self._jobs) - self.keep
        for jid in [j.id for j in self._jobs.values() if j.finished_at is not None][:max(0, excess)]:
            del self._jobs[jid]

    def _work(self) -> None:
        while True:
            with self._lock:
                while not self._queue and not self._stop:
                    self._wake.wait()
                if self._stop:
                    return
                job = self._queue.popleft()
                job.status = "running"
                self._running = job
                self._room.notify_all()
            try:
                result = self._runner(job) or {}
                status, error = "done", None
            except JobFailed as exc:
                result, status, error = {}, "error", str(exc)[:300] or "The ingest failed."
                log.warning("ingest job %s failed: %s", job.id, error)
            except Exception:  # noqa: BLE001 — logged; the client sees a generic message
                log.exception("ingest job %s failed", job.id)
                result, status, error = {}, "error", "The ingest failed unexpectedly."
            with self._lock:
                job.status, job.error = status, error
                if status == "done":
                    job.entities = int(result.get("entities") or 0)
                    job.duplicate_of = result.get("duplicate_of")
                job.finished_at = self._clock_ms()
                self._running = None
                self._trim()
