"""Chat sessions, the timing the other session tests leave unpinned: the 12 h count from the
END of a session's last turn, a turn that outlasts the TTL, the LRU order (by when a turn
started), the store with every session busy, and a turn on a forgotten session."""
from __future__ import annotations

import pytest

from src.api.sessions import TTL_S, SessionBusy, SessionStore


class Clock:
    def __init__(self) -> None:
        self.now = 0.0

    def __call__(self) -> float:
        return self.now


def _sid(n: int) -> str:
    return f"{n:016x}"


def _mark(store: SessionStore, n: int, mark: str | None = None) -> str | None:
    """One whole turn of session n; returns the mark its conversation carried before (None: a
    new conversation) and leaves `mark` on it."""
    with store.turn(_sid(n)) as session:
        before = session.last_rolled_id
        if mark is not None:
            session.last_rolled_id = mark
        return before


def test_the_ttl_counts_from_the_end_of_the_last_turn():
    clock = Clock()
    store = SessionStore(clock=clock)
    with store.turn(_sid(1)) as session:
        session.last_rolled_id = "kept"
        clock.now += 500.0                         # the turn took a while
    ended = clock.now
    clock.now = ended + TTL_S                      # exactly the TTL: not yet over it
    assert _sid(1) in store and len(store) == 1
    clock.now = ended + TTL_S + 0.5
    assert _sid(1) not in store and len(store) == 0
    assert _mark(store, 1) is None                 # a new conversation


def test_a_turn_longer_than_the_ttl_keeps_its_session_for_another_ttl():
    clock = Clock()
    store = SessionStore(clock=clock)
    with store.turn(_sid(1)) as session:
        session.last_rolled_id = "long"
        clock.now += 3 * TTL_S
        assert _mark(store, 2, "other") is None    # another session's turn expires nothing busy
        assert _sid(1) in store
    clock.now += TTL_S                             # a full TTL after the turn ended
    assert _sid(1) in store
    assert _mark(store, 1) == "long"               # and this turn starts the count again
    clock.now += TTL_S
    assert _sid(1) in store and _sid(2) not in store
    clock.now += 1.0
    assert _sid(1) not in store


def test_a_turn_started_just_inside_the_ttl_is_not_expired_while_it_runs():
    clock = Clock()
    store = SessionStore(clock=clock)
    assert _mark(store, 1, "first") is None
    clock.now = TTL_S                              # not over the TTL: the same conversation
    with store.turn(_sid(1)) as session:
        assert session.last_rolled_id == "first"
        clock.now = TTL_S + 60.0                   # over it, counted from the turn before
        assert _mark(store, 2, "other") is None    # runs the expiry
        assert _sid(1) in store and len(store) == 2
        with pytest.raises(SessionBusy):
            _mark(store, 1)
    assert _mark(store, 1) == "first"
    clock.now += TTL_S
    assert _sid(1) in store
    clock.now += 0.001
    assert _sid(1) not in store


def test_an_idle_session_expires_when_any_turn_or_lookup_comes_after_its_ttl():
    clock = Clock()
    store = SessionStore(clock=clock)
    _mark(store, 1, "a")
    clock.now += 100.0
    _mark(store, 2, "b")
    clock.now = TTL_S + 50.0                       # 1 is over its TTL, 2 is not
    assert len(store) == 2                         # len alone expires nothing
    assert _mark(store, 3, "c") is None
    assert len(store) == 2 and _sid(1) not in store and _sid(2) in store
    assert _mark(store, 2) == "b" and _mark(store, 1) is None


def test_a_failed_turn_frees_its_session_and_counts_as_its_last_use():
    clock = Clock()
    store = SessionStore(clock=clock)
    with pytest.raises(RuntimeError):
        with store.turn(_sid(1)) as session:
            session.last_rolled_id = "half"
            clock.now += 10.0
            raise RuntimeError("the turn failed")
    assert _mark(store, 1) == "half"               # not busy, the conversation is kept
    clock.now += TTL_S
    assert _sid(1) in store
    clock.now += 1.0
    assert _sid(1) not in store


def test_the_lru_order_is_by_when_a_turn_started():
    store = SessionStore(max_sessions=2, clock=Clock())
    with store.turn(_sid(1)) as one:
        one.last_rolled_id = "one"
        _mark(store, 2, "two")                     # starts and ends inside 1's turn
    # 1 ended last, but 2 started last: 1 is the least recently used
    _mark(store, 3, "three")
    assert _sid(1) not in store and _sid(2) in store and _sid(3) in store
    assert _mark(store, 2) == "two"                # 2 is now the most recent
    _mark(store, 4, "four")
    assert _sid(3) not in store and _sid(2) in store and _sid(4) in store


def test_with_every_session_busy_the_store_holds_more_than_its_limit_for_a_while():
    store = SessionStore(max_sessions=1, clock=Clock())
    with store.turn(_sid(1)) as one:
        one.last_rolled_id = "one"
        with store.turn(_sid(2)) as two:           # nothing can be evicted for it
            two.last_rolled_id = "two"
            assert len(store) == 2 and _sid(1) in store and _sid(2) in store
        _mark(store, 3, "three")                   # 2 is free now, 1 still busy
        assert len(store) == 2 and _sid(2) not in store
    assert _mark(store, 3) == "three"              # the next turn trims to the limit
    assert len(store) == 1 and _sid(1) not in store


def test_a_new_session_over_the_limit_evicts_the_oldest_idle_one_not_itself():
    store = SessionStore(max_sessions=2, clock=Clock())
    for n in (1, 2):
        _mark(store, n, str(n))
    with store.turn(_sid(1)):                      # busy, and now the most recent
        _mark(store, 3, "3")                       # evicts 2, the only idle one
        assert _sid(2) not in store and _sid(3) in store and len(store) == 2


def test_a_turn_on_a_forgotten_session_finishes_on_its_own_copy():
    clock = Clock()
    store = SessionStore(clock=clock)
    with store.turn(_sid(1)) as old:
        old.last_rolled_id = "old"
        store.forget(_sid(1))
        assert _sid(1) not in store and len(store) == 0
        with store.turn(_sid(1)) as new:           # not busy: it is another conversation
            assert new is not old and new.last_rolled_id is None
            new.last_rolled_id = "new"
    assert _mark(store, 1) == "new" and len(store) == 1


def test_the_session_handed_to_a_turn_is_the_stored_one():
    store = SessionStore(clock=Clock())
    with store.turn(_sid(1)) as first:
        assert first.id == _sid(1) and first.turns == []
    with store.turn(_sid(1)) as again:
        assert again is first
