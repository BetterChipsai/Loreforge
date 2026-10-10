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
    base = vk("The Witchwood Bestiary.pdf")
    assert vk("The Witchwood Bestiary Spread.pdf") == base
    assert vk("Songs of the Spellbound Sea (300ppi).pdf") == vk("Songs of the Spellbound Sea.pdf")
    assert vk("Dr Dhrolin High res.pdf") == vk("Dr Dhrolin Lower Resolution.pdf")
    assert vk("Satzija's Tome of Hag - Compressed.pdf") == vk("Satzija's Tome of Hag.pdf")
    # the whole Waifu ×6 family collapses to one key
    waifu = {vk("Complete Waifu Handbook.pdf"),
             vk("Complete Waifu Handbook (with Errata).pdf"),
             vk("Complete Waifu Handbook (with Errata Horizontal).pdf"),
             vk("Complete Waifu Handbook (horizontal spreads).pdf"),
             vk("waifu handbook (final final).pdf"),
             vk("waifu handbook (final final) horizontal.pdf")}
    assert len(waifu) == 1
    # content distinguishers stay distinct (NOT variants)
    assert vk("Pokedex_vol1-10.pdf") != vk("Pokedex_vol1-11.pdf")
    assert vk("Deck of Loot 1.pdf") != vk("Deck of Loot 2.pdf")


def test_variant_key_drops_browser_copy_suffix_and_reads_ampersand_as_and():
    vk = ingest.variant_key
    assert vk("Monsters & Myths (1).pdf") == vk("Monsters and Myths.pdf") == "monsters and myths"
    assert vk("Purrson's Caravan (1).pdf") == vk("Purrson's Caravan.pdf")
    assert vk("Secret Art of Game Mastery (2).pdf") == vk("Secret Art of Game Mastery.pdf")
    assert vk("Dungeons&Dragons Extras.pdf") == vk("Dungeons and Dragons Extras.pdf")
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
    _seed(cfg, "Waifu Handbook.pdf", ["A", "B", "C"])
    _seed(cfg, "Complete Waifu Handbook.pdf", ["A", "B", "C", "D", "E"])  # most entities -> canonical
    _seed(cfg, "Waifu Handbook Spread.pdf", ["A", "B"])
    con = db.connect(cfg.index_dir)
    ingest._dedupe_variants_pass(cfg, con, _VS)
    canon = dict(db.canonical_files(con))
    # exactly one canonical for the family; suppressed rows point straight at it (no chains)
    suppressed = con.execute(
        "SELECT path, duplicate_of FROM files WHERE duplicate_of IS NOT NULL").fetchall()
    con.close()
    assert "Complete Waifu Handbook.pdf" in canon
    assert "Waifu Handbook.pdf" not in canon and "Waifu Handbook Spread.pdf" not in canon
    assert all(r["duplicate_of"] == "Complete Waifu Handbook.pdf" for r in suppressed)


def test_content_number_not_grouped(tmp_path):
    cfg = _cfg(tmp_path)
    _seed(cfg, "Pokedex_vol1-10.pdf", ["Wartortle"])
    _seed(cfg, "Pokedex_vol1-11.pdf", ["Wartortle"])  # same content, distinct sheet number
    con = db.connect(cfg.index_dir)
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    con.close()
    assert sup == []  # distinct variant_key -> never grouped


def test_byte_identical_files_are_duplicates_whatever_their_names(tmp_path):
    # same bytes (same sha256) under unrelated names: the name-based pass can't group them
    cfg = _cfg(tmp_path)
    _seed(cfg, "Rumors/Tavern_Rumours_List.pdf", ["Rumour A", "Rumour B"])
    _seed(cfg, "Rumors/Tavern_Romours_List.pdf", ["Rumour A", "Rumour B"])
    _seed(cfg, "Other Book.pdf", ["Goblin"])
    con = db.connect(cfg.index_dir)
    con.execute("UPDATE files SET sha256='same' WHERE path LIKE 'Rumors/%'")
    con.commit()
    sup = ingest._dedupe_variants_pass(cfg, con, _VS)
    assert sup == [("Rumors/Tavern_Rumours_List.pdf", "Rumors/Tavern_Romours_List.pdf")]
    assert sorted(p for p, _ in db.canonical_files(con)) == ["Other Book.pdf",
                                                             "Rumors/Tavern_Romours_List.pdf"]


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
