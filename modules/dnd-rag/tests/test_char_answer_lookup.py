"""Characterization of the lookup path (`answer_query`): the routes the contract fixtures do
not reach — a pick from a disambiguation list, the 'Resolved … via …' header, field probes on
an unresolved or picked entity, CR facets — plus the statblock renderer's provenance banner
and `field_lookup`. A stub resolver and invented entities; no index, no models."""
from __future__ import annotations

import dataclasses
from types import SimpleNamespace

import pytest

from src.answer import answer as A
from src.answer.render import field_lookup, render_statblock
from src.config import Config
from src.ingest.entities import Entity
from src.retrieve.cascade import Candidate, Resolution

_IDX = SimpleNamespace(con=None)               # no library: every type word is a facet


def _ent(i: int, **kw) -> Entity:
    return Entity(id=f"cinder-{i}", name=f"Cinder Newt {i}", kind="creature", type="elemental",
                  cr=float(i), source_pdf="Embers.pdf", pages=[10 + i],
                  raw_span=f"Cinder Newt {i}\nArmor Class 1{i}\nSpeed 30 ft., swim 40 ft.", **kw)


_CANDS = [Candidate(_ent(1, speeds={"walk": "30 ft.", "swim": "40 ft."}), 0.9, "fuzzy"),
          Candidate(_ent(2), 0.8, "fuzzy"),
          Candidate(_ent(3, speeds={"fly": "60 ft."}), 0.7, "fuzzy")]


class _Resolver:
    def __init__(self, res: Resolution):
        self.res, self.asked = res, []

    def resolve(self, query: str) -> Resolution:
        self.asked.append(query)
        return self.res


def _res(decision: str, *, stage: str = "fuzzy", top: bool = False, cands=_CANDS,
         resolved_from: str | None = None, message: str = "") -> Resolution:
    return Resolution(decision, stage, "q", "cinder newt", _CANDS[0] if top else None,
                      list(cands), resolved_from, message)


def _ask(res: Resolution, query: str, **kw) -> A.Answer:
    return A.answer_query(Config(), _IDX, _Resolver(res), query, **kw)


# --- entity request ------------------------------------------------------------------------
def test_an_answer_is_the_statblock_under_its_header():
    a = _ask(_res("answer", stage="exact", top=True), "cinder newt")
    assert dataclasses.asdict(a) | {"entity": None, "candidates": None} == {
        "kind": "statblock",
        "text": "Cinder Newt 1  [Embers.pdf p.11]\n\n"
                "Cinder Newt 1\nArmor Class 11\nSpeed 30 ft., swim 40 ft.",
        "stage": "exact", "entity": None, "citation": "[Embers.pdf p.11]",
        "resolved_from": None, "candidates": None,
        "data": {"name": "Cinder Newt 1", "citation": "[Embers.pdf p.11]",
                 "provenance": "digital", "needs_review": False}}
    assert a.entity is _CANDS[0].entity and a.candidates == []


def test_a_resolved_variant_is_named_above_the_statblock():
    a = _ask(_res("answer", top=True, resolved_from="cindar nute"), "cindar nute")
    assert a.text.startswith("(Resolved 'cindar nute' → Cinder Newt 1 via fuzzy.)\n\n"
                             "Cinder Newt 1  [Embers.pdf p.11]\n\n")
    assert a.resolved_from == "cindar nute"
    same = _ask(_res("answer", top=True, resolved_from="CINDER NEWT 1"), "cinder newt 1")
    assert same.text.startswith("Cinder Newt 1  [Embers.pdf p.11]")    # same name: no header
    assert same.resolved_from == "CINDER NEWT 1"


def test_a_pick_from_the_candidates_is_that_statblock():
    for decision in ("disambiguate", "not_found", "answer"):
        a = _ask(_res(decision, top=decision == "answer", message="Several match:"),
                 "cinder newt", pick=2)
        assert (a.kind, a.stage, a.resolved_from) == ("statblock", "fuzzy", "cinder newt")
        assert a.entity is _CANDS[1].entity
        assert a.text == ("(Resolved 'cinder newt' → Cinder Newt 2 via fuzzy.)\n\n"
                          "Cinder Newt 2  [Embers.pdf p.12]\n\n"
                          "Cinder Newt 2\nArmor Class 12\nSpeed 30 ft., swim 40 ft.")


