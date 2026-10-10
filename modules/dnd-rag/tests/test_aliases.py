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
    assert _basic_aliases(_ent("Bramble Dragon")) == ["Bramble Dragon", "Dragon, Bramble"]
    assert _basic_aliases(_ent("Goblin")) == ["Goblin"]


@pytest.mark.parametrize("name, bare", [
    ("Kobold CR 1/8 (25xp)", "Kobold"),
    ("Magmaling (CR 10)", "Magmaling"),
    ("CR 3 Crateshell", "Crateshell"),
    ("CR ½ Swarm of Teeth", "Swarm of Teeth"),
    ("CR 3 CR 5 Gloomvine Strangler", "Gloomvine Strangler"),
    ("Orsolya Brinefin CR 3", "Orsolya Brinefin"),
    ("Goldtusk CR 16 Brute", "Goldtusk"),
    ("Varnholt (Herald of the Hollow Crown) (CR 13)",
     "Varnholt (Herald of the Hollow Crown)"),
])
def test_cr_badge_alias(name, bare):
    ent = _ent(name)
    assert bare in _basic_aliases(ent)
    assert ent.name == name   # the name (and so the id) keeps its badge


@pytest.mark.parametrize("name, kind", [
    ("CR 5 Dragon", "creature"),           # a bare generic type word is no name
    ("CR 2 X1", "creature"),               # no run of 3 letters left
    ("Kestrelkin CR 8 T", "creature"),     # not a badge at the end
    ("Wand of Summoning CR 5", "item"),    # CR badges are a creature thing
])
def test_no_cr_badge_alias(name, kind):
    assert _basic_aliases(_ent(name, kind)) == sorted(
        {name, f"{name.split()[-1]}, {' '.join(name.split()[:-1])}"})


def test_shared_badge_free_form_gets_no_alias():
    ents = [_ent(n, i=i) for i, n in enumerate([
        "CR 21 Brute", "CR 24 Brute",                                  # role labels, not names
        "Captain Crowe (CR 7)", "Captain Crowe (CR 10)",               # one NPC at several CRs
        "Kobold CR 1/8 (25xp)", "Kobold CR 1/8 (25xp)",                # same name twice: fine
    ])]
    clashing = _clashing_badge_aliases(ents)
    assert clashing == {"brute", "captain crowe"}
    assert "Brute" not in _basic_aliases(ents[0], clashing)
    assert "Captain Crowe" not in _basic_aliases(ents[2], clashing)
    assert "Kobold" in _basic_aliases(ents[4], clashing)


def test_segment_applies_the_per_file_clash_check(monkeypatch):
    ents = [_ent("Captain Crowe (CR 7)", i=1), _ent("Captain Crowe (CR 10)", i=2),
            _ent("Magmaling (CR 10)", i=3)]
    monkeypatch.setattr(ingest, "assemble_document", lambda cfg, pdf, image_parser=None: None)
    monkeypatch.setattr(ingest, "segment_document", lambda parsed, key, cfg: ents)
    _, out = ingest._segment(Config(), Path("B.pdf"), "B.pdf")
    assert [e.name for e in out] == ["Captain Crowe (CR 7)", "Captain Crowe (CR 10)",
                                     "Magmaling (CR 10)"]
    assert "Captain Crowe" not in out[0].aliases + out[1].aliases
    assert "Magmaling" in out[2].aliases


def test_segmenter_aliases_survive_ingest():
    # a table named from its page heading keeps its filename-derived title as an alias
    from src.index.ingest import _basic_aliases
    from src.ingest.entities import Entity
    e = Entity(id="t", name="INN GOSSIP", kind="table", source_pdf="Inn_Gosip_Sheet.pdf",
               pages=[2], aliases=["Inn Gosip (1d100)"])
    assert set(_basic_aliases(e)) >= {"INN GOSSIP", "Inn Gosip (1d100)"}
