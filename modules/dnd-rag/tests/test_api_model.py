"""The language model comes from the caller (ADR-161): every chat turn names it, and the status
says whether the model server has it."""
from __future__ import annotations

import pytest

from src.answer import llm
from src.api import app as api_app
from src.index import db
from tests._api import LLM, SID, api_config, con_app, serve


@pytest.fixture
def make_client(tmp_path):
    con = db.connect(tmp_path / "idx")
    opened = []

    def make(probe, enabled: bool = True):
        cfg = api_config(tmp_path)
        cfg.models.llm.enabled = enabled
        client = serve(con_app(cfg, con, llm_probe=probe))
        opened.append(client)
        return client.__enter__()

    yield make
    for client in opened:
        client.__exit__(None, None, None)
    con.close()


def test_a_turn_asks_the_model_it_names(make_client, monkeypatch):
    seen = []

    def turn(cfg, snap, session, message):
        seen.append(llm.chosen())
        return {"mode": "answer", "kind": "not_found", "text": "", "sources": []}

    monkeypatch.setattr(api_app, "_chat_turn", turn)
    client = make_client(lambda: ["gemma4:12b-it-q4_K_M"])
    body = {"session_id": SID, "message": "what is a wyrmling?",
            "llm": {"model": "gemma4:12b-it-q4_K_M", "think": "low"}}
    assert client.post("/api/chat", json=body).status_code == 200
    assert client.post("/api/chat", json={**body, "llm": LLM}).status_code == 200
    assert seen == [llm.Choice("gemma4:12b-it-q4_K_M", "low"),
                    llm.Choice("inkling-2-mini:26b-a5b", True)]
    assert llm.chosen() is None                       # only for the turn


def test_the_status_says_whether_the_named_model_is_downloaded(make_client):
    client = make_client(lambda: ["inkling-2-mini:26b-a5b", "gemma4:latest"])
    status = lambda **q: client.get("/api/status", params=q).json()["llm"]  # noqa: E731
    assert status(model="inkling-2-mini:26b-a5b") == {"enabled": True, "available": True,
                                                      "model_ready": True}
    assert status(model="gemma4")["model_ready"] is True          # no tag is :latest
    assert status(model="qwen4:35b-a3b-q4_K_M")["model_ready"] is False
    assert status()["model_ready"] is None                        # nothing asked about
    r = client.get("/api/status", params={"model": "not a model"})
    assert r.status_code == 400 and r.json()["error"] == "invalid"


@pytest.mark.parametrize("probe,enabled", [(lambda: None, True), (lambda: True, True),
                                           (lambda: ["qwen4"], False)])
def test_the_status_cannot_say_without_a_model_list(make_client, probe, enabled):
    client = make_client(probe, enabled)
    llm_status = client.get("/api/status", params={"model": "qwen4"}).json()["llm"]
    assert llm_status["model_ready"] is None
    assert llm_status["available"] is (probe() is True)
