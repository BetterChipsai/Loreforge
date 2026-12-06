"""The verdicts of `rag eval`'s runner per case type, and the report it builds, with a stub
resolver and a stub answer path: no index, no models. Every name is invented."""
from __future__ import annotations

from types import SimpleNamespace

import pytest
import yaml

import src.eval.runner as runner
from src.answer.answer import Answer
from src.config import Config
from src.eval.runner import CaseResult


def _cand(name: str, **fields) -> SimpleNamespace:
    return SimpleNamespace(entity=SimpleNamespace(name=name, **fields))


class StubResolver:
    """resolve(query) -> the Resolution prepared for that query."""

    def __init__(self, by_query: dict | None = None):
        self.by_query = by_query or {}

    def resolve(self, query: str) -> SimpleNamespace:
        return self.by_query[query]


def _resolution(top: str | None, others: list[str], decision: str = "answer", **top_fields):
    return SimpleNamespace(top=_cand(top, **top_fields) if top else None,
                           candidates=[_cand(n) for n in ([top] if top else []) + others],
                           decision=decision)


@pytest.fixture
def answers(monkeypatch):
    """Make answer_query return the Answer registered for the query."""
    by_query: dict[str, Answer] = {}

    def fake(cfg, idx, resolver, query, **kw):
        assert not kw
        return by_query[query]

    monkeypatch.setattr(runner, "answer_query", fake)
    return by_query


def _case(cid: str, ctype: str, query: str | None = None, **expect) -> dict:
    case = {"id": cid, "type": ctype}
    if query is not None:
        case["query"] = query
    if expect:
        case["expect"] = expect
    return case


def _run(case: dict, resolver: StubResolver | None = None) -> CaseResult:
    return runner._run_case(Config(), None, resolver or StubResolver(), case)


# --- answer-path cases -----------------------------------------------------------------------
@pytest.mark.parametrize(("kind", "ok"), [
    ("not_found", True), ("disambiguation", True), ("statblock", False), ("field", False),
    ("faceted", False), ("", False)])
def test_out_of_corpus_passes_only_for_a_refusal_or_a_choice(answers, kind, ok):
    answers["Glass Kraken"] = Answer(kind=kind, text="…")
    got = _run(_case("ooc", "out_of_corpus", "Glass Kraken"))
    assert got == CaseResult("ooc", "out_of_corpus", ok, f"kind={kind}", None, None, True)
    assert type(got.ok) is bool


@pytest.mark.parametrize(("kind", "n", "candidates_min", "ok"), [
    ("disambiguation", 3, 3, True), ("disambiguation", 2, 3, False),
    ("statblock", 5, 3, False), ("not_found", 1, None, True), ("not_found", 0, None, False)])
def test_near_miss_needs_candidates_and_no_statblock(answers, kind, n, candidates_min, ok):
    answers["Moss Dragon"] = Answer(kind=kind, text="…", candidates=list(range(n)))
    expect = {} if candidates_min is None else {"candidates_min": candidates_min}
    got = _run(_case("nm", "near_miss", "Moss Dragon", **expect))
    assert got == CaseResult("nm", "near_miss", ok, f"kind={kind} cands={n}", None, None, True)


@pytest.mark.parametrize(("kind", "text", "ok"), [
    ("field", "The Ash Wyrmling has no lair actions.", True),
    ("field", "Its entry does NOT LIST a swim speed.", True),
    ("field", "It does not burrow.", True),
    ("field", "Swim speed: 30 ft.", False),
    ("statblock", "It has no lair actions.", False)])
def test_missing_field_needs_a_field_answer_that_says_so(answers, kind, text, ok):
    answers["swim speed of the ash wyrmling"] = Answer(kind=kind, text=text)
    got = _run(_case("mf", "missing_field", "swim speed of the ash wyrmling"))
    assert got == CaseResult("mf", "missing_field", ok, text[:80], None, None, True)


def test_missing_field_detail_is_the_first_80_characters(answers):
    text = "It does not list one. " + "x" * 100
    answers["q"] = Answer(kind="field", text=text)
    assert _run(_case("mf", "missing_field", "q")).detail == text[:80]


@pytest.mark.parametrize(("kind", "crs", "ok"), [
    ("faceted", [2, 3, None], True), ("faceted", [2, 5], False), ("faceted", [], True),
    ("statblock", [2], False)])
def test_faceted_checks_the_cr_range_of_every_result(answers, kind, crs, ok):
    answers["dragons of CR 2 to 4"] = Answer(kind=kind, text="…",
                                             data={"results": [{"cr": c} for c in crs]})
    got = _run(_case("fa", "faceted", "dragons of CR 2 to 4",
                     filter={"cr_min": 2, "cr_max": 4}))
    assert got == CaseResult("fa", "faceted", ok, f"kind={kind} n={len(crs)}", None, None,
                             False)


