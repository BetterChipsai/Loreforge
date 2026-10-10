"""Book uploads: preflight and the streaming PUT — limits, name rules, no overwrite, the PDF
magic, disk space, the queue, the hard-link-less fallback, and that no part file survives a
failure."""
from __future__ import annotations

import errno
import os
import threading
from collections import namedtuple

import pytest

from src.api import uploads as up
from src.index import db
from tests._api import api_config, con_app, pdf_bytes, serve

Usage = namedtuple("Usage", "total used free")
MiB = 1024 * 1024


@pytest.fixture
def env(tmp_path):
    """The app with a job runner that blocks until released (jobs stay visible)."""
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)
    cfg.server.max_upload_mb = 1
    release = threading.Event()
    ran = []

    def runner(job):
        ran.append(job.path)
        release.wait(10)
        return {"entities": 1}

    app = con_app(cfg, con, job_runner=runner)
    with serve(app) as client:
        yield app, client, cfg, ran
        release.set()
    con.close()


def _parts(cfg) -> list[str]:
    inc = cfg.pdf_dir / up.INCOMING
    return sorted(p.name for p in inc.iterdir()) if inc.exists() else []


def _put(client, name: str, body, **headers):
    return client.put(f"/api/books/{name}", content=body, headers=headers)


def test_a_pdf_streams_into_the_library_and_queues_its_ingest(env):
    app, client, cfg, _ran = env
    data = pdf_bytes(pages=3)
    r = _put(client, "New%20Grimoire.pdf", data, **{"Content-Type": "application/pdf"})
    assert r.status_code == 202, r.text
    job = r.json()
    assert job["files"] == ["New Grimoire.pdf"] and job["status"] in ("queued", "running")
    assert (cfg.pdf_dir / "New Grimoire.pdf").read_bytes() == data
    assert _parts(cfg) == []
    assert app.state.rag.jobs.get(job["id"])["files"] == ["New Grimoire.pdf"]


def test_the_body_is_streamed_in_chunks_not_read_whole(env):
    _app, client, cfg, _ran = env
    data = pdf_bytes(pages=2) + b"\n%" + b"x" * (300 * 1024)

    def chunks():
        for i in range(0, len(data), 4096):
            yield data[i:i + 4096]

    r = client.put("/api/books/Chunked.pdf", content=chunks(),
                   headers={"Content-Length": str(len(data))})
    assert r.status_code == 202, r.text
    assert (cfg.pdf_dir / "Chunked.pdf").read_bytes() == data and _parts(cfg) == []


def test_the_size_limit_by_content_length(env):
    _app, client, cfg, _ran = env
    r = client.put("/api/books/Big.pdf", content=iter([b"%PDF-1.4"]),
                   headers={"Content-Length": str(MiB + 1)})
    assert r.status_code == 413 and r.json()["error"] == "too_large"
    assert not (cfg.pdf_dir / "Big.pdf").exists() and _parts(cfg) == []
    r = client.post("/api/books/preflight", json={"name": "Big.pdf", "size": MiB + 1})
    assert r.status_code == 413 and r.json()["error"] == "too_large"
    assert client.post("/api/books/preflight", json={"name": "Big.pdf", "size": MiB}
                       ).status_code == 204


def test_more_bytes_than_declared_are_refused(env):
    # uvicorn/h11 would already cut a body at its Content-Length; the service counts anyway
    _app, client, cfg, _ran = env
    body = b"%PDF-1.4 " + b"y" * 5000
    r = client.put("/api/books/Liar.pdf", content=iter([body[:2000], body[2000:]]),
                   headers={"Content-Length": "2000"})
    assert r.status_code == 413 and r.json()["error"] == "too_large"
    assert not (cfg.pdf_dir / "Liar.pdf").exists() and _parts(cfg) == []


def test_a_body_shorter_than_declared_is_refused(env):
    _app, client, cfg, _ran = env
    r = client.put("/api/books/Short.pdf", content=iter([b"%PDF-1.4 abc"]),
                   headers={"Content-Length": "5000"})
    assert r.status_code == 400 and "shorter" in r.json()["message"]
    assert not (cfg.pdf_dir / "Short.pdf").exists() and _parts(cfg) == []


def test_content_length_is_required_and_well_formed(env):
    _app, client, cfg, _ran = env
    r = client.put("/api/books/Chunky.pdf", content=iter([b"%PDF-1.4 abc"]))   # chunked
    assert r.status_code == 400 and r.json() == {"error": "invalid",
                                                 "message": "Content-Length is required."}
    for bad in ("-5", "1e3", "abc", "0x10", "1 2"):
        r = client.put("/api/books/Chunky.pdf", content=iter([b"%PDF-1.4"]),
                       headers={"Content-Length": bad})
        assert r.status_code == 400 and r.json()["error"] == "invalid", bad
    assert _parts(cfg) == []


