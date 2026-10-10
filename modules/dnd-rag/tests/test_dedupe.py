"""Duplicate-variant detection: variant_key + deterministic post-pass suppression. Offline."""
from __future__ import annotations

import types

from src.config import Config
from src.index import db, ingest
from src.ingest.entities import Entity

_VS = types.SimpleNamespace(delete_entities=lambda ids: None,
                            delete_passages=lambda ids: None)  # no-op vector store


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir = "pdfs"
    cfg.paths.index_dir = "index"
    cfg.paths.cache_dir = "index/cache"
    (tmp_path / "pdfs").mkdir(parents=True, exist_ok=True)
    return cfg


def _seed(cfg, source: str, names: list[str]):
    con = db.connect(cfg.index_dir)
    for n in names:
        db.upsert_entity(con, Entity(id=f"{source}-{n}", name=n, kind="creature",
                                     source_pdf=source, pages=[1]))
    db.record_file(con, source, f"sha-{source}", "pymupdf", len(names), "now")  # distinct files
    con.commit()
    con.close()


def test_variant_key_strips_format_tokens_keeps_content_numbers():
    vk = ingest.variant_key
    base = vk("The Hollowmere Bestiary.pdf")
    assert vk("The Hollowmere Bestiary Spread.pdf") == base
    assert vk("Ballads of the Drowned Bell (300ppi).pdf") == vk("Ballads of the Drowned Bell.pdf")
    assert vk("Mr Quellan High res.pdf") == vk("Mr Quellan Lower Resolution.pdf")
    assert vk("Vossa's Book of Crones - Compressed.pdf") == vk("Vossa's Book of Crones.pdf")
    # the whole Goblin Handbook ×6 family collapses to one key
    goblin = {vk("Complete Goblin Handbook.pdf"),
              vk("Complete Goblin Handbook (with Errata).pdf"),
              vk("Complete Goblin Handbook (with Errata Horizontal).pdf"),
              vk("Complete Goblin Handbook (horizontal spreads).pdf"),
              vk("goblin handbook (final final).pdf"),
              vk("goblin handbook (final final) horizontal.pdf")}
    assert len(goblin) == 1
    # content distinguishers stay distinct (NOT variants)
    assert vk("Beastdex_vol1-10.pdf") != vk("Beastdex_vol1-11.pdf")
    assert vk("Bag of Plunder 1.pdf") != vk("Bag of Plunder 2.pdf")


def test_variant_key_drops_browser_copy_suffix_and_reads_ampersand_as_and():
    vk = ingest.variant_key
    assert vk("Monsters & Myths (1).pdf") == vk("Monsters and Myths.pdf") == "monsters and myths"
    assert vk("Whisker's Wagon (1).pdf") == vk("Whisker's Wagon.pdf")
    assert vk("Hidden Craft of Storytelling (2).pdf") == vk("Hidden Craft of Storytelling.pdf")
    assert vk("Swords&Sorcery Extras.pdf") == vk("Swords and Sorcery Extras.pdf")
    # only a trailing 1-2 digit copy number: a year or a numbered title is content
    assert vk("Tome (2023).pdf") != vk("Tome.pdf")
    assert vk("Tome (1) Maps.pdf") != vk("Tome Maps.pdf")


def test_browser_copy_of_a_book_is_suppressed_not_indexed_twice(tmp_path):
    # regression: 'Monsters & Myths (1).pdf' and 'Monsters and Myths.pdf' were both indexed
    cfg = _cfg(tmp_path)
    _seed(cfg, "Monsters and Myths.pdf", ["Basilisk", "Wyvern", "Kraken"])
    _seed(cfg, "Monsters & Myths (1).pdf", ["Basilisk", "Wyvern", "Kraken"])
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    canon = [p for p, _ in db.canonical_files(con)]
    con.close()
    assert len(sup) == 1 and len(canon) == 1


def test_pass_keeps_max_entities_and_suppresses_overlapping_variant(tmp_path):
    cfg = _cfg(tmp_path)
    _seed(cfg, "Book.pdf", ["Alpha", "Beta", "Gamma", "Delta"])
    _seed(cfg, "Book Spread.pdf", ["Alpha", "Beta", "Gamma"])  # variant, mostly overlaps
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    canon = dict(db.canonical_files(con))
    con.close()
    assert ("Book Spread.pdf", "Book.pdf") in sup
    assert "Book.pdf" in canon and "Book Spread.pdf" not in canon


