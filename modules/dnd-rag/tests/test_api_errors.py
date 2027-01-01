"""The framework's own refusals leave with a status and code from the contract's error table
(contract/README.md, "Errors"), like the service's own errors: a body it cannot parse, an
unknown path, a wrong method, and any status it might raise that nobody planned for. And a
405's `Allow` header reads the same in every process."""
from __future__ import annotations

import logging
import os
import re
import sqlite3
import subprocess
import sys
from http import HTTPStatus
from pathlib import Path

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient
from starlette.exceptions import HTTPException as StarletteHTTPException

from src.api import errors
from tests._api import SID, api_config, con_app, serve

MODULE = Path(__file__).resolve().parents[1]
# every (status, code) row of the contract's error table
CONTRACT = {(int(status), code) for status, code in re.findall(
    r"^\| (\d{3}) \| `(\w+)` \|", (MODULE / "contract" / "README.md").read_text("utf-8"), re.M)}
INSIDE = "starlette internals at /srv/rag/secret"
JSON = {"Content-Type": "application/json"}


@pytest.fixture
def client(tmp_path):
    con = sqlite3.connect(":memory:", check_same_thread=False)
    app = con_app(api_config(tmp_path), con, job_runner=lambda job: {"entities": 0})
    with serve(app) as c:
        yield c
    con.close()


@pytest.fixture
def raising():
    """A bare app with the service's error handlers and one route that raises the HTTP error
    it is asked for, as the framework would."""
    app = FastAPI()
    errors.install(app)

    @app.get("/raise/{status}")
    def _raise(status: int, allow: str | None = None):
        raise StarletteHTTPException(status, detail=INSIDE,
                                     headers={"Allow": allow} if allow else None)

    return TestClient(app)


def test_the_contract_table_was_read():
    assert {(400, "invalid"), (404, "not_found"), (405, "method_not_allowed"),
            (500, "internal")} <= CONTRACT
    assert "http_error" not in {code for _status, code in CONTRACT}


@pytest.mark.parametrize("body", [
    b'{"session_id": "' + SID.encode() + b'", "message": "\xff"}',      # not UTF-8
    b"\x80 not text at all",
    b"[" * 100_000,                                                     # deeper than the parser goes
], ids=["bad-utf8-in-a-string", "not-text", "nested-too-deep"])
def test_a_body_the_framework_cannot_parse_is_a_400_invalid(client, body):
    r = client.post("/api/chat", content=body, headers=JSON)
    assert r.status_code == 400, r.text
    assert r.json() == {"error": "invalid", "message": "The request body could not be read."}
    assert set(r.headers) == {"content-length", "content-type", "x-sourcebooks-contract"}


def test_an_unparsable_preflight_body_is_a_400_invalid_too(client):
    r = client.post("/api/books/preflight", content=b'{"name": "\xff.pdf", "size": 1}',
                    headers=JSON)
    assert (r.status_code, r.json()["error"]) == (400, "invalid")


@pytest.mark.parametrize("status", sorted(s.value for s in HTTPStatus if s >= 300))
def test_whatever_the_framework_raises_leaves_as_a_contract_error(raising, status):
    r = raising.get(f"/raise/{status}")
    assert (r.status_code, r.json()["error"]) in CONTRACT, r.text
    assert set(r.json()) == {"error", "message"}
    assert INSIDE not in r.text                                 # the detail stays inside


def test_the_statuses_the_framework_does_raise_keep_their_own_code(raising):
    assert raising.get("/raise/400").json() == {
        "error": "invalid", "message": "The request body could not be read."}
    assert raising.get("/raise/404").json() == {"error": "not_found", "message": "No such path."}
    r = raising.get("/raise/405", params={"allow": "POST"})
    assert r.json() == {"error": "method_not_allowed",
                        "message": "This method is not allowed on this path."}
    assert r.headers["allow"] == "POST"


@pytest.mark.parametrize("status", [401, 403, 406, 409, 413, 415, 418, 429, 431])
def test_an_unplanned_client_error_is_a_400_invalid_and_logged(raising, caplog, status):
    with caplog.at_level(logging.WARNING, logger="src.api.errors"):
        r = raising.get(f"/raise/{status}")
    assert r.status_code == 400
    assert r.json() == {"error": "invalid", "message": "The request is malformed."}
    assert any(str(status) in rec.getMessage() and INSIDE in rec.getMessage()
               for rec in caplog.records)


@pytest.mark.parametrize("status", [304, 307, 500, 501, 502, 503, 507])
def test_any_other_unplanned_status_is_a_500_internal_and_logged(raising, caplog, status):
    with caplog.at_level(logging.WARNING, logger="src.api.errors"):
        r = raising.get(f"/raise/{status}")
    assert r.status_code == 500
    assert r.json() == {"error": "internal",
                        "message": "The service failed to handle the request."}
    assert any(str(status) in rec.getMessage() for rec in caplog.records)


def test_a_planned_refusal_is_not_logged(raising, caplog):
    with caplog.at_level(logging.DEBUG, logger="src.api.errors"):
        for status in (400, 404, 405):
            raising.get(f"/raise/{status}")
    assert caplog.records == []


# --- the Allow header ---------------------------------------------------------------------
@pytest.mark.parametrize("given,allow", [
    ("HEAD, GET", "GET, HEAD"), ("GET, HEAD", "GET, HEAD"), ("POST", "POST"),
    ("PUT,DELETE ,  GET", "DELETE, GET, PUT"),
])
def test_the_allow_list_is_sorted(given, allow):
    assert errors.sorted_allow(given) == allow


def test_a_405_lists_its_methods_sorted_whatever_order_the_framework_gave(raising):
    for given in ("HEAD, GET", "GET, HEAD"):
        r = raising.get("/raise/405", params={"allow": given})
        assert r.status_code == 405 and r.headers["allow"] == "GET, HEAD"


def test_a_wrong_method_on_health_always_reads_get_head(client):
    for method in ("POST", "PUT", "DELETE"):
        assert client.request(method, "/health").headers["allow"] == "GET, HEAD"


_ALLOW_OF_A_TWO_METHOD_ROUTE = """
from fastapi import FastAPI
from fastapi.testclient import TestClient

from src.api import errors

app = FastAPI()
errors.install(app)
app.add_api_route("/both", lambda: {}, methods=["GET", "HEAD"])
print(TestClient(app).post("/both").headers["allow"])
"""


def test_the_allow_header_is_the_same_in_every_process():
    # the route's methods are a set: under these hash seeds the framework joins them as
    # "GET, HEAD" (1) and "HEAD, GET" (3)
    seen = {}
    for seed in ("1", "3"):
        out = subprocess.run(
            [sys.executable, "-W", "ignore", "-c", _ALLOW_OF_A_TWO_METHOD_ROUTE],
            cwd=MODULE, env={**os.environ, "PYTHONHASHSEED": seed}, capture_output=True,
            text=True, timeout=120, check=True)
        seen[seed] = out.stdout.strip().splitlines()[-1]
    assert seen == {"1": "GET, HEAD", "3": "GET, HEAD"}
