"""Anti-hallucination fidelity gate.

Compares a candidate parse (VLM/Docling/Marker) against the PyMuPDF reference text
layer. Every number and proper noun the candidate asserts must be present in the
reference. Numeric statblock fields (AC/HP/CR/abilities/speeds/damage) that diverge
are ERRORS; other divergences are warnings. Verbatim rendering always sources the
reference span, never the candidate reconstruction.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field

# numbers: 17, 5,000, 2d10+3, +5, -1, 30, DC 15  -> capture the numeric cores
_NUM_RE = re.compile(r"\d+(?:[.,]\d+)?(?:d\d+)?(?:\s*[+-]\s*\d+)?")
_DICE_RE = re.compile(r"\d+d\d+(?:\s*[+-]\s*\d+)?", re.IGNORECASE)
_PROPER_RE = re.compile(r"\b[A-Z][a-zA-Z'\-]{2,}\b")

# words that are capitalized structurally, not proper nouns worth gating on
_STOPWORDS = {
    "The", "This", "That", "When", "You", "Your", "Each", "Any", "All", "Hit",
    "Melee", "Ranged", "Weapon", "Attack", "Spell", "Save", "Damage", "Actions",
    "Action", "Bonus", "Reaction", "Legendary", "Multiattack", "Armor", "Class",
    "Points", "Speed", "Saving", "Throws", "Skills", "Senses", "Languages",
    "Challenge", "Traits", "DC", "Str", "Dex", "Con", "Int", "Wis", "Cha",
}


def _norm_num(tok: str) -> str:
    return re.sub(r"[\s,]", "", tok.lower())


def extract_numbers(text: str) -> set[str]:
    nums = set()
    for m in _DICE_RE.finditer(text):
        nums.add(_norm_num(m.group()))
    for m in _NUM_RE.finditer(text):
        tok = _norm_num(m.group())
        if tok:
            nums.add(tok)
    return nums


def extract_proper_nouns(text: str) -> set[str]:
    return {m.group() for m in _PROPER_RE.finditer(text) if m.group() not in _STOPWORDS}


@dataclass
class FidelityDivergence:
    kind: str  # "number" | "proper_noun"
    value: str
    severity: str  # "error" | "warning"


@dataclass
class FidelityReport:
    entity: str
    pages: list[int]
    divergences: list[FidelityDivergence] = field(default_factory=list)

    @property
    def has_errors(self) -> bool:
        return any(d.severity == "error" for d in self.divergences)

    @property
    def needs_review(self) -> bool:
        return bool(self.divergences)


def check(
    entity: str,
    pages: list[int],
    candidate_text: str,
    reference_text: str,
    *,
    numeric_is_error: bool = True,
    proper_noun_check: bool = True,
) -> FidelityReport:
    """Verify candidate_text's numbers/proper-nouns appear in reference_text."""
    report = FidelityReport(entity=entity, pages=list(pages))
    ref_nums = extract_numbers(reference_text)
    ref_norm = re.sub(r"[\s,]", "", reference_text.lower())

    for num in extract_numbers(candidate_text):
        if num not in ref_nums and num not in ref_norm:
            report.divergences.append(FidelityDivergence(
                "number", num, "error" if numeric_is_error else "warning"))

    if proper_noun_check:
        ref_lower = reference_text.lower()
        for noun in extract_proper_nouns(candidate_text):
            if noun.lower() not in ref_lower:
                report.divergences.append(FidelityDivergence("proper_noun", noun, "warning"))
    return report
