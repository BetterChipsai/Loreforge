"""Foundry dnd5e (v5.x) export: activity/spell/item mapping + no fabrication."""
from __future__ import annotations

from src.config import Config
from src.export.foundry import (
    export_library,
    to_foundry_actor,
    to_foundry_document,
    to_foundry_item,
    to_foundry_spell,
)
from src.index import db
from src.ingest.entities import Entity, NamedText


def _dragon() -> Entity:
    return Entity(
        id="x-creature-test-p1", name="Test Dragon", kind="creature", source_pdf="t.pdf",
        pages=[1], ac=16, ac_text="16 (natural armor)", hp=170, hp_text="170 (20d10 + 60)",
        cr=9.0, size="Large", type="dragon", alignment="neutral evil",
        abilities={"STR": 20, "DEX": 15, "CON": 17, "INT": 3, "WIS": 14, "CHA": 8},
        speeds={"walk": "30 ft.", "climb": "30 ft."},
        actions=[
            NamedText(name="Bite", text="Melee Weapon Attack: +7 to hit, reach 5 ft., one "
                      "target. Hit: 16 (2d10 + 5) piercing damage plus 4 (1d8) poison damage "
                      "and the target must succeed on a DC 15 Constitution saving throw."),
            NamedText(name="Multiattack", text="The dragon makes two attacks."),
        ],
    )


def test_activities_parsed():
    actor, unmapped = to_foundry_actor(_dragon())
    assert actor["type"] == "npc"
    assert actor["system"]["attributes"]["ac"]["flat"] == 16
    bite = next(i for i in actor["items"] if i["name"] == "Bite")
    acts = bite["system"]["activities"]
    a = next(iter(acts.values()))
    assert a["type"] == "attack"
    assert a["attack"]["bonus"] == "7"
    dmg_types = [t for p in a["damage"]["parts"] for t in p["types"]]
    assert "piercing" in dmg_types and "poison" in dmg_types
    assert a["save"]["dc"]["formula"] == "15" and a["save"]["ability"] == ["con"]
    # Multiattack has no attack/damage grammar -> stays description-only, honestly reported
    multi = next(i for i in actor["items"] if i["name"] == "Multiattack")
    assert "activities" not in multi["system"]
    assert any("no parseable" in u for u in unmapped)


def test_uses_recharge_and_perday():
    from src.export.foundry import _uses_from
    rech = _uses_from("Fire Breath", "Recharge 5-6. The dragon exhales fire.")
    assert rech["recovery"][0]["period"] == "recharge" and rech["recovery"][0]["formula"] == "5"
    day = _uses_from("Healing (3/Day)", "Regains hp.")
    assert day["max"] == "3" and day["recovery"][0]["period"] == "day"
    assert _uses_from("Bite", "Melee Weapon Attack: +7 to hit.") is None


def test_no_fabrication_when_unparsed():
    ent = Entity(id="y-creature-blank-p1", name="Blank", kind="creature",
                 source_pdf="t.pdf", pages=[1])
    actor, unmapped = to_foundry_actor(ent)
    # nothing invented: no abilities/ac/hp in system, and they're listed as unmapped
    assert "abilities" not in actor["system"]
    assert "ac" in unmapped and "hp" in unmapped


def test_senses_go_under_attributes_not_traits():
    # dnd5e v5.x reads senses from system.attributes.senses (regression: was traits.senses)
    ent = Entity(id="z-creature-x-p1", name="X", kind="creature", source_pdf="t.pdf",
                 pages=[1], ac=15, senses="darkvision 60 ft., passive Perception 12")
    actor, _ = to_foundry_actor(ent)
    senses = actor["system"]["attributes"]["senses"]
    assert senses["ranges"]["darkvision"] == 60 and senses["units"] == "ft"
    assert "senses" not in actor["system"].get("traits", {})


def test_spell_mapping():
    ent = Entity(id="s1", name="Test Bolt", kind="spell", source_pdf="t.pdf", pages=[1],
                 spell_level=3, school="Evocation", casting_time="1 action",
                 spell_range="120 feet", duration="Concentration, up to 1 minute",
                 components="V, S, M (a bit of fur)", raw_span="A bolt of ...")
    doc, unmapped = to_foundry_spell(ent)
    s = doc["system"]
    assert doc["type"] == "spell" and s["level"] == 3 and s["school"] == "evo"
    assert s["activation"] == {"type": "action", "value": 1}
    assert s["range"] == {"value": "120", "units": "ft"}
    assert s["duration"] == {"value": "1", "units": "minute"}
    assert set(s["properties"]) >= {"vocal", "somatic", "material", "concentration"}
    assert s["materials"]["value"] == "a bit of fur"


