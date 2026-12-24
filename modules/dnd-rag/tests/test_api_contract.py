"""The real app answers every contract endpoint in the shape of its fixture (contract/*.json).

Shape rule (contract/README.md, "Fixtures"): every key of a fixture is present with the same
JSON type (int and float are both "number"). A value may be null only at the JSON paths
NULLABLE declares for that fixture — the README's "or null" fields — and a non-null value there
has the declared type (and, where NULLABLE gives a template, its shape). Every element of a list
is checked, against the fixture's first element; an empty fixture list borrows its element from
a sibling fixture (BORROW). Every `null` in a fixture must be at a declared path, and every
fixture element must fit its list's first one, so the fixtures can't drift from NULLABLE.
Leniencies: OPAQUE subtrees, MAPS. PNG endpoints: image/png with the PNG magic; the zip: a valid
zip of JSON files.
"""
from __future__ import annotations

import copy
import io
import json
import re
import threading
import zipfile
from pathlib import Path

import pytest

from src.api.app import OPEN_FAILED
from src.api.jobs import JobFailed
from src.ingest.ids import file_slug
from tests._api import BESTIARY, LLM, SID, library, make_app, pdf_bytes, serve

CONTRACT = Path(__file__).resolve().parent.parent / "contract"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
FIXTURES = sorted(p.name for p in CONTRACT.glob("*.json"))


def fixture(name: str):
    return json.loads((CONTRACT / name).read_text(encoding="utf-8"))


# The paths that may be null, per fixture, with what a non-null value is: a JSON type name, or a
# template whose shape it has. `[*]` is every element of a list. Keep in step with the README.
_ROLL_HIT = fixture("chat.roll.json")
_ENTITY = fixture("entity.json")["entity"]
_LOOKUP = {"$.citation": "string", "$.resolved_from": "string", "$.entity": _ENTITY,
           "$.entity.cr": "number", "$.candidates[*].cr": "number"}
_ROLL = {"$.table": _ROLL_HIT["table"], "$.value": "number", "$.source": _ROLL_HIT["source"],
         "$.rows[*].page": "number", "$.options[*].die": "string"}
_JOB = {"entities": "number", "error": "string", "finished_at": "number",
        "duplicate_of": "string"}
NULLABLE: dict[str, dict] = {
    "status.json": {"$.stats": "object", "$.ingest.running": "string",
                    "$.llm.model_ready": "boolean"},
    "lookup.statblock.json": _LOOKUP, "lookup.disambiguation.json": _LOOKUP,
    "lookup.not_found.json": _LOOKUP, "lookup.field.json": _LOOKUP,
    "entity.json": {"$.entity.cr": "number"},
    "chat.answer.json": {"$.sources[*].page": "number"},
    "chat.suggestion.json": {"$.suggestions[*].cr": "number", "$.roll": "chat.roll.json",
                             **{f"$.roll{p[1:]}": t for p, t in _ROLL.items()}},
    "chat.roll.json": _ROLL, "chat.roll_clarify.json": _ROLL,
    "job.queued.json": {f"$.{k}": t for k, t in _JOB.items()},
    "job.done.json": {f"$.{k}": t for k, t in _JOB.items()},
    "jobs.json": {f"$.jobs[*].{k}": t for k, t in _JOB.items()},
    "error.json": {},
    "foundry.entity.json": {},
}
# Empty lists in a fixture whose element shape another fixture shows: (fixture, path) -> where
# to borrow the element from.
_ROLL_LISTS = {"$.rows": "chat.roll.json", "$.options": "chat.roll_clarify.json",
               "$.excluded": "chat.roll_clarify.json", "$.alternatives": "chat.roll.json"}
BORROW = {
    **{(name, "$.candidates"): "lookup.disambiguation.json"
       for name in ("lookup.statblock.json", "lookup.field.json")},
    **{(name, path): src for name in ("chat.roll.json", "chat.roll_clarify.json")
       for path, src in _ROLL_LISTS.items()},
}
# Subtrees whose content is not part of the interface: Foundry's own document under `flags`
# (the fixture carries a "loreforge-fixture" marker; the service writes flags["dnd-rag"]), and
# a lookup's free-form `data` ("may be ignored").
OPAQUE = {"$.flags", "$.data"}
# Objects whose keys are data (entity kinds), not fields: every value has the fixture's type.
MAPS = {"$.stats.by_kind"}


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


def _get(doc, path: str):
    for part in path[2:].split("."):
        doc = doc[part]
    return doc


def expected(name: str):
    """The fixture with its empty lists filled from BORROW (one element each)."""
    doc = copy.deepcopy(fixture(name))
    for (fname, path), src in BORROW.items():
        if fname == name and not _get(doc, path):
            parent, key = path.rsplit(".", 1)
            (_get(doc, parent) if parent != "$" else doc)[key] = [_get(fixture(src), path)[0]]
    return doc


def _pattern(path: str) -> str:
    return re.sub(r"\[\d+\]", "[*]", path)