def test_pass_low_overlap_not_suppressed(tmp_path):
    cfg = _cfg(tmp_path)
    _seed(cfg, "Guide.pdf", ["Alpha", "Beta", "Gamma", "Delta"])
    _seed(cfg, "Guide Spread.pdf", ["Xi", "Omicron", "Sigma"])  # same stem, disjoint content
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    con.close()
    assert sup == []


def test_pass_nway_single_canonical_no_chains(tmp_path):
    cfg = _cfg(tmp_path)
    _seed(cfg, "Goblin Handbook.pdf", ["A", "B", "C"])
    _seed(cfg, "Complete Goblin Handbook.pdf", ["A", "B", "C", "D", "E"])  # most entities -> canonical
    _seed(cfg, "Goblin Handbook Spread.pdf", ["A", "B"])
    con = db.connect(cfg.index_dir)
    ingest._dedupe_variants_pass(cfg, con, _VS)
    canon = dict(db.canonical_files(con))
    # exactly one canonical for the family; suppressed rows point straight at it (no chains)
    suppressed = con.execute(
        "SELECT path, duplicate_of FROM files WHERE duplicate_of IS NOT NULL").fetchall()
    con.close()
    assert "Complete Goblin Handbook.pdf" in canon
    assert "Goblin Handbook.pdf" not in canon and "Goblin Handbook Spread.pdf" not in canon
    assert all(r["duplicate_of"] == "Complete Goblin Handbook.pdf" for r in suppressed)


def test_content_number_not_grouped(tmp_path):
    cfg = _cfg(tmp_path)
    _seed(cfg, "Beastdex_vol1-10.pdf", ["Pebbleshell"])
    _seed(cfg, "Beastdex_vol1-11.pdf", ["Pebbleshell"])  # same content, distinct sheet number
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    con.close()
    assert sup == []  # distinct variant_key -> never grouped


def test_byte_identical_files_are_duplicates_whatever_their_names(tmp_path):
    # same bytes (same sha256) under unrelated names: the name-based pass can't group them
    cfg = _cfg(tmp_path)
    _seed(cfg, "Gossip/Inn_Gossip_Sheet.pdf", ["Rumour A", "Rumour B"])
    _seed(cfg, "Gossip/Inn_Gosip_Sheet.pdf", ["Rumour A", "Rumour B"])
    _seed(cfg, "Other Book.pdf", ["Goblin"])
    con = db.connect(cfg.index_dir)
    con.execute("UPDATE files SET sha256='same' WHERE path LIKE 'Gossip/%'")
    con.commit()
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    assert sup == [("Gossip/Inn_Gossip_Sheet.pdf", "Gossip/Inn_Gosip_Sheet.pdf")]
    assert sorted(p for p, _ in db.canonical_files(con)) == ["Gossip/Inn_Gosip_Sheet.pdf",
                                                             "Other Book.pdf"]


_RULES = ("When a creature drops to zero hit points it falls unconscious and must make death "
          "saving throws at the start of each of its turns until it stabilises or dies. ")


def _seed_text(cfg, source: str, text: str):
    from src.ingest.chunk import Passage
    _seed(cfg, source, [])
    con = db.connect(cfg.index_dir)
    db.insert_passages(con, [Passage(f"{source}-p1-c0", source, 1, text)])
    con.commit()
    con.close()


def test_layout_editions_without_entities_are_variants_by_their_text(tmp_path):
    # rules/lore books and forms have no named entities to compare: their page text decides
    cfg = _cfg(tmp_path)
    _seed_text(cfg, "Guide.pdf", _RULES * 3)
    _seed_text(cfg, "Guide Printer Friendly.pdf", _RULES * 3)
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    con.close()
    assert sup == [("Guide.pdf", "Guide Printer Friendly.pdf")]


def test_same_stem_with_different_text_is_kept(tmp_path):
    cfg = _cfg(tmp_path)
    _seed_text(cfg, "Guide.pdf", _RULES * 3)
    _seed_text(cfg, "Guide Spread.pdf", "A dragon sleeps beneath the mountain, dreaming of gold "
                                        "and of the knights who never returned from its lair. " * 3)
    con = db.connect(cfg.index_dir)
    assert ingest._dedupe_variants_pass(cfg, con, _VS) == []
    con.close()