def test_item_mapping():
    ent = Entity(id="i1", name="Doomblade", kind="item", source_pdf="t.pdf", pages=[1],
                 item_type="weapon (longsword)", rarity="very rare", attunement=True,
                 raw_span="A wicked blade ...")
    doc, _ = to_foundry_item(ent)
    assert doc["type"] == "weapon"
    assert doc["system"]["rarity"] == "veryRare"
    assert doc["system"]["attunement"] == "required"


def test_dispatch_and_skip_feat():
    creat = Entity(id="c1", name="C", kind="creature", source_pdf="t.pdf", pages=[1], ac=10)
    assert to_foundry_document(creat)[0]["type"] == "npc"
    feat = Entity(id="f1", name="F", kind="feat", source_pdf="t.pdf", pages=[1])
    doc, unmapped = to_foundry_document(feat)
    assert doc is None and unmapped


def test_rolltable_text_and_linked():
    from src.export.foundry import _doc_id, to_foundry_document, to_foundry_table
    from src.ingest.entities import TableRow

    ent = Entity(id="t1", name="Forest Events", kind="table", source_pdf="F.pdf", pages=[1],
                 die="1d100", rows=[TableRow(lo=1, hi=1, text="A tome appears."),
                                    TableRow(lo=2, hi=5, text="Goblins attack.")])
    doc, _ = to_foundry_table(ent)
    assert doc["formula"] == "1d100" and len(doc["results"]) == 2
    r0, r1 = doc["results"]
    assert r0["type"] == "text" and r0["description"] == "A tome appears." and r0["range"] == [1, 1]
    assert r1["range"] == [2, 5] and r1["weight"] == 4              # weight = span width
    assert to_foundry_document(ent)[0]["results"][0]["type"] == "text"  # dispatch -> RollTable

    linked = Entity(id="c1", name="Loot", kind="table", source_pdf="L.pdf", pages=[1], die="1d2",
                    rows=[TableRow(lo=1, hi=1, text="Sword", link="item-x")])
    lr = to_foundry_table(linked)[0]["results"][0]
    assert lr["type"] == "document" and lr["documentUuid"] == f"Item.{_doc_id('item-x')}"


def test_export_library_includes_tables(tmp_path):
    from src.ingest.entities import TableRow
    cfg = _cfg(tmp_path)
    con = db.connect(cfg.index_dir)
    db.upsert_entity(con, Entity(id="it", name="Blade", kind="item", source_pdf="Loot.pdf",
                                 pages=[1], item_type="weapon", raw_span="x"))
    db.upsert_entity(con, Entity(id="tb", name="Loot Table", kind="table", source_pdf="Loot.pdf",
                                 pages=[1], die="1d1", rows=[TableRow(lo=1, hi=1, text="Blade",
                                                                      link="it")]))
    con.commit()
    con.close()
    summary = export_library(cfg, tmp_path / "out")
    assert summary["tables"] == 1 and summary["items"] == 1
    import json
    docs = json.loads((tmp_path / "out" / "loot.json").read_text(encoding="utf-8"))
    table = next(d for d in docs if d.get("formula"))
    assert table["results"][0]["type"] == "document"      # links to the exported item


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir = "pdfs"
    cfg.paths.index_dir = "index"
    cfg.paths.reports_dir = "reports"
    (tmp_path / "pdfs").mkdir(parents=True, exist_ok=True)
    return cfg


def test_export_library_one_file_per_book(tmp_path):
    cfg = _cfg(tmp_path)
    con = db.connect(cfg.index_dir)
    db.upsert_entity(con, Entity(id="a", name="Beast", kind="creature", source_pdf="Book A.pdf",
                                 pages=[1], ac=13))
    db.upsert_entity(con, Entity(id="b", name="Zap", kind="spell", source_pdf="Book A.pdf",
                                 pages=[2], spell_level=1, raw_span="x"))
    db.upsert_entity(con, Entity(id="c", name="Blade", kind="item", source_pdf="Book B.pdf",
                                 pages=[1], item_type="weapon", raw_span="x"))
    con.commit()
    con.close()

    out = tmp_path / "out"
    summary = export_library(cfg, out)
    assert summary["books"] == 2
    assert summary["actors"] == 1 and summary["spells"] == 1 and summary["items"] == 1
    files = sorted(p.name for p in out.glob("*.json"))
    assert len(files) == 2  # one per book
    import json
    docs = json.loads((out / "book-a.json").read_text(encoding="utf-8"))
    assert {d["type"] for d in docs} == {"npc", "spell"}  # mixed doc types, each tagged
    assert (out / "IMPORT.md").exists()
