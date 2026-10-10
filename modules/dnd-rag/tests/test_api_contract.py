"""The real app answers every contract endpoint in the shape of its fixture (contract/*.json).

Shape rule (contract/README.md): every key of a fixture is present with the same JSON type
(int and float are both "number"); `null` in a fixture means "may be anything, null included";
for lists the first elements are compared when both lists are non-empty. Two documented
leniencies (see NULLABLE / OPAQUE). PNG endpoints: image/png with the PNG magic; the zip: a
valid zip of JSON files.
"""
from __future__ import annotations

import io
import json
import threading
import zipfile
from pathlib import Path

import pytest

from src.ingest.ids import file_slug
from tests._api import BESTIARY, SID, library, make_app, pdf_bytes, serve

CONTRACT = Path(__file__).resolve().parent.parent / "contract"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"

# Keys the README documents as "... or null" although a fixture shows a value — plus two it
# is silent on, which the gateway must accept as null too: `resolved_from` (a lookup sets it
# only when it auto-resolved a typo; the fixtures show strings) and a roll option's `die`
# (null when a table has no die).
NULLABLE = {"cr", "page", "table", "source", "entities", "error", "finished_at",
            "resolved_from", "die"}
# Subtrees whose content is not part of the interface: Foundry's own document under `flags`
# (the fixture carries a "loreforge-fixture" marker; the service writes flags["dnd-rag"]), and
# the free-form `data` of a lookup is still compared (it happens to match).
OPAQUE = {"$.flags"}
# Objects whose keys are data (entity kinds), not fields: every value has the fixture's type.
MAPS = {"$.stats.by_kind"}


def fixture(name: str):
    return json.loads((CONTRACT / name).read_text(encoding="utf-8"))


def json_type(v) -> str:
    if v is None:
        return "null"
    if isinstance(v, bool):
        return "boolean"
    if isinstance(v, int | float):
        return "number"
    if isinstance(v, str):
        return "string"
    if isinstance(v, list):
        return "array"
    if isinstance(v, dict):
        return "object"
    raise TypeError(type(v))


def assert_shape(expected, actual, path: str = "$") -> None:
    if expected is None:
        return
    key = path.rsplit(".", 1)[-1].split("[", 1)[0]
    if actual is None and key in NULLABLE:
        return
    assert json_type(actual) == json_type(expected), \
        f"{path}: expected {json_type(expected)}, got {json_type(actual)} ({actual!r:.80})"
    if path in OPAQUE:
        return
    if path in MAPS:
        want = {json_type(v) for v in expected.values()}
        assert {json_type(v) for v in actual.values()} <= want, f"{path}: {actual!r:.80}"
        return
    if isinstance(expected, dict):
        for k, v in expected.items():
            assert k in actual, f"{path}: missing key {k!r}"
            assert_shape(v, actual[k], f"{path}.{k}")
    elif isinstance(expected, list) and expected and actual:
        assert_shape(expected[0], actual[0], f"{path}[0]")


def check(response, name: str, status: int = 200) -> dict:
    assert response.status_code == status, response.text
    assert response.headers["content-type"].startswith("application/json")
    body = response.json()
    assert_shape(fixture(name), body)
    return body


def check_png(response) -> None:
    assert response.status_code == 200, response.text
    assert response.headers["content-type"] == "image/png"
    assert response.content.startswith(PNG_MAGIC)


def test_the_shape_checker_itself():
    assert_shape({"a": 1, "b": [{"c": "x"}], "d": None}, {"a": 2.5, "b": [{"c": "y"}], "d": 3,
                                                       "extra": True})
    with pytest.raises(AssertionError):
        assert_shape({"a": 1}, {})
    with pytest.raises(AssertionError):
        assert_shape({"a": 1}, {"a": "1"})
    with pytest.raises(AssertionError):
        assert_shape({"a": [{"b": True}]}, {"a": [{"b": 1}]})
    assert_shape({"a": [{"b": True}]}, {"a": []})          # an empty list can't be compared
    assert (CONTRACT / "page.png").read_bytes().startswith(PNG_MAGIC)
    assert zipfile.ZipFile(CONTRACT / "foundry-library.zip").testzip() is None


