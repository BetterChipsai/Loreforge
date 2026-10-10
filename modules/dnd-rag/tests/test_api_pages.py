"""The page and source renderers open only PDFs inside the PDF dir, whatever path the index
holds (`_pdf_path`): a `..`, an absolute path, a sibling folder sharing the dir's name prefix
and a symlink pointing out are all 404 — as are an unknown book, a page past the end and a page
that isn't one of the entity's."""
from __future__ import annotations

import os

import pytest

from src.index import db
from src.ingest.entities import Entity
from src.ingest.ids import file_slug
from tests._api import BESTIARY, library, make_app, make_pdf, serve

GONE = {"error": "not_found", "message": "The book's PDF is not in the library any more."}


def _escapee(n: int, source_pdf: str) -> Entity:
    return Entity(id=f"outside-creature-escapee-{n}-p1", name=f"Escapee {n}", kind="creature",
                  source_pdf=source_pdf, pages=[1], bbox=(10.0, 10.0, 100.0, 100.0),
                  raw_span="Escapee\nAn invented creature.")


@pytest.fixture
def env(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    root = lib.cfg.pdf_dir
    outside = make_pdf(tmp_path / "outside.pdf", 2)            # next to the PDF dir
    make_pdf(tmp_path / f"{root.name}-evil" / "x.pdf", 2)       # '<pdf dir>-evil/'
    escapes = ["../outside.pdf", f"../{root.name}-evil/x.pdf", str(outside.resolve()),
               "Sub/../../outside.pdf"]
    link = root / "Linked Out.pdf"
    try:
        os.symlink(outside, link)
        escapes.append(link.name)
    except (OSError, NotImplementedError):                     # no symlinks for this user
        link = None
    con = db.connect(lib.cfg.index_dir)
    for n, rel in enumerate(escapes):
        db.upsert_entity(con, _escapee(n, rel))
        db.record_file(con, rel, "c" * 64, "pymupdf", 1, "now")
    con.commit()
    con.close()
    with serve(make_app(lib)) as client:                      # the book map holds the rows
        yield client, lib, escapes, link


def test_an_entity_whose_pdf_escapes_the_library_is_404(env):
    client, _lib, escapes, _link = env
    for n, rel in enumerate(escapes):
        eid = f"outside-creature-escapee-{n}-p1"
        assert client.get(f"/api/entities/{eid}").status_code == 200, rel   # it is indexed
        for params in (None, {"page": 1}):
            r = client.get(f"/api/entities/{eid}/source", params=params)
            assert r.status_code == 404 and r.json() == GONE, (rel, params)


def test_a_book_whose_path_escapes_the_library_is_404(env):
    client, _lib, escapes, _link = env
    for rel in escapes:
        r = client.get(f"/api/books/{file_slug(rel)}/pages/1")
        assert r.status_code == 404 and r.json() == GONE, rel


def test_a_symlink_pointing_out_of_the_library_is_404(env):
    client, _lib, _escapes, link = env
    if link is None:
        pytest.skip("symlinks can't be created here")
    assert link.is_symlink() and link.resolve().is_file()
    r = client.get(f"/api/books/{file_slug(link.name)}/pages/1")
    assert r.status_code == 404 and r.json() == GONE


def test_unknown_books_and_pages_are_404(env):
    client, lib, _escapes, _link = env
    book = file_slug(BESTIARY)
    assert client.get(f"/api/books/{book}/pages/15").status_code == 200      # the last page
    r = client.get(f"/api/books/{book}/pages/16")
    assert r.status_code == 404 and r.json() == {"error": "not_found",
                                                 "message": "The book has no page 16."}
    r = client.get("/api/books/no-such-book-0badc0de/pages/1")
    assert r.status_code == 404 and r.json() == {"error": "not_found",
                                                 "message": "No book with this id."}
    assert client.get(f"/api/books/{book}/pages/0").json()["error"] == "invalid"
    assert client.get("/api/books/Not_A_Slug/pages/1").json()["error"] == "invalid"
    wyrmling = lib.ents["Ash Wyrmling"]                       # pages [12]
    r = client.get(f"/api/entities/{wyrmling.id}/source", params={"page": 13})
    assert r.status_code == 404 and r.json()["error"] == "not_found"


def test_a_book_deleted_from_disk_is_404(env):
    client, lib, _escapes, _link = env
    (lib.cfg.pdf_dir / BESTIARY).unlink()
    r = client.get(f"/api/books/{file_slug(BESTIARY)}/pages/1")
    assert r.status_code == 404 and r.json() == GONE
    r = client.get(f"/api/entities/{lib.ents['Ash Wyrmling'].id}/source")
    assert r.status_code == 404 and r.json() == GONE