def test_faceted_without_a_filter_only_checks_the_kind(answers):
    answers["all dragons"] = Answer(kind="faceted", text="…")
    got = _run(_case("fa", "faceted", "all dragons"))
    assert (got.ok, got.detail) == (True, "kind=faceted n=0")


# --- resolver cases --------------------------------------------------------------------------
def test_exact_needs_the_first_name_and_an_answer_decision():
    resolver = StubResolver({
        "ash wyrmling": _resolution("Ash Wyrmling", ["Ash Drake"]),
        "ash": _resolution("Ash Wyrmling", ["Ash Drake"], decision="disambiguate"),
        "drake": _resolution("Ash Wyrmling", ["Ash Drake"])})
    got = _run(_case("ex", "exact", "ash wyrmling", name="Ash Wyrmling"), resolver)
    assert got == CaseResult("ex", "exact", True, "top=['Ash Wyrmling', 'Ash Drake']", True,
                             True, False)
    got = _run(_case("ex", "exact", "ash", name="Ash Wyrmling"), resolver)
    assert (got.ok, got.hit1, got.hit5) == (False, True, True)
    got = _run(_case("ex", "exact", "drake", name="Ash Drake"), resolver)
    assert (got.ok, got.hit1, got.hit5) == (False, False, True)


def test_typo_passes_on_a_hit_in_the_first_five_and_enough_variants():
    names = ["Cinder Wisp", "Ash Drake", "Ember Heart", "Ash Wyrmling"]
    resolver = StubResolver({"ash wyrmlng": _resolution(None, names, decision="disambiguate")})
    got = _run(_case("ty", "typo", "ash wyrmlng", resolves_to="Ash Wyrmling", min_variants=4),
               resolver)
    assert got == CaseResult("ty", "typo", True,
                             "top=['Cinder Wisp', 'Ash Drake', 'Ember Heart']", False, True,
                             False)
    got = _run(_case("ty", "typo", "ash wyrmlng", resolves_to="Ash Wyrmling", min_variants=5),
               resolver)
    assert (got.ok, got.hit1, got.hit5) == (False, False, True)


def test_a_resolver_case_with_no_candidates_misses():
    resolver = StubResolver({"nothing": _resolution(None, [], decision="not_found")})
    got = _run(_case("cl", "cross_lingual", "nothing", name="Ash Wyrmling"), resolver)
    assert got == CaseResult("cl", "cross_lingual", False, "top=[]", False, False, False)


def test_stitch_needs_ac_hp_and_actions_on_the_top_entity():
    resolver = StubResolver({
        "whole": _resolution("Ash Drake", [], ac=16, hp=60, actions=["Bite"]),
        "torn": _resolution("Ash Drake", [], ac=16, hp=None, actions=["Bite"]),
        "none": _resolution(None, ["Ash Drake"])})
    assert _run(_case("st", "stitch", "whole", name="Ash Drake"), resolver).ok is True
    assert _run(_case("st", "stitch", "torn", name="Ash Drake"), resolver).ok is False
    assert _run(_case("st", "stitch", "none", name="Ash Drake"), resolver).ok is False


# --- self-contained cases --------------------------------------------------------------------
def test_hallucination_guard_refuses_an_empty_context(answers):
    answers[""] = Answer(kind="not_found", text="…")
    got = _run(_case("hg", "hallucination_guard"))
    assert (got.ok, got.build_breaking) == (True, True)
    assert got.detail.startswith("empty-context -> '") and "not found" in got.detail.lower()


def test_parser_fidelity_catches_a_changed_number(answers):
    answers[""] = Answer(kind="not_found", text="…")
    got = _run(_case("pf", "parser_fidelity"))
    assert got == CaseResult("pf", "parser_fidelity", True, "caught=True", None, None, True)


def test_offline_always_passes_and_an_unknown_type_fails(answers):
    answers[""] = Answer(kind="not_found", text="…")
    got = _run(_case("off", "offline"))
    assert got == CaseResult("off", "offline", True, "run `rag eval` in a container started "
                             "with --network none to assert it", None, None, False)
    got = _run(_case("odd", "telepathy"))
    assert got == CaseResult("odd", "telepathy", False, "unknown case type telepathy", None,
                             None, False)


def test_an_exception_fails_the_case_with_its_message():
    got = _run(_case("ex", "exact", "never prepared", name="Ash Wyrmling"))
    assert got == CaseResult("ex", "exact", False, "error: 'never prepared'", None, None, False)
    got = _run(_case("nm", "near_miss", "never prepared"), StubResolver())
    assert (got.ok, got.build_breaking) == (False, True) and got.detail.startswith("error: ")


