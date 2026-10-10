"""Fidelity-gate unit tests — the anti-hallucination core.

Includes the eval-suite requirement: a seeded numeric mismatch (AC 15 -> 14) must
be caught and reported as an error.
"""
from __future__ import annotations

from src.ingest import fidelity

REFERENCE = (
    "Cinderhorn Dragon\nLarge dragon, chaotic neutral\n"
    "Armor Class 15 (natural armor)\nHit Points 136 (16d10 + 48)\n"
    "Speed 40 ft., fly 60 ft.\nChallenge 8 (3,900 XP)\n"
)


def test_clean_candidate_has_no_divergences():
    rep = fidelity.check("Cinderhorn Dragon", [10], REFERENCE, REFERENCE)
    assert not rep.has_errors
    assert not rep.needs_review


def test_seeded_ac_mismatch_is_error():
    tampered = REFERENCE.replace("Armor Class 15", "Armor Class 14")
    rep = fidelity.check("Cinderhorn Dragon", [10], tampered, REFERENCE)
    assert rep.has_errors
    nums = [d.value for d in rep.divergences if d.kind == "number"]
    assert "14" in nums  # the invented value is flagged
    assert all(d.severity == "error" for d in rep.divergences if d.kind == "number")


def test_invented_proper_noun_is_warning():
    tampered = REFERENCE + "\nThe Quillmarsh Wyrm guards the lair."
    rep = fidelity.check("Cinderhorn Dragon", [10], tampered, REFERENCE)
    nouns = [d.value for d in rep.divergences if d.kind == "proper_noun"]
    assert "Quillmarsh" in nouns or "Wyrm" in nouns
    assert not rep.has_errors  # proper-noun divergences are warnings, not errors


def test_number_normalization_commas_and_dice():
    # "3,900" and "16d10 + 48" in candidate must match the reference forms
    cand = "Challenge 8 (3900 XP) Hit Points 136 (16d10+48)"
    rep = fidelity.check("x", [1], cand, REFERENCE)
    assert not rep.has_errors
