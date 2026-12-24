"""One LLM time budget per chat turn, shared by every LLM call in it (src.answer.llm)."""
from __future__ import annotations

import pytest

from src.answer import llm
from src.config import Config


class Clock:
    def __init__(self) -> None:
        self.now = 1000.0

    def __call__(self) -> float:
        return self.now


class FakeOllama:
    """httpx stand-in: /api/tags answers 200; each chat call takes `durations[i]` seconds
    of the fake clock and records the timeout it was given."""

    def __init__(self, clock: Clock, durations: list[float]):
        self.clock, self.durations = clock, list(durations)
        self.posts: list[float] = []
        self.gets: list[float] = []

    def get(self, url, timeout=None):
        self.gets.append(timeout)
        return type("R", (), {"status_code": 200, "json": lambda self: {"models": []}})()

    def post(self, url, json=None, timeout=None):
        self.posts.append(timeout)
        spent = self.durations.pop(0)
        if spent > timeout:                       # what httpx would do
            self.clock.now += timeout
            raise TimeoutError("read timeout")
        self.clock.now += spent

        class _Resp:
            def raise_for_status(self):
                pass

            def json(self):
                return {"message": {"role": "assistant", "content": '{"picks": []}'}}

        return _Resp()


@pytest.fixture
def ollama(monkeypatch):
    clock = Clock()
    monkeypatch.setattr(llm, "_clock", clock)

    def make(durations):
        fake = FakeOllama(clock, durations)
        monkeypatch.setattr(llm.httpx, "get", fake.get)
        monkeypatch.setattr(llm.httpx, "post", fake.post)
        return fake

    with llm.use_model("inkling-2-mini:26b-a5b", True):    # as an API chat turn names it
        yield clock, make


def _cfg() -> Config:
    cfg = Config()
    cfg.models.llm.enabled = True
    cfg.models.llm.timeout_s = 300.0
    return cfg


def test_without_a_budget_every_call_gets_the_configured_timeout(ollama):
    _clock, make = ollama
    fake = make([10.0, 10.0])
    cfg = _cfg()
    assert llm.remaining_budget() is None
    llm.complete_json(cfg, "s", "p")
    llm.complete_json(cfg, "s", "p")
    assert fake.posts == [300.0, 300.0] and fake.gets == [2.0, 2.0]


def test_the_calls_of_one_turn_share_one_budget(ollama):
    clock, make = ollama
    fake = make([250.0, 1000.0, 5.0])
    cfg = _cfg()
    with llm.turn_budget(320):
        assert llm.complete_json(cfg, "condense", "p") == {"picks": []}     # 250 s spent
        # the second call may only use what is left (70 s) — not another 300 s
        assert llm.complete_json(cfg, "select", "p") is None                 # it timed out
        assert fake.posts == [300.0, 70.0]
        assert clock.now == 1000.0 + 320.0
        # the budget is spent: no further call reaches the backend, and every caller falls back
        assert llm.complete_json(cfg, "s", "p") is None
        assert llm.answer_from_passages(cfg, "q", [("[a.pdf p.1]", "text")]) is None
        assert llm.guarded_answer(cfg, "q", ["span"]) is None
        assert llm.is_available(cfg) is False
        with pytest.raises(llm.BudgetExhausted):
            llm._call_ollama(cfg, "p")
    assert fake.posts == [300.0, 70.0]
    assert llm.remaining_budget() is None                   # the budget ends with the turn


def test_the_availability_probe_counts_against_the_budget(ollama):
    clock, make = ollama
    fake = make([1.0])
    cfg = _cfg()
    with llm.turn_budget(320):
        clock.now += 319.5
        assert llm.is_available(cfg) is True
        assert fake.gets == [0.5]


def test_a_nested_budget_never_extends_the_outer_one(ollama):
    clock, _make = ollama
    with llm.turn_budget(10):
        with llm.turn_budget(320):
            assert llm.remaining_budget() == 10
        clock.now += 4
        assert llm.remaining_budget() == 6


def test_a_suggestion_turn_falls_back_to_retrieval_when_the_budget_is_spent(
        tmp_path, monkeypatch, ollama):
    """A follow-up suggestion turn calls the LLM twice (condense, then select). When the first
    call uses up the budget, the second never reaches the backend and the turn still answers
    from retrieval."""
    from src.answer.suggest import ChatSession, Turn, suggest_turn
    from src.ingest.entities import Entity
    from tests._library import build_index

    _clock, make = ollama
    fake = make([320.0])
    ents = [Entity(id=f"bk-creature-{n.replace(' ', '-')}-p{i}", name=n.title(),
                   kind="creature", source_pdf="bk.pdf", pages=[i], cr=1.0, type="dragon",
                   raw_span=f"{n.title()}, a small dragon of the ember marsh",
                   body_text=f"{n} dragon ember marsh") for i, n in
            enumerate(("ember drake", "ash drake", "soot drake"), 1)]
    idx = build_index(tmp_path, monkeypatch, ["dragon", "ember", "marsh", "drake"],
                      entities=ents)
    cfg = idx.cfg
    cfg.models.llm.enabled = True
    cfg.models.llm.timeout_s = 400.0                  # longer than the whole turn's budget
    session = ChatSession(id="t", turns=[Turn(query="an ember dragon")])
    with llm.turn_budget(320):
        res = suggest_turn(cfg, idx, session, "another ember dragon")
    idx.close()
    assert fake.posts == [320.0]          # the condense call used it all; select never ran
    assert res.kind == "suggestion" and res.suggestions       # ...and retrieval still answers
