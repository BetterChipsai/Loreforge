"""Chat sessions: LRU of 64, 12 h TTL (injectable clock), the session-id format, one turn at a
time per session (429 busy), forgetting, and the turn's LLM budget."""
from __future__ import annotations

import threading

import pytest

from src.api.sessions import MAX_SESSIONS, SESSION_ID, TTL_S, SessionBusy, SessionStore
from src.index import db
from tests._api import LLM, SID, api_config, con_app, serve


class Clock:
    def __init__(self) -> None:
        self.now = 0.0

    def __call__(self) -> float:
        return self.now


def _sid(n: int) -> str:
    return f"{n:016x}"


def test_the_contract_limits():
    assert (MAX_SESSIONS, TTL_S) == (64, 12 * 3600)


def test_lru_evicts_the_least_recently_used():
    store = SessionStore(max_sessions=3, clock=Clock())
    for n in range(3):
        with store.turn(_sid(n)) as s:
            s.last_rolled_id = f"t{n}"
    with store.turn(_sid(0)):                  # 0 is now the most recently used
        pass
    with store.turn(_sid(3)):
        pass
    assert len(store) == 3 and _sid(1) not in store
    assert all(_sid(n) in store for n in (0, 2, 3))
    with store.turn(_sid(0)) as s:
        assert s.last_rolled_id == "t0"        # kept its history


def test_a_session_expires_12h_after_its_last_turn():
    clock = Clock()
    store = SessionStore(clock=clock)
    with store.turn(SID) as s:
        s.last_rolled_id = "t1"
    clock.now += TTL_S - 1
    with store.turn(SID) as s:                 # used again: the TTL starts over
        assert s.last_rolled_id == "t1"
    clock.now += TTL_S + 1
    assert SID not in store
    with store.turn(SID) as s:
        assert s.last_rolled_id is None and s.turns == []      # a new conversation


def test_one_turn_at_a_time_per_session():
    store = SessionStore(clock=Clock())
    with store.turn(SID):
        with pytest.raises(SessionBusy):
            with store.turn(SID):
                pass
        with store.turn(_sid(7)):              # other sessions are not blocked
            pass
    with store.turn(SID):                      # free again once the turn ends
        pass


def test_a_busy_session_is_never_evicted_or_expired():
    clock = Clock()
    store = SessionStore(max_sessions=2, clock=clock)
    with store.turn(_sid(1)):
        with store.turn(_sid(2)):
            pass
        with store.turn(_sid(3)):
            pass
        assert _sid(1) in store and _sid(2) not in store
        clock.now += TTL_S * 2
        assert _sid(1) in store                # still answering: kept
    clock.now += TTL_S + 1
    assert _sid(1) not in store


def test_forget_is_idempotent():
    store = SessionStore(clock=Clock())
    with store.turn(SID):
        pass
    store.forget(SID)
    store.forget(SID)
    assert SID not in store


@pytest.mark.parametrize("sid,ok", [
    ("0123456789ab", True), ("f" * 64, True), ("0123456789a", False), ("f" * 65, False),
    ("0123456789AB", False), ("0123456789ag", False), ("", False), ("0123456789ab\n", False),
])
def test_session_id_format(sid, ok):
    assert bool(SESSION_ID.fullmatch(sid)) is ok


# --- over HTTP ----------------------------------------------------------------------------
@pytest.fixture
def app_client(tmp_path):
    con = db.connect(tmp_path / "idx")
    clock = Clock()
    app = con_app(api_config(tmp_path), con, clock=clock)
    with serve(app) as client:
        yield app, client, clock
    con.close()


@pytest.mark.parametrize("body", [
    {"message": "roll it"}, {"session_id": "short", "message": "roll it"},
    {"session_id": "ABCDEF0123456789", "message": "roll it"},
    {"session_id": SID, "message": ""}, {"session_id": SID, "message": "   \n "},
    {"session_id": SID, "message": "x" * 2001}, {"session_id": SID},
    {"session_id": 1234567890123, "message": "roll it"},
    # The model (ADR-161): always named, as an Ollama name, with a valid think.
    {"session_id": SID, "message": "roll it", "llm": None},
    {"session_id": SID, "message": "roll it", "llm": {"think": True}},
    {"session_id": SID, "message": "roll it", "llm": {"model": "rm -rf /"}},
    {"session_id": SID, "message": "roll it", "llm": {"model": "qwen4", "think": "HIGH!"}},
])
def test_chat_rejects_malformed_bodies(app_client, body):
    _app, client, _clock = app_client
    if "llm" not in body and "message" in body and body.get("session_id") == SID:
        body = {**body, "llm": LLM}                 # each case has one fault: its own
    r = client.post("/api/chat", json=body)
    assert r.status_code == 400 and r.json()["error"] == "invalid", body


def test_a_chat_without_a_model_is_refused(app_client):
    _app, client, _clock = app_client
    r = client.post("/api/chat", json={"session_id": SID, "message": "roll it"})
    assert r.status_code == 400 and r.json() == {"error": "invalid",
                                                 "message": "Invalid llm: field required."}


def test_the_service_never_invents_a_session(app_client):
    app, client, _clock = app_client
    r = client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})
    assert r.status_code == 200 and r.json()["session_id"] == SID
    assert len(app.state.rag.sessions) == 1 and SID in app.state.rag.sessions


def test_a_second_message_while_a_turn_runs_is_busy(app_client, monkeypatch):
    import src.answer.roll as roll

    _app, client, _clock = app_client
    entered, release = threading.Event(), threading.Event()
    real = roll.roll_turn

    def slow(cfg, con, session, message, rng=None):
        entered.set()
        release.wait(10)
        return real(cfg, con, session, message, rng)

    monkeypatch.setattr(roll, "roll_turn", slow)
    results = {}
    t = threading.Thread(target=lambda: results.setdefault("first", client.post(
        "/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})))
    t.start()
    assert entered.wait(10)
    r = client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})
    assert r.status_code == 429 and r.json()["error"] == "busy"
    release.set()
    t.join(10)
    assert results["first"].status_code == 200
    monkeypatch.setattr(roll, "roll_turn", real)
    assert client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM}
                       ).status_code == 200


def test_every_turn_runs_inside_one_llm_budget(app_client, monkeypatch):
    import src.answer.roll as roll
    from src.answer import llm

    _app, client, _clock = app_client
    seen = []
    real = roll.roll_turn

    def spy(cfg, con, session, message, rng=None):
        seen.append(llm.remaining_budget())
        return real(cfg, con, session, message, rng)

    monkeypatch.setattr(roll, "roll_turn", spy)
    client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})
    assert seen and seen[0] is not None and 310 < seen[0] <= 320


def test_delete_forgets_the_session(app_client):
    app, client, _clock = app_client
    client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})
    assert SID in app.state.rag.sessions
    assert client.delete(f"/api/chat/sessions/{SID}").status_code == 204
    assert SID not in app.state.rag.sessions
    r = client.delete(f"/api/chat/sessions/{SID}")                 # idempotent
    assert r.status_code == 204 and r.content == b""
    r = client.delete("/api/chat/sessions/NOT-HEX")
    assert r.status_code == 400 and r.json()["error"] == "invalid"


def test_sessions_expire_on_the_app_clock(app_client):
    app, client, clock = app_client
    client.post("/api/chat", json={"session_id": SID, "message": "roll it", "llm": LLM})
    clock.now += TTL_S + 1
    assert SID not in app.state.rag.sessions
