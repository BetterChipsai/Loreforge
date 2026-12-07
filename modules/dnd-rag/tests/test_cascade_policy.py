"""Confidence policy gate: a semantic-only match refuses; a lexical match still resolves.

Exercises Resolver._apply_policy directly with synthetic candidates — no index, no models,
no network (offline-safe). Only self.cfg + Entity.citation() are touched, so a stub index
(con=None) is enough.
"""
from __future__ import annotations

import types

from src.config import load_config
from src.ingest.entities import Entity
from src.retrieve.cascade import Candidate, Resolver


def _resolver(**conf_overrides) -> Resolver:
    # load_config caches one Config for the process: copy it, or an override here would
    # still be set for every later caller
    cfg = load_config().model_copy(deep=True)
    for k, v in conf_overrides.items():
        setattr(cfg.matching.confidence, k, v)
    return Resolver(cfg, types.SimpleNamespace(con=None))


def _cand(name: str, score: float, stage: str) -> Candidate:
    e = Entity(id=f"id-{name}", name=name, kind="creature", source_pdf="t.pdf", pages=[1])
    return Candidate(e, score, stage)


def test_semantic_only_refuses():
    # 'Glimmerhulk' (out of corpus): only dense-semantic neighbours ~0.5 -> honest refusal
    r = _resolver()
    cands = [_cand("Gravecrawler", 0.55, "semantic"), _cand("Minor Demon", 0.52, "semantic")]
    res = r._apply_policy("Glimmerhulk", "Glimmerhulk", cands)
    assert res.decision == "not_found"
    assert res.candidates  # still lists the nearest, labelled NOT a match


def test_lexical_fuzzy_still_resolves():
    # a real typo keeps working — fuzzy is a lexical signal
    r = _resolver()
    cands = [_cand("Tallow Lamp Dragon", 0.75, "fuzzy"),
             _cand("Cinderhorn Dragon", 0.71, "fuzzy")]
    res = r._apply_policy("talow dragn", "talow dragn", cands)
    assert res.decision in ("answer", "disambiguate")


def test_mixed_lexical_signal_keeps_disambiguation():
    # a semantic top but a fuzzy candidate above the floor -> not "semantic alone" -> keep it
    r = _resolver()
    cands = [_cand("Some Semantic", 0.55, "semantic"), _cand("Fuzzy Hit", 0.50, "fuzzy")]
    res = r._apply_policy("q", "q", cands)
    assert res.decision != "not_found"


def test_flag_off_restores_old_behavior():
    # with the gate disabled, a semantic-only ~0.5 disambiguates as before
    r = _resolver(disambig_requires_lexical=False)
    cands = [_cand("Gravecrawler", 0.55, "semantic")]
    res = r._apply_policy("Glimmerhulk", "Glimmerhulk", cands)
    assert res.decision == "disambiguate"


def test_an_override_stays_with_its_own_resolver():
    before = load_config().matching.confidence.disambig_requires_lexical
    overridden = _resolver(disambig_requires_lexical=not before)
    assert overridden.cfg.matching.confidence.disambig_requires_lexical is not before
    assert load_config().matching.confidence.disambig_requires_lexical is before
    assert _resolver().cfg.matching.confidence.disambig_requires_lexical is before
