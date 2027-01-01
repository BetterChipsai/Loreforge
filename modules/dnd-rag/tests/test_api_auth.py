"""Bearer-token authentication, the error shape of FastAPI's own failures, the removed UI and
docs, and `rag serve` refusing to start without a token."""
from __future__ import annotations

from pathlib import Path

import pytest
from typer.testing import CliRunner

from src.api import auth
from src.api.app import create_app
from src.api.auth import AuthConfigError, serve_token, token_matches
from src.api.contract import CONTRACT_VERSION, HEADER
from src.config import Config
from src.index import db
from tests._api import AUTH, TOKEN, api_config, con_app, serve


@pytest.fixture
def client(tmp_path):
    con = db.connect(tmp_path / "idx")
    with serve(con_app(api_config(tmp_path), con), auth=False) as c:
        yield c
    con.close()


def test_health_needs_no_token(client):
    r = client.get("/health")
    assert r.status_code == 200 and r.json() == {"status": "ok"}
    r = client.head("/health")
    assert r.status_code == 200 and r.content == b""


@pytest.mark.parametrize("headers", [
    {}, {"Authorization": ""}, {"Authorization": "Bearer"}, {"Authorization": "Bearer wrong"},
    {"Authorization": f"Bearer {TOKEN}x"}, {"Authorization": f"Bearer {TOKEN[:-1]}"},
    {"Authorization": f"Basic {TOKEN}"}, {"Authorization": TOKEN}, {"X-Token": TOKEN},
])
def test_a_missing_or_wrong_token_is_401(client, headers):
    for method, path in (("GET", "/api/status"), ("GET", "/api/ask?q=x"),
                         ("POST", "/api/chat"), ("GET", "/no/such/path"),
                         ("GET", "/health/extra"), ("POST", "/health"),
                         ("PUT", "/api/books/x.pdf")):
        r = client.request(method, path, headers=headers)
        assert r.status_code == 401, (method, path)
        assert r.json() == {"error": "unauthorized",
                            "message": "A valid bearer token is required."}
        assert r.headers["www-authenticate"].startswith("Bearer")


def test_every_answer_carries_the_contract_version(client):
    readme = (Path(__file__).parents[1] / "contract" / "README.md").read_text(encoding="utf-8")
    assert readme.startswith(f"# Service contract v{CONTRACT_VERSION} ")
    for path, headers in (("/health", {}), ("/api/status", AUTH), ("/api/status", {}),
                          ("/no/such/path", AUTH), ("/api/ask", AUTH)):
        r = client.get(path, headers=headers)
        assert r.headers[HEADER] == str(CONTRACT_VERSION), (path, r.status_code)


def test_the_token_in_a_query_string_does_not_count(client):
    assert client.get(f"/api/status?token={TOKEN}").status_code == 401


def test_the_right_token_passes(client):
    assert client.get("/api/status", headers=AUTH).status_code == 200
    assert client.get("/api/status", headers={"Authorization": f"bearer {TOKEN}"}
                      ).status_code == 200                       # the scheme is case-insensitive


def test_the_token_is_compared_in_constant_time(monkeypatch):
    calls = []
    real = auth.hmac.compare_digest
    monkeypatch.setattr(auth.hmac, "compare_digest", lambda a, b: calls.append(1) or real(a, b))
    assert token_matches(f"Bearer {TOKEN}", TOKEN) and not token_matches("Bearer x", TOKEN)
    assert len(calls) == 2


@pytest.mark.parametrize("path", ["/", "/docs", "/redoc", "/openapi.json", "/docs/oauth2-redirect",
                                  "/api/version", "/api/stats", "/api/show/x", "/api/source/x",
                                  "/api/export/foundry-all.zip", "/api/ingest/status/abc"])
def test_the_ui_docs_and_old_routes_are_gone(client, path):
    r = client.get(path, headers=AUTH)
    assert r.status_code == 404 and r.json() == {"error": "not_found", "message": "No such path."}