@pytest.mark.parametrize("pick", [None, 0, 4, -1])
def test_no_pick_or_one_out_of_range_lists_the_candidates(pick):
    a = _ask(_res("disambiguate", message="Several match:"), "cinder newt", pick=pick)
    assert a.kind == "disambiguation" and a.stage == "fuzzy" and a.candidates == _CANDS
    assert a.text == ("Several match:\n\n"
                      "  1. Cinder Newt 1  [Embers.pdf p.11]  (CR 1.0)\n"
                      "  2. Cinder Newt 2  [Embers.pdf p.12]  (CR 2.0)\n"
                      "  3. Cinder Newt 3  [Embers.pdf p.13]  (CR 3.0)\n"
                      "\nPick a number (--pick N) to see its statblock.")
    assert a.data == {"candidates": ["Cinder Newt 1", "Cinder Newt 2", "Cinder Newt 3"]}


def test_nothing_resolved_is_not_found_with_the_nearest_names():
    a = _ask(_res("not_found", stage="semantic", message="Nothing matches."), "cinder newt")
    assert (a.kind, a.text, a.stage) == ("not_found", "Nothing matches.", "not_found")
    assert a.data == {"nearest": ["Cinder Newt 1", "Cinder Newt 2", "Cinder Newt 3"]}
    assert a.candidates == _CANDS and a.entity is None and a.citation is None
    none = _ask(_res("not_found", cands=[], message="Nothing matches."), "cinder newt", pick=1)
    assert (none.kind, none.data, none.candidates) == ("not_found", {"nearest": []}, [])
    # an 'answer' without a top entity falls through to the same refusal
    odd = _ask(_res("answer", message="?"), "cinder newt")
    assert (odd.kind, odd.text, odd.stage) == ("not_found", "?", "not_found")


def test_the_llm_flag_changes_nothing():
    for res in (_res("answer", top=True, resolved_from="cindar"), _res("disambiguate"),
                _res("not_found", message="Nothing matches.")):
        for query in ("cinder newt", "swim speed of cinder newt"):
            for pick in (None, 1, 3, 9):
                assert _ask(res, query, pick=pick, llm=True) == _ask(res, query, pick=pick)


# --- field probe ---------------------------------------------------------------------------
def test_a_field_probe_resolves_the_entity_without_the_field_words():
    resolver = _Resolver(_res("answer", top=True))
    a = A.answer_query(Config(), _IDX, resolver, "What is the cinder newt's swim speed?")
    assert resolver.asked == ["cinder newt"]
    assert dataclasses.asdict(a) | {"entity": None} == {
        "kind": "field", "text": "Cinder Newt 1 swim speed: swim 40 ft.  [Embers.pdf p.11]",
        "stage": "fuzzy", "entity": None, "citation": "[Embers.pdf p.11]",
        "resolved_from": None, "candidates": [],
        "data": {"entity": "Cinder Newt 1", "field": "swim speed", "value": "swim 40 ft.",
                 "citation": "[Embers.pdf p.11]"}}
    assert a.entity is _CANDS[0].entity


def test_a_field_probe_takes_the_pick_only_when_nothing_resolved_outright():
    a = _ask(_res("disambiguate", message="Several match:"), "fly speed of cinder newt", pick=3)
    assert (a.kind, a.text) == ("field", "Cinder Newt 3 fly speed: fly 60 ft.  [Embers.pdf p.13]")
    top = _ask(_res("answer", top=True), "fly speed of cinder newt", pick=3)
    assert top.text == ("Cinder Newt 1 fly speed: The statblock lists no fly speed.  "
                        "[Embers.pdf p.11]")


def test_a_field_probe_on_an_unresolved_entity_is_the_resolution_itself():
    a = _ask(_res("disambiguate", message="Several match:"), "swim speed of cinder newt")
    assert a == _ask(_res("disambiguate", message="Several match:"), "cinder newt")
    for pick in (None, 7):
        nf = _ask(_res("not_found", message="Nothing matches."), "swim speed of cinder newt",
                  pick=pick)
        assert (nf.kind, nf.text, nf.stage) == ("not_found", "Nothing matches.", "not_found")


@pytest.mark.parametrize("query,field", [
    ("armor class of cinder newt", "armor class"), ("cinder newt Hit Points", "hit points"),
    ("burrow speed of cinder newt", "burrow speed"), ("cinder newt speed", "speed")])
def test_a_field_the_statblock_does_not_list_says_so(query, field):
    a = _ask(_res("answer", top=True), query)
    said = f"The statblock does not list '{field}'."
    assert a.kind == "field" and a.data["value"] == said
    assert a.text == f"Cinder Newt 1 {field}: {said}  [Embers.pdf p.11]"


def test_a_field_phrase_without_an_entity_is_an_entity_request():
    resolver = _Resolver(_res("not_found", cands=[], message="Nothing matches."))
    a = A.answer_query(Config(), _IDX, resolver, "what is the swim speed")
    assert resolver.asked == ["what is the swim speed"] and a.kind == "not_found"


