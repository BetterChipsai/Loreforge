"""Chat sessions kept server-side: an LRU of at most 64 sessions, each forgotten 12 h after its
last turn, with one turn at a time per session.

The gateway derives the session id (per DM and conversation); this service never invents one.
A turn holds its session's lock without waiting: a second message while one is being answered
is refused (429 `busy`) instead of queueing behind an LLM call that can take minutes.
"""
from __future__ import annotations

import re
import threading
import time
from collections import OrderedDict
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass

from src.answer.suggest import ChatSession

SESSION_ID = re.compile(r"^[0-9a-f]{12,64}$")
MAX_SESSIONS = 64
TTL_S = 12 * 3600.0


class SessionBusy(Exception):
    """The session is already answering a message."""


@dataclass(eq=False)
class _Entry:
    session: ChatSession
    lock: threading.Lock
    last_used: float


class SessionStore:
    def __init__(self, max_sessions: int = MAX_SESSIONS, ttl_s: float = TTL_S,
                 clock: Callable[[], float] = time.monotonic):
        self.max_sessions, self.ttl_s, self._clock = max_sessions, ttl_s, clock
        self._entries: OrderedDict[str, _Entry] = OrderedDict()
        self._lock = threading.Lock()

    def __len__(self) -> int:
        with self._lock:
            return len(self._entries)

    def __contains__(self, sid: str) -> bool:
        with self._lock:
            self._expire()
            return sid in self._entries

    @contextmanager
    def turn(self, sid: str) -> Iterator[ChatSession]:
        """The session `sid` (new if unknown or expired) for the duration of one turn. Raises
        SessionBusy if a turn of that session is still running."""
        with self._lock:
            self._expire()
            entry = self._entries.get(sid)
            if entry is None:
                entry = _Entry(ChatSession(id=sid), threading.Lock(), self._clock())
                self._entries[sid] = entry
            if not entry.lock.acquire(blocking=False):
                raise SessionBusy(sid)
            entry.last_used = self._clock()
            self._entries.move_to_end(sid)
            self._evict()
        try:
            yield entry.session
        finally:
            with self._lock:
                entry.last_used = self._clock()
            entry.lock.release()

    def forget(self, sid: str) -> None:
        """Drop the session (idempotent). A turn still running on it finishes on its own copy."""
        with self._lock:
            self._entries.pop(sid, None)

    # --- under self._lock ---------------------------------------------------------------
    def _expire(self) -> None:
        now = self._clock()
        for sid in [s for s, e in self._entries.items()
                    if now - e.last_used > self.ttl_s and not e.lock.locked()]:
            del self._entries[sid]

    def _evict(self) -> None:
        """Least recently used first; a session answering a turn is never evicted (with every
        session busy the store briefly holds more than max_sessions)."""
        while len(self._entries) > self.max_sessions:
            victim = next((s for s, e in self._entries.items() if not e.lock.locked()), None)
            if victim is None:
                return
            del self._entries[victim]