def assert_shape(expect, actual, nullable: dict, path: str = "$") -> None:
    """`actual` has the shape of `expect` (see the module doc); `nullable` is NULLABLE[...]."""
    pattern = _pattern(path)
    if pattern in nullable:
        if actual is None:
            return
        if expect is None:                           # the fixture shows null: use the declared
            want = nullable[pattern]
            if isinstance(want, str) and want.endswith(".json"):
                want = expected(want)
            if isinstance(want, str):
                assert json_type(actual) == want, f"{path}: expected {want} or null, got " \
                                                  f"{json_type(actual)} ({actual!r:.80})"
                return
            expect = want
    assert expect is not None, f"{path}: null in a fixture at an undeclared path"
    assert actual is not None, f"{path}: null where the contract allows none"
    assert json_type(actual) == json_type(expect), \
        f"{path}: expected {json_type(expect)}, got {json_type(actual)} ({actual!r:.80})"
    if path in OPAQUE:
        return
    if path in MAPS:
        want = {json_type(v) for v in expect.values()}
        assert {json_type(v) for v in actual.values()} <= want, f"{path}: {actual!r:.80}"
        return
    if isinstance(expect, dict):
        for k, v in expect.items():
            assert k in actual, f"{path}: missing key {k!r}"
            assert_shape(v, actual[k], nullable, f"{path}.{k}")
    elif isinstance(expect, list):
        assert expect or not actual, f"{path}: the fixture's list is empty; nothing to check " \
                                     "its elements against (add a BORROW)"
        for i, item in enumerate(actual):
            assert_shape(expect[0], item, nullable, f"{path}[{i}]")


def check(response, name: str, status: int = 200) -> dict:
    assert response.status_code == status, response.text
    assert response.headers["content-type"].startswith("application/json")
    body = response.json()
    assert_shape(expected(name), body, NULLABLE[name])
    return body


def check_png(response) -> None:
    assert response.status_code == 200, response.text
    assert response.headers["content-type"] == "image/png"
    assert response.content.startswith(PNG_MAGIC)


def _nulls(doc, path: str = "$"):
    if doc is None:
        yield path
    elif path in OPAQUE:
        return
    elif isinstance(doc, dict):
        for k, v in doc.items():
            yield from _nulls(v, f"{path}.{k}")
    elif isinstance(doc, list):
        for i, v in enumerate(doc):
            yield from _nulls(v, f"{path}[{i}]")


@pytest.mark.parametrize("name", FIXTURES)
def test_every_fixture_null_is_declared_and_every_element_fits(name):
    assert name in NULLABLE, f"{name}: declare its nullable paths (even none)"
    undeclared = [p for p in _nulls(fixture(name)) if _pattern(p) not in NULLABLE[name]]
    assert undeclared == [], f"{name}: null at paths the README doesn't allow: {undeclared}"
    assert_shape(expected(name), fixture(name), NULLABLE[name])   # every element vs the first


def test_the_shape_checker_itself():
    nullable = {"$.d": "number", "$.b[*].n": "string"}
    assert_shape({"a": 1, "b": [{"c": "x", "n": None}], "d": None},
                 {"a": 2.5, "b": [{"c": "y", "n": "s"}, {"c": "z", "n": None}], "d": 3,
                  "extra": True}, nullable)
    for bad in ({}, {"a": "1"}, {"a": None}):                     # missing, wrong type, null
        with pytest.raises(AssertionError):
            assert_shape({"a": 1}, bad, {})
    with pytest.raises(AssertionError):                           # a later element is checked
        assert_shape({"a": [{"b": True}]}, {"a": [{"b": True}, {"b": 1}]}, {})
    with pytest.raises(AssertionError):                           # declared type is enforced
        assert_shape({"d": None}, {"d": "3"}, nullable)
    with pytest.raises(AssertionError):                           # nullable per path only
        assert_shape({"x": {"d": 1}}, {"x": {"d": None}}, nullable)
    with pytest.raises(AssertionError):                           # an error code is never null
        assert_shape(fixture("error.json"), {"error": None, "message": "m"}, {})
    with pytest.raises(AssertionError):                           # nothing to compare against
        assert_shape({"a": []}, {"a": [1]}, {})
    assert_shape({"a": [{"b": True}]}, {"a": []}, {})
    assert expected("chat.roll.json")["options"] == [fixture("chat.roll_clarify.json")[
        "options"][0]]
    assert (CONTRACT / "page.png").read_bytes().startswith(PNG_MAGIC)
    assert zipfile.ZipFile(CONTRACT / "foundry-library.zip").testzip() is None


DUPLICATE = "Example Bestiary Copy.pdf"


@pytest.fixture
def api(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    release = threading.Event()

    def runner(job):                     # the real ingest needs the models; this is the job API
        release.wait(10)
        if job.files == ["Broken Scan.pdf"]:
            raise JobFailed(OPEN_FAILED)
        if job.files == [DUPLICATE]:
            return {"entities": 0, "duplicate_of": BESTIARY}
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
    assert body["llm"] == {"enabled": False, "available": False, "model_ready": None}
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
        return client.post("/api/chat", json={"session_id": sid, "message": message, "llm": LLM})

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
    others = [check(client.put(f"/api/books/{name}", content=pdf_bytes()), "job.queued.json",
                    202)["id"] for name in ("Broken%20Scan.pdf", "Example%20Bestiary%20Copy.pdf")]
    check(client.get("/api/jobs"), "jobs.json")
    release.set()
    app = client.app
    for _ in range(200):
        if all(app.state.rag.jobs.get(i)["status"] in ("done", "error")
               for i in [queued["id"], *others]):
            break
        threading.Event().wait(0.02)
    done = check(client.get(f"/api/jobs/{queued['id']}"), "job.done.json")
    assert done["status"] == "done" and done["entities"] == 42 and done["finished_at"]
    assert done["duplicate_of"] is None
    failed = check(client.get(f"/api/jobs/{others[0]}"), "job.done.json")
    assert failed["status"] == "error" and failed["error"] == OPEN_FAILED
    dup = check(client.get(f"/api/jobs/{others[1]}"), "job.done.json")
    assert dup["status"] == "done" and dup["entities"] == 0 and dup["duplicate_of"] == BESTIARY
    jobs = check(client.get("/api/jobs"), "jobs.json")["jobs"]     # every element checked
    assert [j["id"] for j in jobs] == [others[1], others[0], queued["id"]]
