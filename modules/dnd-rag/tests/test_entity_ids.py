"""Entity/table ids must be unique — a shared id lets one entity silently overwrite another
(INSERT OR REPLACE) while the vector store keeps both copies."""
from __future__ import annotations

from src.ingest.entities import Entity
from src.ingest.segment import _entity_id, _unique_ids
from src.ingest.tables import _table_id, synthesize_catalogue_tables


def test_sibling_files_get_distinct_entity_and_table_ids():
    # both paths share their first 40 slug chars ("ironvale-saga-campaigns-ironvale-campaig")
    a = "Ironvale Saga/Campaigns/IRONVALE_Campaigns_1_Brackenford_EN_2021-03-14.pdf"
    b = "Ironvale Saga/Campaigns/IRONVALE_Campaigns_2_The-Glass-Spire_EN_2021-02-02.pdf"
    assert _entity_id(a, "creature", "Goblin", 12) != _entity_id(b, "creature", "Goblin", 12)
    assert _table_id(a, "Encounters (1d20)", 3) != _table_id(b, "Encounters (1d20)", 3)
    assert _entity_id(a, "creature", "Goblin", 12) == _entity_id(a, "creature", "Goblin", 12)


def _item(name: str, span: str) -> Entity:
    return Entity(id=_entity_id("Deck.pdf", "item", name, 4), name=name, kind="item",
                  source_pdf="Deck.pdf", pages=[4], raw_span=span)


def test_unique_ids_drops_exact_repeats_and_suffixes_distinct_entries():
    ents = _unique_ids([_item("Lucky Coin", "a coin that glows"),
                        _item("Lucky Coin", "a coin that glows"),       # exact repeat
                        _item("Lucky Coin", "a different coin entirely")])
    assert len(ents) == 2
    assert ents[1].id == ents[0].id + "-2"                          # both survive, distinct ids


def test_catalogue_links_point_at_the_deduplicated_ids():
    items = _unique_ids([_item(f"{i}. Trinket", f"trinket {i}") for i in range(1, 9)]
                        + [_item("1. Trinket", "a second, different trinket")])
    table = synthesize_catalogue_tables("100 Pocket Oddments.pdf", items)[0]
    links = [r.link for r in table.rows]
    assert len(set(links)) == len(links) == 9                       # every row a distinct entity
    assert set(links) == {e.id for e in items}
