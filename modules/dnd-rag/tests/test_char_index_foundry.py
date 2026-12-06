"""Foundry export dispatch: which kinds get a document, and what a library export writes when
the index also holds kinds that have none. Offline."""
from __future__ import annotations

import json

from src.config import Config
from src.export.foundry import (
    EXPORTABLE_KINDS,
    _doc_id,
    export_library,
    to_foundry_actor,
    to_foundry_document,
    to_foundry_item,
    to_foundry_spell,
    to_foundry_table,
)
from src.index import db
from src.ingest.entities import Entity, TableRow


def _ents() -> list[Entity]:
    return [
        Entity(id="a", name="Mossback Toad", kind="creature", source_pdf="Book A.pdf",
               pages=[3], ac=13, hp=22, cr=0.5, size="Small", type="beast"),
        Entity(id="b", name="Lantern Call", kind="spell", source_pdf="Book A.pdf", pages=[9],
               spell_level=1, school="evocation", raw_span="A lantern answers."),
        Entity(id="f", name="Reed Walker", kind="feat", source_pdf="Book A.pdf", pages=[11],
               raw_span="You walk on reeds."),
        Entity(id="c", name="Slate Knife", kind="item", source_pdf="Book-A.pdf", pages=[1],
               item_type="weapon", rarity="common", raw_span="A knife of green slate."),
        Entity(id="t", name="Ferry Tolls", kind="table", source_pdf="Book-A.pdf", pages=[2],
               die="1d2", rows=[TableRow(lo=1, hi=1, text="One coin"),
                                TableRow(lo=2, hi=2, text="Slate Knife", link="c")]),
        Entity(id="s", name="Circle of Reeds", kind="subclass", source_pdf="Only Lore.pdf",
               pages=[4], raw_span="A circle."),
        Entity(id="u", name="Stray Heading", source_pdf="Only Lore.pdf", pages=[5]),
        Entity(id="d", name="Crag Goat", kind="creature", source_pdf="book a.pdf", pages=[7]),
    ]


def test_dispatch_matches_the_per_kind_builders():
    a, b, f, c, t, s, u, _d = _ents()
    assert to_foundry_document(a) == to_foundry_actor(a)
    assert to_foundry_document(b) == to_foundry_spell(b)
    assert to_foundry_document(c) == to_foundry_item(c)
    assert to_foundry_document(t) == to_foundry_table(t)
    assert to_foundry_document(f) == (None, ["feat not exported to Foundry"])
    assert to_foundry_document(s) == (None, ["subclass not exported to Foundry"])
    assert to_foundry_document(u) == (None, ["unknown not exported to Foundry"])
    assert EXPORTABLE_KINDS == {"creature", "spell", "item", "table"}


def test_library_export_skips_kinds_without_a_document(tmp_path):
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    ents = _ents()
    con = db.connect(cfg.index_dir)
    for e in ents:
        db.upsert_entity(con, e)
    con.commit()
    con.close()

    out = tmp_path / "out"
    summary = export_library(cfg, out)
    # a book with nothing exportable is no book; three stems slugify to one name
    assert summary == {"books": 3, "actors": 2, "spells": 1, "items": 1, "tables": 1,
                       "files": [str(out / "book-a.json"), str(out / "book-a-1.json"),
                                 str(out / "book-a-2.json")]}
    assert sorted(p.name for p in out.iterdir()) == [
        "IMPORT.md", "book-a-1.json", "book-a-2.json", "book-a.json"]

    a, b, _f, c, t, _s, _u, d = ents

    def docs(*pairs):
        built = []
        for ent, build in pairs:
            doc = build(ent)[0]
            doc.setdefault("_id", _doc_id(ent.id))
            built.append(doc)
        return json.dumps(built, ensure_ascii=False, indent=2)

    def read(name):
        return (out / name).read_text(encoding="utf-8")

    assert read("book-a.json") == docs((a, to_foundry_actor), (b, to_foundry_spell))
    assert read("book-a-1.json") == docs((c, to_foundry_item), (t, to_foundry_table))
    assert read("book-a-2.json") == docs((d, to_foundry_actor))
    assert "Reed Walker" not in read("book-a.json")