@pytest.mark.parametrize("body", [b"hello world, not a pdf", b"%PDX-1.4", b"%PD", b"",
                                  b" %PDF-1.4"])
def test_only_pdfs_are_accepted(env, body):
    _app, client, cfg, _ran = env
    r = _put(client, "Fake.pdf", body)
    assert r.status_code == 400 and r.json() == {"error": "invalid",
                                                 "message": "The file is not a PDF."}
    assert not (cfg.pdf_dir / "Fake.pdf").exists() and _parts(cfg) == []


@pytest.mark.parametrize("name", [
    "", "x.txt", "x.pdf.txt", "pdf", ".pdf", "a/b.pdf", "a\\b.pdf", "nul\x00.pdf", "tab\t.pdf",
    "bell\x07.pdf", "del\x7f.pdf", "c1\x85.pdf", "a<b.pdf", "a>b.pdf", "a:b.pdf", 'a"b.pdf',
    "a|b.pdf", "a?b.pdf", "a*b.pdf", ".hidden.pdf", " lead.pdf", "trail .pdf", "trail..pdf",
    "a..b.pdf", "../up.pdf", "..pdf", "CON.pdf", "con.pdf", "Con.Pdf", "PRN.pdf", "aux.pdf",
    "NUL.pdf", "com1.pdf", "COM9.pdf", "lpt1.pdf", "LPT9.pdf", "con.tar.pdf", "nul .pdf",
    "x" * 177 + ".pdf",
    "ü" * 130 + ".pdf",            # 134 characters, but 264 UTF-8 bytes: too long for Linux
])
def test_bad_names(name):
    assert up.name_problem(name) is not None, name


@pytest.mark.parametrize("name", [
    "New Grimoire.pdf", "x.PDF", "Ünïcødé Böök.pdf", "a.b.pdf", "CONSOLE.pdf", "com10.pdf",
    "com0.pdf", "lpt.pdf", "Monsters & Myths (2nd ed.).pdf", "x" * 176 + ".pdf",
])
def test_good_names(name):
    assert up.name_problem(name) is None, name


@pytest.mark.parametrize("path", ["a..b.pdf", "CON.pdf", "sub%2Fbook.pdf", "back%5Cslash.pdf",
                                  "notes.txt", "%2E%2E%2Fup.pdf", "%20lead.pdf", "q%3F.pdf",
                                  "ctl%01.pdf"])
def test_bad_names_over_http(env, path):
    # the name arrives percent-decoded: '%2F' is a '/' in it, refused as such (not a 404)
    from urllib.parse import unquote

    _app, client, cfg, _ran = env
    r = _put(client, path, pdf_bytes())
    assert r.status_code == 400 and r.json()["error"] == "invalid", (path, r.text)
    r = client.post("/api/books/preflight", json={"name": unquote(path), "size": 9})
    assert r.status_code == 400
    assert _parts(cfg) == [] and [p.name for p in cfg.pdf_dir.iterdir()] == [up.INCOMING]


def test_an_existing_book_is_never_overwritten(env):
    _app, client, cfg, _ran = env
    (cfg.pdf_dir / "Example Bestiary.pdf").write_bytes(b"%PDF-original")
    for name in ("Example%20Bestiary.pdf", "example%20bestiary.PDF", "EXAMPLE%20BESTIARY.pdf"):
        r = _put(client, name, pdf_bytes())
        assert r.status_code == 409 and r.json()["error"] == "exists", name
    r = client.post("/api/books/preflight", json={"name": "example bestiary.pdf", "size": 9})
    assert r.status_code == 409
    assert (cfg.pdf_dir / "Example Bestiary.pdf").read_bytes() == b"%PDF-original"
    assert _parts(cfg) == []
    assert _put(client, "Second.pdf", pdf_bytes()).status_code == 202
    assert _put(client, "second.pdf", pdf_bytes()).status_code == 409   # nor a fresh upload


def test_publish_never_replaces_a_file_that_appears_meanwhile(tmp_path):
    jobs = up.JobQueue(lambda job: {})
    uploads = up.Uploads(tmp_path, jobs, max_bytes=MiB)
    part = tmp_path / "x.part"
    part.write_bytes(b"%PDF-new")
    (tmp_path / "Race.pdf").write_bytes(b"%PDF-first")
    with pytest.raises(up.ApiError) as err:
        uploads._publish(part, "Race.pdf")
    assert err.value.status == 409
    assert (tmp_path / "Race.pdf").read_bytes() == b"%PDF-first"