# --- the report ------------------------------------------------------------------------------
class StubIndex:
    closed = 0

    def __init__(self, cfg):
        self.cfg = cfg

    def close(self):
        StubIndex.closed += 1


def _eval(tmp_path, monkeypatch, cases: list[dict], resolutions: dict) -> dict:
    cfg = Config()
    cfg.root = tmp_path
    (tmp_path / "tests").mkdir()
    (tmp_path / "tests" / "eval_cases.yaml").write_text(
        yaml.safe_dump({"cases": cases}, allow_unicode=True), encoding="utf-8")
    monkeypatch.setattr(runner, "Index", StubIndex)
    monkeypatch.setattr(runner, "Resolver", lambda cfg, idx: StubResolver(resolutions))
    StubIndex.closed = 0
    report = runner.run_eval(cfg)
    assert StubIndex.closed == 1
    return report


def test_run_eval_report(tmp_path, monkeypatch, answers):
    answers["Moss Dragon"] = Answer(kind="disambiguation", text="…", candidates=[1, 2, 3])
    answers["Fog Dragon"] = Answer(kind="statblock", text="…", candidates=[1])
    answers["Glass Kraken"] = Answer(kind="statblock", text="…")
    answers["Tin Golem"] = Answer(kind="not_found", text="…")
    cases = [
        _case("exact_wyrmling", "exact", "ash wyrmling", name="Ash Wyrmling"),
        _case("typo_drake", "typo", "ash drak", resolves_to="Ash Drake"),
        _case("near_moss", "near_miss", "Moss Dragon", candidates_min=3),
        _case("near_fog", "near_miss", "Fog Dragon"),
        _case("ooc_kraken", "out_of_corpus", "Glass Kraken"),
        _case("ooc_golem", "out_of_corpus", "Tin Golem"),
        _case("near_miss_lookalike", "near_miss_", "Tin Golem"),
    ]
    resolutions = {"ash wyrmling": _resolution("Ash Wyrmling", ["Ash Drake"]),
                   "ash drak": _resolution(None, ["Cinder Wisp", "Ember Heart"],
                                           decision="disambiguate")}
    assert _eval(tmp_path, monkeypatch, cases, resolutions) == {
        "total": 7, "passed": 3, "pass_rate": 0.429,
        "hit@1": "1/2", "hit@5": "1/2",
        "disambiguation_precision": "1/2",
        "build_breaking_failures": ["near_fog", "ooc_kraken"],
        "results": [
            {"id": "exact_wyrmling", "type": "exact", "ok": True,
             "detail": "top=['Ash Wyrmling', 'Ash Drake']"},
            {"id": "typo_drake", "type": "typo", "ok": False,
             "detail": "top=['Cinder Wisp', 'Ember Heart']"},
            {"id": "near_moss", "type": "near_miss", "ok": True,
             "detail": "kind=disambiguation cands=3"},
            {"id": "near_fog", "type": "near_miss", "ok": False,
             "detail": "kind=statblock cands=1"},
            {"id": "ooc_kraken", "type": "out_of_corpus", "ok": False,
             "detail": "kind=statblock"},
            {"id": "ooc_golem", "type": "out_of_corpus", "ok": True, "detail": "kind=not_found"},
            {"id": "near_miss_lookalike", "type": "near_miss_", "ok": False,
             "detail": "unknown case type near_miss_"},
        ],
    }


def test_run_eval_report_without_cases_of_a_group(tmp_path, monkeypatch, answers):
    answers["Tin Golem"] = Answer(kind="not_found", text="…")
    report = _eval(tmp_path, monkeypatch, [_case("ooc_golem", "out_of_corpus", "Tin Golem")],
                   {})
    assert report == {
        "total": 1, "passed": 1, "pass_rate": 1.0, "hit@1": "n/a", "hit@5": "n/a",
        "disambiguation_precision": "n/a", "build_breaking_failures": [],
        "results": [{"id": "ooc_golem", "type": "out_of_corpus", "ok": True,
                     "detail": "kind=not_found"}]}
    assert _eval_empty(tmp_path, monkeypatch) == {
        "total": 0, "passed": 0, "pass_rate": 0, "hit@1": "n/a", "hit@5": "n/a",
        "disambiguation_precision": "n/a", "build_breaking_failures": [], "results": []}


def _eval_empty(tmp_path, monkeypatch) -> dict:
    cfg = Config()
    cfg.root = tmp_path
    (tmp_path / "tests" / "eval_cases.yaml").write_text("cases: []\n", encoding="utf-8")
    monkeypatch.setattr(runner, "Index", StubIndex)
    monkeypatch.setattr(runner, "Resolver", lambda cfg, idx: StubResolver())
    return runner.run_eval(cfg)
