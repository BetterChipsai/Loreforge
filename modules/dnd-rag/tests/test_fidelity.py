"""Fidelity-gate unit tests — the anti-hallucination core.

Includes the eval-suite requirement: a seeded numeric mismatch (AC 17 -> 15) must
be caught and reported as an error.
"""
from __future__ import annotations

from src.ingest import fidelity

REFERENCE = (
    "Aconite Dragon\nLarge dragon, neutral evil\n"
    "Armor Class 16 (natural armor)\nHit Points 170 (20d10 + 60)\n"
    "Speed 30 ft., climb 30 ft.\nChallenge 9 (5,000 XP)\n"
)


def test_clean_candidate_has_no_divergences():
    rep = fidelity.check("Aconite Dragon", [10], REFERENCE, REFERENCE)
    assert not rep.has_errors
    assert not rep.needs_review


def test_seeded_ac_mismatch_is_error():
    tampered = REFERENCE.replace("Armor Class 16", "Armor Class 15")
    rep = fidelity.check("Aconite Dragon", [10], tampered, REFERENCE)
    assert rep.has_errors
    nums = [d.value for d in rep.divergences if d.kind == "number"]
    assert "15" in nums  # the invented value is flagged
    assert all(d.severity == "error" for d in rep.divergences if d.kind == "number")


def test_invented_proper_noun_is_warning():
    tampered = REFERENCE + "\nThe Belladonna Wyrm guards the lair."
    rep = fidelity.check("Aconite Dragon", [10], tampered, REFERENCE)
    nouns = [d.value for d in rep.divergences if d.kind == "proper_noun"]
    assert "Belladonna" in nouns or "Wyrm" in nouns
    assert not rep.has_errors  # proper-noun divergences are warnings, not errors


def test_number_normalization_commas_and_dice():
    # "5,000" and "20d10 + 60" in candidate must match the reference forms
    cand = "Challenge 9 (5000 XP) Hit Points 170 (20d10+60)"
    rep = fidelity.check("x", [1], cand, REFERENCE)
    assert not rep.has_errors