# --- CR facets -----------------------------------------------------------------------------
@pytest.mark.parametrize("text,value", [
    ("0", 0.0), ("5", 5.0), ("05", 5.0), ("30", 30.0), ("1/8", 0.125), ("1/4", 0.25),
    ("1/2", 0.5), ("3/4", 0.75), ("1/3", 1 / 3), ("2/3", 2 / 3), ("7/2", 3.5), ("10/4", 2.5),
    ("01/08", 0.125), ("0/5", 0.0)])
def test_cr_text_reads_as_its_number(text, value):
    got = A._cr_val(text)
    assert type(got) is float and got == value


def test_a_zero_denominator_is_a_division_error():
    for text in ("1/0", "0/0", "1/00"):
        # quirk, pinned for the cleanup; free to fix deliberately
        with pytest.raises(ZeroDivisionError, match="^(float )?division by zero$"):
            A._cr_val(text)
    # quirk, pinned for the cleanup; free to fix deliberately
    with pytest.raises(ZeroDivisionError):
        A._parse_facets("monsters of cr 1/0")


@pytest.mark.parametrize("query,facet", [
    ("monsters of cr 1/4", {"cr_min": 0.25, "cr_max": 0.25}),
    ("cr 1/8-1/2 creatures", {"cr_min": 0.125, "cr_max": 0.5}),
    ("anything CR 5", {"cr_min": 5.0, "cr_max": 5.0}),
    # quirk, pinned for the cleanup; free to fix deliberately (a reversed range stays reversed)
    ("CR3 to 1/2", {"cr_min": 3.0, "cr_max": 0.5}),
    ("cr 2 – 10 undead", {"cr_min": 2.0, "cr_max": 10.0, "types": ["undead"], "type": "undead"}),
    ("a crab", {})])
def test_cr_facets(query, facet):
    got = A._parse_facets(query)
    assert got == facet and list(got) == list(facet)
    assert repr(got) == repr(facet)            # the dict is echoed as text in a faceted answer


# --- renderer ------------------------------------------------------------------------------
def test_the_statblock_header_carries_the_provenance_flags():
    plain = _ent(1)
    assert render_statblock(plain) == f"Cinder Newt 1  [Embers.pdf p.11]\n\n{plain.raw_span}"
    ocr = _ent(2, provenance="ocr_derived")
    assert render_statblock(ocr) == (
        "Cinder Newt 2  [Embers.pdf p.12]  [ocr_derived — provenance weaker, verify against "
        f"source]\n\n{ocr.raw_span}")
    review = _ent(3, needs_review=True)
    assert render_statblock(review) == (
        "Cinder Newt 3  [Embers.pdf p.13]  [needs_review — some fields unparsed]\n\n"
        f"{review.raw_span}")
    both = _ent(4, provenance="ocr_derived", needs_review=True)
    assert render_statblock(both) == (
        "Cinder Newt 4  [Embers.pdf p.14]  [ocr_derived — provenance weaker, verify against "
        f"source; needs_review — some fields unparsed]\n\n{both.raw_span}")


def test_the_statblock_text_is_the_raw_span_whatever_was_parsed():
    table = Entity(id="t", name="Ember Omens", kind="table", source_pdf="Embers.pdf", pages=[],
                   die="d4", raw_span="Ember Omens\nd4  Omen\n1  A cold hearth")
    assert render_statblock(table) == ("Ember Omens  [Embers.pdf p.?]\n\n"
                                       "Ember Omens\nd4  Omen\n1  A cold hearth")
    parsed = _ent(5, size="Small", alignment="neutral", ac_text="15 (scales)", hp_text="22",
                  speeds={"walk": "30 ft."}, abilities={"STR": 10}, senses="darkvision 60 ft.")
    assert render_statblock(parsed) == f"Cinder Newt 5  [Embers.pdf p.15]\n\n{parsed.raw_span}"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert render_statblock(Entity(id="x", name="Blank")) == "Blank  [ p.?]\n\n"


def test_field_lookup_knows_swim_and_fly_speed_only():
    e = _ent(1, speeds={"walk": "30 ft.", "swim": "40 ft.", "fly": "60 ft. (hover)"})
    assert field_lookup(e, "Swim Speed") == "swim 40 ft."
    assert field_lookup(e, "fly speed") == "fly 60 ft. (hover)"
    for bare in (_ent(2), _ent(2, speeds={"walk": "30 ft."})):
        assert field_lookup(bare, "swim speed") == "The statblock lists no swim speed."
        assert field_lookup(bare, "fly speed") == "The statblock lists no fly speed."
    for other in ("armor class", "hit points", "challenge", "speed", "climb speed", "swim"):
        assert field_lookup(e, other) is None