def test_old_post_routes_are_gone(client):
    for path in ("/api/ingest", "/api/chat/reset"):
        assert client.post(path, headers=AUTH).json()["error"] in ("not_found",
                                                                    "method_not_allowed")


def test_framework_errors_have_the_contract_shape(client):
    r = client.get("/api/ask", headers=AUTH)                       # q missing: was a 422
    assert r.status_code == 400 and r.json()["error"] == "invalid" and "q" in r.json()["message"]
    r = client.post("/api/chat", headers={**AUTH, "Content-Type": "application/json"},
                    content=b"{not json")
    assert r.status_code == 400 and r.json() == {"error": "invalid",
                                                 "message": "The request body is not valid JSON."}
    r = client.get("/api/chat", headers=AUTH)
    assert r.status_code == 405 and r.json()["error"] == "method_not_allowed"
    assert r.headers["allow"] == "POST"                           # the contract promises it


def test_the_app_refuses_to_exist_without_a_token(tmp_path):
    cfg = Config()
    cfg.root = tmp_path
    with pytest.raises(AuthConfigError):
        create_app(cfg)
    cfg.server.token = "short"
    with pytest.raises(AuthConfigError):
        create_app(cfg)
    assert create_app(cfg, insecure_no_auth=True) is not None


def test_serve_token_rules():
    good = "g" * 32
    assert serve_token(good, "0.0.0.0") == good
    assert serve_token(good, "0.0.0.0", insecure_no_auth=True) == good   # a token always wins
    for token in (None, "", "s" * 31):
        with pytest.raises(AuthConfigError):
            serve_token(token, "127.0.0.1")
        for host in ("127.0.0.1", "::1", "localhost", "[::1]", "127.0.0.2"):
            assert serve_token(token, host, insecure_no_auth=True) is None
        for host in ("0.0.0.0", "::", "192.168.1.5", "rag", "example.org"):
            with pytest.raises(AuthConfigError):
                serve_token(token, host, insecure_no_auth=True)


def _serve_cli(monkeypatch, tmp_path, token, args):
    import uvicorn

    import src.cli as cli

    cfg = Config()
    cfg.root = tmp_path
    cfg.server.token = token
    monkeypatch.setattr(cli, "load_config", lambda: cfg)
    runs = []
    monkeypatch.setattr(uvicorn, "run", lambda app, **kw: runs.append((app, kw)))
    res = CliRunner().invoke(cli.app, ["serve", *args])
    return res, runs


def test_rag_serve_refuses_to_start_without_a_token(monkeypatch, tmp_path):
    res, runs = _serve_cli(monkeypatch, tmp_path, None, [])
    assert res.exit_code == 2 and runs == []
    assert "RAG_TOKEN is not set" in res.output
    res, runs = _serve_cli(monkeypatch, tmp_path, "too-short", ["--host", "0.0.0.0"])
    assert res.exit_code == 2 and runs == [] and "too short" in res.output
    res, runs = _serve_cli(monkeypatch, tmp_path, None,
                           ["--insecure-no-auth", "--host", "0.0.0.0"])
    assert res.exit_code == 2 and runs == [] and "loopback" in res.output


def test_rag_serve_starts_with_a_token_or_insecurely_on_loopback(monkeypatch, tmp_path):
    from fastapi.testclient import TestClient

    res, runs = _serve_cli(monkeypatch, tmp_path, TOKEN, ["--port", "8123"])
    assert res.exit_code == 0, res.output
    app, kw = runs[0]
    assert kw["host"] == "0.0.0.0" and kw["port"] == 8123
    assert TestClient(app).get("/api/jobs").status_code == 401           # auth is on
    res, runs = _serve_cli(monkeypatch, tmp_path, None,
                           ["--insecure-no-auth", "--host", "127.0.0.1"])
    assert res.exit_code == 0, res.output
    assert "Authentication is disabled" in res.output
    assert TestClient(runs[0][0]).get("/api/jobs").status_code == 200    # dev mode: no auth