def test_without_hard_links_it_publishes_by_rename_and_still_never_overwrites(env, monkeypatch):
    _app, client, cfg, _ran = env

    def no_links(src, dst):
        raise OSError(errno.EPERM, "hard links not supported")

    monkeypatch.setattr(os, "link", no_links)
    data = pdf_bytes()
    assert _put(client, "Renamed.pdf", data).status_code == 202
    assert (cfg.pdf_dir / "Renamed.pdf").read_bytes() == data and _parts(cfg) == []
    r = _put(client, "renamed.pdf", pdf_bytes(text="other"))
    assert r.status_code == 409 and (cfg.pdf_dir / "Renamed.pdf").read_bytes() == data
    assert _parts(cfg) == []


def test_a_real_publish_failure_is_no_fallback_and_leaves_no_part(tmp_path, monkeypatch):
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)

    def disk_full(src, dst):
        raise OSError(errno.ENOSPC, "no space left on device")

    monkeypatch.setattr(os, "link", disk_full)
    renames = []
    monkeypatch.setattr(os, "rename", lambda *a: renames.append(a))
    with serve(con_app(cfg, con), raise_server_exceptions=False) as client:
        r = _put(client, "Full.pdf", pdf_bytes())
        assert r.status_code == 500 and r.json()["error"] == "internal"
        assert renames == [] and _parts(cfg) == [] and not (cfg.pdf_dir / "Full.pdf").exists()
        assert client.app.state.rag.jobs.has_room() and client.app.state.rag.jobs.queued() == 0
    con.close()


def test_not_enough_disk_space_is_507(env):
    app, client, cfg, _ran = env
    uploads = app.state.rag.uploads
    uploads._disk_usage = lambda path: Usage(100 * MiB, 0, up.MARGIN + 1000)
    r = client.post("/api/books/preflight", json={"name": "Roomy.pdf", "size": 999})
    assert r.status_code == 204
    r = client.post("/api/books/preflight", json={"name": "Roomy.pdf", "size": 1001})
    assert r.status_code == 507 and r.json()["error"] == "insufficient_storage"
    big = pdf_bytes() + b"z" * 1001
    r = _put(client, "Roomy.pdf", big)
    assert r.status_code == 507 and not (cfg.pdf_dir / "Roomy.pdf").exists()
    assert _parts(cfg) == [] and app.state.rag.jobs.has_room()     # the slot was given back


def test_a_full_queue_is_429_before_any_byte_is_read(env):
    app, client, cfg, _ran = env
    jobs = app.state.rag.jobs
    held = [jobs.reserve() for _ in range(jobs.max_queued)]
    r = client.post("/api/books/preflight", json={"name": "Later.pdf", "size": 10})
    assert r.status_code == 429 and r.json()["error"] == "busy"
    r = _put(client, "Later.pdf", pdf_bytes())
    assert r.status_code == 429 and not (cfg.pdf_dir / "Later.pdf").exists()
    assert _parts(cfg) == []
    jobs.release(held.pop())
    assert _put(client, "Later.pdf", pdf_bytes()).status_code == 202
    for res in held:
        jobs.release(res)


def test_the_queue_holds_eight_waiting_jobs(env):
    app, client, _cfg, ran = env
    codes = [_put(client, f"Book {n}.pdf", pdf_bytes()).status_code for n in range(10)]
    # one job runs (blocked in the runner), eight wait, the tenth upload finds no room
    assert codes == [202] * 9 + [429], codes
    assert app.state.rag.jobs.queued() == 8 and len(ran) == 1


@pytest.mark.parametrize("body", [{"name": "x.pdf", "size": -1}, {"name": "x.pdf", "size": 0},
                                  {"name": "x.pdf", "size": "12"}, {"name": "x.pdf", "size": 1.5},
                                  {"name": "x.pdf", "size": True}, {"size": 12}, {"name": "x.pdf"},
                                  {"name": "x.txt", "size": 12}, {"name": 5, "size": 12}])
def test_preflight_rejects_malformed_bodies(env, body):
    _app, client, _cfg, _ran = env
    r = client.post("/api/books/preflight", json=body)
    assert r.status_code == 400 and r.json()["error"] == "invalid", body


def test_stale_part_files_are_removed_at_startup(tmp_path):
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)
    inc = cfg.pdf_dir / up.INCOMING
    inc.mkdir(parents=True)
    (inc / "dead.part").write_bytes(b"%PDF-half")
    with serve(con_app(cfg, con)):
        assert list(inc.iterdir()) == []
    con.close()


def test_uploads_work_before_the_index_is_ready(tmp_path):
    gate = threading.Event()

    def slow_factory():
        gate.wait(10)
        raise RuntimeError("no index")

    from src.api.app import create_app

    cfg = api_config(tmp_path)
    app = create_app(cfg, snapshot_factory=slow_factory, job_runner=lambda job: {},
                     llm_probe=lambda: False)
    with serve(app, wait=False) as client:
        assert client.get("/api/status").json()["ready"] is False
        assert client.get("/api/ask", params={"q": "x"}).json()["error"] == "unavailable"
        assert _put(client, "Early.pdf", pdf_bytes()).status_code == 202
        gate.set()
