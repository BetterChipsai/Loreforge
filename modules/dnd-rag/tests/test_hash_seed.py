"""What a user is shown is the same after a restart of the service. Python orders a set of
strings differently in every process (PYTHONHASHSEED), so a result read off a set's order
changes between two runs on the same question. Every case here runs in fresh interpreters under
several hash seeds and must give one result, the expected one, in all of them.
Invented text; no models."""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from src.answer import llm, suggest
from src.answer.ask import _best_window
from src.ingest.entities import Entity

_ROOT = Path(__file__).resolve().parents[1]
_SEEDS = ("0", "1", "2", "3", "4", "5")

# --- the fallback excerpt ------------------------------------------------------------------
# 'ferrymen' and 'ferry' in the text match both question words 'ferrymen' and 'ferry';
# 'ferryboat' matches only 'ferry'
_FERRY = ("The marsh road floods each spring, and the reed cutters wait for it. "
          "The ferrymen moor the ferryboat below the old weir at dusk. "
          "Tolls are chalked on the weir gate, and nobody haggles over them. "
          "One ferry leaves at dawn, a second ferry at noon, the last ferry by lamplight. "
          "Cattle cross only on market days.")
_DUSK = "…The ferrymen moor the ferryboat below the old weir at dusk. Tolls are chalked on the weir…"
_DAWN = "…One ferry leaves at dawn, a second ferry at noon, the last ferry by lamplight. Cattle…"

# --- citations -----------------------------------------------------------------------------
_VOL1 = ("[Reedmere Vol 1.pdf p.7]", "A bout of marsh fever lasts 2d6 hours.")
_VOL2 = ("[Reedmere Vol 2.pdf p.7]", "Marsh fever lasts 2d6 hours unless treated.")
_BOUT = "Marsh fever lasts 2d6 hours [Reedmere Vol.pdf p.7]."       # which volume? either fits
# the folder 'Marsh Roads' and the book 'Roads Atlas' are equally long and overlap in
# 'Marsh Roads Atlas'; taking one out leaves 'Atlas', the other 'Marsh'
_ATLAS = [("[Marsh Roads/Roads Atlas.pdf p.3]", "The marsh toll is two silver per cart.")]
_TAG = "[Marsh Roads/Roads Atlas.pdf p.3]"
_TALES = [("[My Atlas.pdf p.12]", "The ferry toll is two silver."),
          ("[12 Tales.pdf p.4]", "The ferry toll is two silver.")]

# --- a suggestion's reason -----------------------------------------------------------------
_CIRCLET = Entity(id="circlet", name="Thorn Circlet", kind="item", source_pdf="Loot.pdf",
                  pages=[4], raw_span="Thorn Circlet.",
                  body_text="A crown of briars worn by the priests of Vael.")
_REQUEST = "loot for a Vael’thorn cultist"       # typed on a phone: a curly apostrophe


def shown() -> dict[str, object]:
    """Each case's result, as JSON can carry it."""
    terms = suggest._request_terms(_REQUEST)
    return {
        "excerpt, 'ferrymen' asked first": _best_window(
            _FERRY, "When do the ferrymen run the ferry?", 90),
        "excerpt, 'ferry' asked first": _best_window(
            _FERRY, "Which ferry do the ferrymen run?", 90),
        "near-miss file name, volume 1 ranked first": llm.ground_qa(_BOUT, [_VOL1, _VOL2]),
        "near-miss file name, volume 2 ranked first": llm.ground_qa(_BOUT, [_VOL2, _VOL1]),
        "overlapping titles in a cited sentence": llm.ground_qa(
            f"Marsh Roads Atlas lists bridge tolls {_TAG}.", _ATLAS),
        "overlapping titles in an uncited sentence": llm.ground_qa(
            f"The toll is two silver per cart {_TAG}. Marsh Roads Atlas toll.", _ATLAS),
        "a file name after a bare page number": llm._bracket_bare_citations(
            "See My Atlas.pdf p.12 Tales.pdf p.4.", _TALES),
        "request terms": [list(t) for t in terms],
        "reason": suggest._evidence_reason(_CIRCLET, [], terms=terms),
    }


_EXPECTED = {
    # a text word that matches several question words counts for the one asked first
    "excerpt, 'ferrymen' asked first": _DUSK,
    "excerpt, 'ferry' asked first": _DAWN,
    # a file name as close to two retrieved books on that page: the better-ranked one
    "near-miss file name, volume 1 ranked first": "Marsh fever lasts 2d6 hours " + _VOL1[0] + ".",
    "near-miss file name, volume 2 ranked first": "Marsh fever lasts 2d6 hours " + _VOL2[0] + ".",
    # equally long names come out in path order: 'Marsh Roads' before 'Roads Atlas'
    "overlapping titles in a cited sentence": "",
    "overlapping titles in an uncited sentence": f"The toll is two silver per cart {_TAG}.",
    # and in retrieval order: 'My Atlas.pdf' before '12 Tales.pdf'
    "a file name after a bare page number": "See [My Atlas.pdf p.12] Tales.pdf p.4.",
    # a word's stems in alphabetical order
    "request terms": [["vael’thorn", "thorn"], ["vael’thorn", "vael"],
                      ["cultist", "cultist"]],
    "reason": "Matches: vael’thorn (name), vael’thorn (text)",
}


@pytest.fixture(scope="module")
def by_seed() -> dict[str, dict]:
    """`shown()` as a fresh interpreter computes it under each hash seed."""
    code = "import json; from tests.test_hash_seed import shown; print(json.dumps(shown()))"
    out = {}
    for seed in _SEEDS:
        run = subprocess.run([sys.executable, "-c", code], cwd=_ROOT, capture_output=True,
                             env={**os.environ, "PYTHONHASHSEED": seed}, check=False)
        assert run.returncode == 0, run.stderr.decode("utf-8", "replace")
        out[seed] = json.loads(run.stdout)
    return out


def test_every_case_has_an_expected_result():
    assert set(shown()) == set(_EXPECTED)


@pytest.mark.parametrize("case", sorted(_EXPECTED))
def test_the_result_is_the_same_under_every_hash_seed(by_seed, case):
    assert {seed: got[case] for seed, got in by_seed.items()} == \
        {seed: _EXPECTED[case] for seed in _SEEDS}
