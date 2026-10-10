"""The whole-library Foundry export: built and zipped in the tmp dir, streamed, cleaned up
(also on a dropped download, and a killed process's leftovers at startup), never written to
reports/, one at a time (409)."""
from __future__ import annotations

import asyncio
import io
import json
import threading
import zipfile

import pytest

from src.api.exports import CleanupFileResponse, LibraryExport
from tests._api import library, make_app, serve


@pytest.fixture
def env(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    app = make_app(lib)
    with serve(app) as client:
        yield app, client, lib.cfg


def _tree(path) -> list[str]:
    return sorted(p.relative_to(path).as_posix() for p in path.rglob("*")) if path.exists() \
        else []


def test_the_zip_holds_one_json_per_book_and_nothing_is_left_behind(env):
    _app, client, cfg = env
    reports_before = _tree(cfg.reports_dir)
    r = client.get("/api/foundry/library.zip")
    assert r.status_code == 200 and r.headers["content-type"] == "application/zip"
    assert r.headers["content-disposition"] == 'attachment; filename="foundry-library.zip"'
    zf = zipfile.ZipFile(io.BytesIO(r.content))
    assert sorted(zf.namelist()) == ["example-bestiary.json", "tables-road-encounters.json"]
    docs = json.loads(zf.read("example-bestiary.json"))
    assert {d["name"] for d in docs} == {"Ash Wyrmling", "Ash Drake", "Cinder Wisp"}
    assert _tree(cfg.tmp_dir) == []                       # the work dir and the zip are gone
    assert _tree(cfg.reports_dir) == reports_before       # reports/ untouched
    assert not (cfg.reports_dir / "exports").exists()


def test_one_export_at_a_time(env):
    app, client, cfg = env
    export = app.state.rag.export
    entered, release = threading.Event(), threading.Event()
    real = export._export

    def slow(out_dir):
        entered.set()
        release.wait(10)
        return real(out_dir)

    export._export = slow
    first = {}
    t = threading.Thread(target=lambda: first.setdefault("r", client.get(
        "/api/foundry/library.zip")))
    t.start()
    assert entered.wait(10)
    r = client.get("/api/foundry/library.zip")
    assert r.status_code == 409 and r.json()["error"] == "export_running"
    release.set()
    t.join(20)
    assert first["r"].status_code == 200 and not export.running
    export._export = real
    assert client.get("/api/foundry/library.zip").status_code == 200   # the lock was released
    assert _tree(cfg.tmp_dir) == []


def test_a_failed_export_releases_the_lock_and_cleans_up(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)

    def broken(cfg, out_dir):
        (out_dir / "half.json").write_text("[]")
        raise RuntimeError("disk full")

    export = LibraryExport(lib.cfg, exporter=broken)
    with pytest.raises(RuntimeError):
        export.response()
    assert not export.running and _tree(lib.cfg.tmp_dir) == []


def test_a_dropped_download_still_cleans_up(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    export = LibraryExport(lib.cfg)
    response = export.response()
    assert isinstance(response, CleanupFileResponse) and export.running
    assert len(_tree(lib.cfg.tmp_dir)) == 1               # the zip, waiting to be sent

    async def receive():
        return {"type": "http.request", "body": b"", "more_body": False}

    async def send(message):
        if message["type"] == "http.response.body":
            raise OSError("client went away")

    scope = {"type": "http", "method": "GET", "headers": [], "path": "/api/foundry/library.zip"}
    with pytest.raises(OSError):
        asyncio.run(response(scope, receive, send))
    assert not export.running and _tree(lib.cfg.tmp_dir) == []


def test_leftovers_of_a_killed_export_are_swept_at_startup(tmp_path, monkeypatch):
    from src.api.exports import TMP_PREFIX

    lib = library(tmp_path, monkeypatch)
    tmp = lib.cfg.tmp_dir
    tmp.mkdir(parents=True, exist_ok=True)
    (tmp / f"{TMP_PREFIX}k1ll3d.zip").write_bytes(b"PK half a zip")
    (tmp / f"{TMP_PREFIX}w0rk").mkdir()
    (tmp / f"{TMP_PREFIX}w0rk" / "example-bestiary.json").write_text("[]")
    # the tmp dir may be the system temp: nothing without the module's prefix is touched
    (tmp / "foundry-someone-else.zip").write_bytes(b"PK")
    (tmp / "other-tool").mkdir()
    with serve(make_app(lib)) as client:
        assert _tree(tmp) == ["foundry-someone-else.zip", "other-tool"]
        assert client.get("/api/foundry/library.zip").status_code == 200
        assert _tree(tmp) == ["foundry-someone-else.zip", "other-tool"]


def test_the_export_needs_the_index(tmp_path):
    from src.api.app import create_app
    from tests._api import api_config

    gate = threading.Event()
    app = create_app(api_config(tmp_path), snapshot_factory=lambda: gate.wait(10) and None,
                     llm_probe=lambda: False)
    with serve(app, wait=False) as client:
        r = client.get("/api/foundry/library.zip")
        assert r.status_code == 503 and r.json()["error"] == "unavailable"
        gate.set()
