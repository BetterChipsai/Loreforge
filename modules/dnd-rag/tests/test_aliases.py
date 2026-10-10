"""Generated aliases: the name, its comma inversion, and the name without a printed CR badge
(a bare-name query must reach 'Kobold CR 1/8 (25xp)'). Offline."""
from __future__ import annotations

from pathlib import Path

import pytest

from src.config import Config
from src.index import ingest
from src.index.ingest import _basic_aliases, _clashing_badge_aliases
from src.ingest.entities import Entity


def _ent(name: str, kind: str = "creature", i: int = 0) -> Entity:
    return Entity(id=f"b-{kind}-{i}", name=name, kind=kind, source_pdf="B.pdf", pages=[1])


def test_plain_name_aliases_unchanged():
    assert _basic_aliases(_ent("Apple Dragon")) == ["Apple Dragon", "Dragon, Apple"]
    assert _basic_aliases(_ent("Goblin")) == ["Goblin"]


@pytest.mark.parametrize("name, bare", [
    ("Kobold CR 1/8 (25xp)", "Kobold"),
    ("Vulcanoid (CR 10)", "Vulcanoid"),
    ("CR 3 Boxsnail", "Boxsnail"),
    ("CR ½ Swarm of Skulls", "Swarm of Skulls"),
    ("CR 3 CR 5 Morphovore Stranglethorn", "Morphovore Stranglethorn"),
    ("Maridia Blightgill CR 3", "Maridia Blightgill"),
    ("Gullinbursti CR 16 Brute", "Gullinbursti"),
    ("Durdendell (Host of the Deathless Queen) (CR 13)",
     "Durdendell (Host of the Deathless Queen)"),
])
def test_cr_badge_alias(name, bare):
    ent = _ent(name)
    assert bare in _basic_aliases(ent)
    assert ent.name == name   # the name (and so the id) keeps its badge


@pytest.mark.parametrize("name, kind", [
    ("CR 5 Dragon", "creature"),           # a bare generic type word is no name
    ("CR 2 X1", "creature"),               # no run of 3 letters left
    ("Tengu CR 8 T", "creature"),          # not a badge at the end
    ("Wand of Summoning CR 5", "item"),    # CR badges are a creature thing
])
def test_no_cr_badge_alias(name, kind):
    assert _basic_aliases(_ent(name, kind)) == sorted(
        {name, f"{name.split()[-1]}, {' '.join(name.split()[:-1])}"})


def test_shared_badge_free_form_gets_no_alias():
    ents = [_ent(n, i=i) for i, n in enumerate([
        "CR 21 Brute", "CR 24 Brute",                                  # role labels, not names
        "Commander Thorne (CR 7)", "Commander Thorne (CR 10)",         # one NPC at several CRs
        "Kobold CR 1/8 (25xp)", "Kobold CR 1/8 (25xp)",                # same name twice: fine
    ])]
    clashing = _clashing_badge_aliases(ents)
    assert clashing == {"brute", "commander thorne"}
    assert "Brute" not in _basic_aliases(ents[0], clashing)
    assert "Commander Thorne" not in _basic_aliases(ents[2], clashing)
    assert "Kobold" in _basic_aliases(ents[4], clashing)


def test_segment_applies_the_per_file_clash_check(monkeypatch):
    ents = [_ent("Commander Thorne (CR 7)", i=1), _ent("Commander Thorne (CR 10)", i=2),
            _ent("Vulcanoid (CR 10)", i=3)]
    monkeypatch.setattr(ingest, "assemble_document", lambda cfg, pdf, image_parser=None: None)
    monkeypatch.setattr(ingest, "segment_document", lambda parsed, key, cfg: ents)
    _, out = ingest._segment(Config(), Path("B.pdf"), "B.pdf")
    assert [e.name for e in out] == ["Commander Thorne (CR 7)", "Commander Thorne (CR 10)",
                                     "Vulcanoid (CR 10)"]
    assert "Commander Thorne" not in out[0].aliases + out[1].aliases
    assert "Vulcanoid" in out[2].aliases


def test_segmenter_aliases_survive_ingest():
    # a table named from its page heading keeps its filename-derived title as an alias
    from src.index.ingest import _basic_aliases
    from src.ingest.entities import Entity
    e = Entity(id="t", name="TAVERN RUMOURS", kind="table", source_pdf="Tavern_Romours_List.pdf",
               pages=[2], aliases=["Tavern Romours (1d100)"])
    assert set(_basic_aliases(e)) >= {"TAVERN RUMOURS", "Tavern Romours (1d100)"}