@pytest.fixture
def api(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    release = threading.Event()

    def runner(job):                     # the real ingest needs the models; this is the job API
        release.wait(10)
        return {"entities": 42, "duplicate_of": None}

    app = make_app(lib, job_runner=runner)
    with serve(app) as client:
        yield client, lib, release
        release.set()


def test_health_and_status(api):
    client, _lib, _release = api
    assert client.get("/health").json() == {"status": "ok"}
    body = check(client.get("/api/status"), "status.json")
    assert body["ready"] is True and body["stats"]["entities"] == 6
    assert body["llm"] == {"enabled": False, "model": "qwen2.5:14b-instruct-q4_K_M",
                           "available": False}
    assert body["ingest"] == {"running": None, "queued": 0} and body["max_upload_mb"] == 1536


@pytest.mark.parametrize("q,name,kind", [
    ("ash wyrmling", "lookup.statblock.json", "statblock"),
    ("ash", "lookup.disambiguation.json", "disambiguation"),
    ("grskvel doombeast", "lookup.not_found.json", "not_found"),
    ("ash wyrmling swim speed", "lookup.field.json", "field"),
])
def test_ask(api, q, name, kind):
    client, _lib, _release = api
    body = check(client.get("/api/ask", params={"q": q}), name)
    assert body["kind"] == kind
    if body["entity"]:
        assert body["entity"]["book_id"] == file_slug(BESTIARY) == "example-bestiary-a34e3167"
        assert body["entity"]["exportable"] is True


def test_entity_source_and_pages(api):
    client, lib, _release = api
    w = lib.ents["Ash Wyrmling"]
    body = check(client.get(f"/api/entities/{w.id}"), "entity.json")
    assert body["entity"]["id"] == w.id and body["citation"] == "[Example Bestiary.pdf p.12]"
    check_png(client.get(f"/api/entities/{w.id}/source"))
    check_png(client.get(f"/api/entities/{w.id}/source", params={"page": 12}))
    check_png(client.get(f"/api/books/{body['entity']['book_id']}/pages/1"))
    check(client.get("/api/entities/no-such-entity"), "error.json", 404)


def test_foundry(api):
    client, lib, _release = api
    r = client.get(f"/api/entities/{lib.ents['Ash Wyrmling'].id}/foundry")
    body = check(r, "foundry.entity.json")
    assert body["type"] == "npc" and body["system"]["attributes"]["hp"]["formula"] == "4d6 + 8"
    assert r.headers["content-disposition"] == \
        f'attachment; filename="{lib.ents["Ash Wyrmling"].id}.foundry.json"'
    r = client.get("/api/foundry/library.zip")
    assert r.status_code == 200 and r.headers["content-type"] == "application/zip"
    assert r.headers["content-disposition"] == 'attachment; filename="foundry-library.zip"'
    zf = zipfile.ZipFile(io.BytesIO(r.content))
    assert zf.testzip() is None
    names = zf.namelist()
    assert set(zipfile.ZipFile(CONTRACT / "foundry-library.zip").namelist()) <= set(names)
    assert all(n.endswith(".json") and isinstance(json.loads(zf.read(n)), list) for n in names)


def test_chat_turns(api):
    client, _lib, _release = api

    def say(message: str, sid: str = SID):
        return client.post("/api/chat", json={"session_id": sid, "message": message})

    body = check(say("how does the ash wyrmling's cinder breath recharge?"), "chat.answer.json")
    assert body["mode"] == "answer" and body["sources"][0]["book_id"] == file_slug(BESTIARY)
    body = check(say("suggest a fire elemental ember", SID + "01"), "chat.suggestion.json")
    assert body["mode"] == "suggestion" and body["kind"] == "suggestion" and body["suggestions"]
    body = check(say("roll on an encounters table", SID + "02"), "chat.roll_clarify.json")
    assert body["outcome"] == "clarify" and len(body["options"]) == 2
    body = check(say("roll the 1st one", SID + "02"), "chat.roll.json")
    assert body["outcome"] == "hit" and body["source"]["entity_id"] == body["table"]["id"]
    assert client.delete(f"/api/chat/sessions/{SID}02").status_code == 204


def test_uploads_and_jobs(api):
    client, _lib, release = api
    assert client.post("/api/books/preflight",
                       json={"name": "New Grimoire.pdf", "size": 1000}).status_code == 204
    data = pdf_bytes()
    r = client.put("/api/books/New%20Grimoire.pdf", content=data,
                   headers={"Content-Type": "application/pdf"})
    queued = check(r, "job.queued.json", 202)
    assert queued["files"] == ["New Grimoire.pdf"] and queued["status"] in ("queued", "running")
    assert r.headers["location"] == f"/api/jobs/{queued['id']}"
    check(client.get("/api/jobs"), "jobs.json")
    release.set()
    app = client.app
    for _ in range(200):
        if app.state.rag.jobs.get(queued["id"])["status"] == "done":
            break
        threading.Event().wait(0.02)
    done = check(client.get(f"/api/jobs/{queued['id']}"), "job.done.json")
    assert done["status"] == "done" and done["entities"] == 42 and done["finished_at"]
    check(client.get("/api/jobs"), "jobs.json")
