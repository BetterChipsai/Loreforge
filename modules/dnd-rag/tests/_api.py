"""A small invented library and the API app over it, for the API tests. Offline: a real SQLite +
LanceDB index in a temp dir, the bag-of-words FakeEmb from _library, tiny PDFs drawn with
PyMuPDF, no LLM. Every name and text here is made up."""
from __future__ import annotations

import threading
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace

import pymupdf
from fastapi.testclient import TestClient

from src.api.app import create_app
from src.api.state import build_snapshot
from src.config import Config
from src.index import db
from src.index.vectors import VectorStore
from src.ingest.chunk import Passage
from src.ingest.entities import Entity, NamedText, TableRow
from src.ingest.ids import file_slug
from src.retrieve import search
from tests._library import FakeEmb

TOKEN = "test-token-0123456789abcdef-0123456789"
AUTH = {"Authorization": f"Bearer {TOKEN}"}
SID = "0123456789abcdef"
# The model Loreforge names with every chat turn (ADR-161); no test reaches Ollama.
LLM = {"model": "inkling-2-mini:26b-a5b", "think": True}

BESTIARY = "Example Bestiary.pdf"
ROADS = "Tables/Road Encounters.pdf"
VOCAB = ["ash", "wyrmling", "drake", "cinder", "wisp", "breath", "fire", "dragon", "road",
         "encounter", "night", "ember", "heart", "recharge", "cone", "lantern", "cart",
         "creature", "elemental", "save"]


def make_pdf(path: Path, pages: int, texts: dict[int, str] | None = None) -> Path:
    """A `pages`-page PDF; texts: 1-based page -> text drawn on it."""
    path.parent.mkdir(parents=True, exist_ok=True)
    doc = pymupdf.open()
    for n in range(1, pages + 1):
        page = doc.new_page(width=300, height=400)
        page.insert_text((36, 60), (texts or {}).get(n, f"Page {n}"), fontsize=10)
    doc.save(str(path))
    doc.close()
    return path


def pdf_bytes(pages: int = 1, text: str = "An invented page.") -> bytes:
    """A small PDF with `text` on every page (newlines start new lines)."""
    doc = pymupdf.open()
    for _ in range(pages):
        doc.new_page(width=400, height=600).insert_text((20, 40), text, fontsize=9)
    data = doc.tobytes()
    doc.close()
    return data


def _creature(name: str, page: int, **kw) -> Entity:
    slug = name.lower().replace(" ", "-")
    span = kw.pop("raw_span", f"{name}\nAn invented creature.")
    return Entity(id=f"{file_slug(BESTIARY)}-creature-{slug}-p{page}", name=name,
                  kind="creature", source_pdf=BESTIARY, pages=[page],
                  bbox=(10.0, 20.0, 200.0, 300.0), raw_span=span,
                  body_text=kw.pop("body_text", span), **kw)


def _table(name: str, page: int, die: str, rows: list[str]) -> Entity:
    slug = name.lower().replace(" ", "-")
    trows = [TableRow(lo=i, hi=i, text=t) for i, t in enumerate(rows, 1)]
    return Entity(id=f"{file_slug(ROADS)}-table-{slug}-p{page}", name=name, kind="table",
                  source_pdf=ROADS, pages=[page], die=die, rows=trows,
                  raw_span="\n".join(f"{r.lo}  {r.text}" for r in trows),
                  body_text=f"{name}. " + " ".join(rows))


def entities() -> dict[str, Entity]:
    wyrmling = _creature(
        "Ash Wyrmling", 12, size="Small", type="dragon", alignment="unaligned", ac=14,
        ac_text="14 (natural armor)", hp=22, hp_text="22 (4d6 + 8)",
        speeds={"walk": "30 ft.", "fly": "60 ft."},
        abilities={"STR": 14, "DEX": 12, "CON": 14, "INT": 6, "WIS": 10, "CHA": 8},
        senses="darkvision 60 ft., passive Perception 10", languages="understands Draconic",
        cr=2.0, cr_text="2 (450 XP)",
        actions=[NamedText(name="Cinder Breath (Recharge 5-6)",
                           text="The wyrmling exhales a 15-foot cone of warm ash. Each "
                                "creature in it makes a DC 12 Constitution saving throw, "
                                "taking 10 (3d6) fire damage on a failure.")],
        raw_span="Ash Wyrmling\nSmall dragon, unaligned\nArmor Class 14 (natural armor)\n"
                 "Hit Points 22 (4d6 + 8)\nSpeed 30 ft., fly 60 ft.\nChallenge 2 (450 XP)\n"
                 "Cinder Breath (Recharge 5-6). A cone of warm ash; fire damage.",
        body_text="ash wyrmling small dragon cinder breath recharge cone fire")
    drake = _creature("Ash Drake", 13, type="dragon", cr=5.0, ac=16, hp=60,
                      body_text="ash drake large dragon fire breath")
    wisp = _creature("Cinder Wisp", 14, type="elemental", cr=0.5, needs_review=True,
                     body_text="cinder wisp tiny elemental fire ember")
    feat = Entity(id=f"{file_slug(BESTIARY)}-feat-ember-heart-p15", name="Ember Heart",
                  kind="feat", source_pdf=BESTIARY, pages=[15],
                  raw_span="Ember Heart\nAn invented feat.", body_text="ember heart feat")
    road = _table("Road Encounters", 4, "1d8",
                  ["A merchant asks for directions to the nearest town.",
                   "Two pilgrims argue about a map.", "A goat blocks the bridge.",
                   "A tinker offers to mend boots.", "Rain turns the road to mud.",
                   "A courier gallops past.", "A cart with a broken wheel blocks the road.",
                   "Crows circle an empty field."])
    night = _table("Night Road Encounters", 5, "1d6",
                   ["Lanterns bob in the distance, then go out.", "An owl follows you.",
                    "A campfire burns with no one near.", "Distant singing.",
                    "A fox steals a boot.", "Fog rolls in."])
    return {e.name: e for e in (wyrmling, drake, wisp, feat, road, night)}


