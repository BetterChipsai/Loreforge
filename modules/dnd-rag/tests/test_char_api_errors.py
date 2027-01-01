"""Error responses, whole: the status, the exact body and the complete header set of every way
a request fails — the service's own errors (which carry no header of their own), a wrong method
(which names the allowed one), an unknown path, and a body the framework itself refuses. Every
answer also names the contract's version (`src/api/contract.py`)."""
from __future__ import annotations

import sqlite3
import threading

import pytest

from src.api.app import create_app
from src.api.contract import CONTRACT_VERSION, HEADER
from src.api.errors import ApiError, error_response, invalid, not_found
from src.api.state import NotReady
from tests._api import LLM, SID, api_config, con_app, library, make_app, serve


def _whole(r) -> tuple:
    return r.status_code, r.json(), dict(r.headers)


def _json_headers(body: bytes) -> dict:
    return {"content-length": str(len(body)), "content-type": "application/json"}


def _served_headers(body: bytes) -> dict:
    return {**_json_headers(body), HEADER.lower(): str(CONTRACT_VERSION)}


def _expect(r, status: int, code: str, message: str, **extra_headers) -> None:
    assert r.status_code == status, r.text
    assert r.json() == {"error": code, "message": message}
    # JSONResponse's compact separators; non-ASCII stays as it is
    body = f'{{"error":"{code}","message":"{message}"}}'.encode()
    assert r.content == body
    assert dict(r.headers) == {**_served_headers(body), **extra_headers}


@pytest.fixture
def client(tmp_path):
    con = sqlite3.connect(":memory:", check_same_thread=False)
    cfg = api_config(tmp_path)
    cfg.server.max_upload_mb = 1
    app = con_app(cfg, con, job_runner=lambda job: {"entities": 0})
    with serve(app) as c:
        yield c
    con.close()


def test_an_api_error_is_its_status_code_and_sentence():
    for exc, status, code in ((invalid("Nope."), 400, "invalid"),
                              (not_found("Gone."), 404, "not_found"),
                              (ApiError(409, "exists", "Taken."), 409, "exists"),
                              (NotReady(), 503, "unavailable")):
        assert isinstance(exc, ApiError)
        assert (exc.status, exc.code) == (status, code)
        assert str(exc) == exc.message and exc.args == (exc.message,)
    assert NotReady().message == "The index is still loading. Try again shortly."


def test_the_services_own_errors_carry_no_extra_header(client):
    _expect(client.get("/api/entities/Not_An_Id"), 400, "invalid", "Malformed entity id.")
    _expect(client.get("/api/jobs/0123456789ab"), 404, "not_found", "No job with this id.")
    _expect(client.post("/api/chat", json={"session_id": SID, "message": "   ", "llm": LLM}),
            400, "invalid", "The message is empty.")
    _expect(client.post("/api/books/preflight", json={"name": "Big.pdf", "size": 2 ** 21}),
            413, "too_large", "The upload exceeds the limit of 1 MiB.")
    _expect(client.put("/api/books/notes.txt", content=b"%PDF-1.4"),
            400, "invalid", "The file name must end in .pdf.")


def test_not_ready_is_a_503_without_extra_headers(tmp_path):
    gate = threading.Event()

    def never():
        gate.wait(10)
        raise RuntimeError("no index")

    app = create_app(api_config(tmp_path), snapshot_factory=never, job_runner=lambda job: {},
                     llm_probe=lambda: False)
    with serve(app, wait=False) as c:
        for path in ("/api/ask?q=x", "/api/entities/abc", "/api/foundry/library.zip"):
            _expect(c.get(path), 503, "unavailable",
                    "The index is still loading. Try again shortly.")
        gate.set()


def test_a_second_export_and_a_busy_session_are_plain_errors_too(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    app = make_app(lib)
    with serve(app) as c:
        rag = app.state.rag
        assert rag.export._lock.acquire(blocking=False)
        try:
            _expect(c.get("/api/foundry/library.zip"), 409, "export_running",
                    "Another library export is in progress.")
        finally:
            rag.export._lock.release()
        with rag.sessions.turn(SID):
            _expect(c.post("/api/chat", json={"session_id": SID, "message": "roll a d6", "llm": LLM}),
                    429, "busy", "This chat session is still answering the previous message.")


@pytest.mark.parametrize("method,path,allow", [
    ("GET", "/api/chat", "POST"), ("POST", "/api/status", "GET"),
    ("POST", "/api/books/Some.pdf", "PUT"), ("GET", "/api/books/preflight", "POST"),
    ("GET", "/api/chat/sessions/0123456789abcdef", "DELETE"), ("DELETE", "/api/jobs", "GET"),
])
def test_a_wrong_method_names_the_allowed_one(client, method, path, allow):
    r = client.request(method, path)
    _expect(r, 405, "method_not_allowed", "This method is not allowed on this path.",
            allow=allow)


def test_a_put_on_the_preflight_path_is_an_upload_named_preflight(client):
    _expect(client.put("/api/books/preflight", content=b"%PDF-1.4"),
            400, "invalid", "The file name must end in .pdf.")


def test_a_wrong_method_on_health_lists_both(client):
    _expect(client.post("/health"), 405, "method_not_allowed",
            "This method is not allowed on this path.", allow="GET, HEAD")


def test_an_unknown_path_is_a_plain_404(client):
    _expect(client.get("/api/nothing/here"), 404, "not_found", "No such path.")
    _expect(client.post("/api/nothing"), 404, "not_found", "No such path.")


def test_a_body_that_is_not_utf8_is_a_400_invalid(client):
    r = client.post("/api/chat", content=b'{"session_id": "' + SID.encode()
                    + b'", "message": "\xff"}', headers={"Content-Type": "application/json"})
    _expect(r, 400, "invalid", "The request body could not be read.")


def test_validation_errors_are_400_invalid_without_extra_headers(client):
    _expect(client.post("/api/chat", content=b"{not json",
                        headers={"Content-Type": "application/json"}),
            400, "invalid", "The request body is not valid JSON.")
    r = client.get("/api/ask")
    assert r.status_code == 400 and r.json()["error"] == "invalid"
    assert dict(r.headers) == _served_headers(r.content)


def test_error_response_passes_headers_through_and_defaults_to_none():
    plain = error_response(418, "teapot", "Short and stout.")
    assert plain.status_code == 418
    assert plain.body == b'{"error":"teapot","message":"Short and stout."}'
    assert dict(plain.headers) == _json_headers(plain.body)
    more = error_response(405, "method_not_allowed", "No.", {"Allow": "GET"})
    assert dict(more.headers) == {**_json_headers(more.body), "allow": "GET"}