PASSAGES = [
    (BESTIARY, 12, "The ash wyrmling's cinder breath recharges on a 5 or 6. Creatures in the "
                   "cone make a DC 12 Constitution save against the fire."),
    (BESTIARY, 13, "An ash drake is an older ash wyrmling; its breath is a wider cone of "
                   "fire and ember."),
    (BESTIARY, 14, "A cinder wisp is a tiny fire elemental that drifts after an ember."),
    (ROADS, 4, "Road encounters for travellers: roll a d8 when the party is on the road."),
    (ROADS, 5, "Night road encounters: lantern lights and a lonely cart on the road."),
]


def library(tmp_path: Path, monkeypatch) -> SimpleNamespace:
    """Build the index and the PDFs; patch the embedder. Returns cfg, the entities by name and
    the fake embedder."""
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.index_dir = "pdfs", "index"
    cfg.paths.cache_dir, cfg.paths.reports_dir, cfg.paths.tmp_dir = "index/cache", "reports", \
        "tmp"
    cfg.server.token = TOKEN
    cfg.models.llm.enabled = False                  # no Ollama in tests
    emb = FakeEmb(VOCAB)
    cfg.models.embedding.dim = emb.dim
    ents = entities()
    passages = [Passage(id=f"{file_slug(pdf)}-p{pg}-c0", source_pdf=pdf, page=pg, text=t)
                for pdf, pg, t in PASSAGES]
    con = db.connect(cfg.index_dir)
    db.insert_passages(con, passages)
    for e in ents.values():
        db.upsert_entity(con, e)
        for alias in {e.name, *e.aliases}:
            db.upsert_alias(con, alias, e.id, "generated")
    db.record_file(con, BESTIARY, "a" * 64, "pymupdf", 4, "now", source_tier="homebrew")
    db.record_file(con, ROADS, "b" * 64, "pymupdf", 2, "now", source_tier="homebrew")
    con.commit()
    con.close()
    vs = VectorStore(cfg)
    vs.add("passage", [(p.id, p.text, emb.vec(p.text)) for p in passages])
    names = [f"{e.name}. {' '.join(e.aliases)}" for e in ents.values()]
    bodies = [e.body_text or e.raw_span for e in ents.values()]
    vs.add("name", [(e.id, n, emb.vec(n)) for e, n in zip(ents.values(), names, strict=True)])
    vs.add("body", [(e.id, b, emb.vec(b)) for e, b in zip(ents.values(), bodies, strict=True)])
    make_pdf(cfg.pdf_dir / BESTIARY, 15, {12: "Ash Wyrmling", 13: "Ash Drake"})
    make_pdf(cfg.pdf_dir / ROADS, 5, {4: "Road Encounters", 5: "Night Road Encounters"})
    monkeypatch.setattr(search, "embedder", lambda _cfg: emb)
    return SimpleNamespace(cfg=cfg, ents=ents, emb=emb)


def make_app(lib: SimpleNamespace, **kw):
    kw.setdefault("snapshot_factory", lambda: build_snapshot(lib.cfg))
    kw.setdefault("llm_probe", lambda: False)
    return create_app(lib.cfg, **kw)


def api_config(tmp_path: Path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.index_dir, cfg.paths.tmp_dir = "pdfs", "index", "tmp"
    cfg.server.token = TOKEN
    return cfg


def con_app(cfg: Config, con, **kw):
    """The app serving a bare SQLite connection (a roll or lookup turn needs nothing else).
    The connection stays the caller's: the snapshot has no close."""
    from src.api.state import Snapshot

    kw.setdefault("llm_probe", lambda: False)
    return create_app(cfg, snapshot_factory=lambda: Snapshot(
        index=SimpleNamespace(con=con), resolver=None, books={}), **kw)


@contextmanager
def serve(app, *, auth: bool = True, raise_server_exceptions: bool = True,
          wait: bool = True) -> Iterator[TestClient]:
    """A TestClient with the lifespan running (worker, index loader), the token set and —
    unless `wait` is False — the index loaded."""
    earlier = set(threading.enumerate())
    try:
        with TestClient(app, raise_server_exceptions=raise_server_exceptions) as client:
            if auth:
                client.headers.update(AUTH)
            if wait:
                assert app.state.rag.holder.wait_ready(20), "the index did not load"
            yield client
    finally:
        # the server does not wait for a loader still inside its factory: let it finish here,
        # or the failure it logs lands in whichever test runs next
        for thread in threading.enumerate():
            if thread.name == "rag-index-loader" and thread not in earlier:
                thread.join(15)
