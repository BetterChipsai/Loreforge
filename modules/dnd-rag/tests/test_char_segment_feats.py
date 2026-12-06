"""Feats and subclasses, and the level gate ('at 3rd level') that tells the two apart: which
blocks count as gated, how many gates make a class supplement, and every field of the entities
both segmenters emit.

Synthetic ParseResult fixtures with invented text — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

import random
import re
from re import _parser as rx

import pytest

from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.segment import (
    _LEVEL_GATE,
    _clean,
    segment_document,
    segment_feats,
    segment_subclasses,
)


def _blk(text: str, y: float, size: float = 10.0, page: int = 1) -> Block:
    return Block(text=text, bbox=(50.0, y, 250.0, y + 12), page=page, spans=[],
                 max_size=size, column=0)


def _result(blocks: list[Block], ocr_pages: tuple[int, ...] = ()) -> ParseResult:
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    pages = [PageBlocks(page=p, width=400, height=800, blocks=bl,
                        provenance="ocr_derived" if p in ocr_pages else "digital")
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf",
                       parser_version="2", pages=pages, meta={"toc": []})


def _fields(ent) -> dict:
    """The fields an entity sets (everything that differs from an empty Entity)."""
    return {k: v for k, v in ent.model_dump().items() if v not in (None, [], {}, "", False)}


# --- feats ------------------------------------------------------------------------------------
def _talents() -> list[Block]:
    return [
        _blk("Hearth Options", 20, size=24),
        _blk("This chapter lists a few talents for travellers.", 50),
        _blk("They are offered in no special order.", 62),
        _blk("Pick whichever suits the table.", 74),
        _blk("Lantern Bearer", 100, size=16),
        _blk("Prerequisite: Dexterity 13\nor a steady hand", 120),
        _blk("You can light a lantern as a bonus action.", 144),
        _blk("Quiet Step", 170, size=16),
        _blk("You gain a +1 bonus to walking softly.", 190),
        _blk("Keen Eye Prerequisite: Wisdom 13", 20, size=16, page=2),
        _blk("Whenever you look for hidden doors, you have a hunch.", 40, page=2),
        _blk("Tall Tale", 70, size=16, page=2),
        _blk("At 4th level you may spin a yarn.", 90, page=2),     # one gate: a class feature
    ]


def test_feat_book_emits_every_benefit_heading_and_flags_the_one_without_a_prerequisite():
    feats = segment_feats(_result(_talents()), "Books/Hearthside Feats.pdf")
    assert [_fields(e) for e in feats] == [
        {"id": "books-hearthside-feats-c61ba3e1-feat-lantern-bearer-p1",
         "name": "Lantern Bearer", "kind": "feat", "source_pdf": "Books/Hearthside Feats.pdf",
         "pages": [1], "bbox": (50.0, 100.0, 250.0, 112.0), "provenance": "digital",
         "raw_span": "Lantern Bearer\nPrerequisite: Dexterity 13\nor a steady hand\n"
                     "You can light a lantern as a bonus action.",
         "body_text": "Lantern Bearer. Lantern Bearer\nPrerequisite: Dexterity 13\n"
                      "or a steady hand\nYou can light a lantern as a bonus action.",
         # quirk, pinned for the cleanup; free to fix deliberately
         "prerequisite": "Dexterity 13"},                    # its second line is left out
        {"id": "books-hearthside-feats-c61ba3e1-feat-quiet-step-p1",
         "name": "Quiet Step", "kind": "feat", "source_pdf": "Books/Hearthside Feats.pdf",
         "pages": [1], "bbox": (50.0, 170.0, 250.0, 182.0), "provenance": "digital",
         "needs_review": True,
         "raw_span": "Quiet Step\nYou gain a +1 bonus to walking softly.",
         "body_text": "Quiet Step. Quiet Step\nYou gain a +1 bonus to walking softly."},
        {"id": "books-hearthside-feats-c61ba3e1-feat-keen-eye-p2",
         "name": "Keen Eye", "kind": "feat", "source_pdf": "Books/Hearthside Feats.pdf",
         "pages": [2], "bbox": (50.0, 20.0, 250.0, 32.0), "provenance": "digital",
         "raw_span": "Keen Eye Prerequisite: Wisdom 13\n"
                     "Whenever you look for hidden doors, you have a hunch.",
         "body_text": "Keen Eye. Keen Eye Prerequisite: Wisdom 13\n"
                      "Whenever you look for hidden doors, you have a hunch.",
         "prerequisite": "Wisdom 13"},
    ]


def test_other_books_emit_only_the_entries_with_a_prerequisite_line():
    feats = segment_feats(_result(_talents()), "Books/Hearthside Guide.pdf")
    assert [(e.name, e.prerequisite, e.needs_review) for e in feats] == [
        ("Lantern Bearer", "Dexterity 13", False), ("Keen Eye", "Wisdom 13", False)]


def test_one_or_two_level_gates_make_no_subclass_and_leave_the_feats():
    blocks = _talents() + [_blk("Starting at 6th level the yarn grows longer.", 102, page=2)]
    res = _result(blocks)
    assert segment_subclasses(res, "Books/Hearthside Feats.pdf") == []
    ents = segment_document(res, "Books/Hearthside Feats.pdf")
    assert [(e.kind, e.name) for e in ents] == [
        ("feat", "Lantern Bearer"), ("feat", "Quiet Step"), ("feat", "Keen Eye")]


def test_feat_region_on_an_ocr_page_is_ocr_derived():
    feats = segment_feats(_result(_talents(), ocr_pages=(2,)), "Books/Hearthside Feats.pdf")
    assert [(e.name, e.provenance) for e in feats] == [
        ("Lantern Bearer", "digital"), ("Quiet Step", "digital"), ("Keen Eye", "ocr_derived")]


# --- subclasses -------------------------------------------------------------------------------
def _supplement(intro: str = "New options for the cleric, written for long campaigns.",
                heading: str = "Ember Cleric Domain") -> list[Block]:
    return [
        _blk("EMBER PATHS", 20, size=24),
        _blk(intro, 50),
        _blk(heading, 80, size=16),
        _blk("Keepers of the banked fire.", 100),
        _blk("Kindled Hands", 130, size=14),
        _blk("Starting at 3rd level, you can warm a cup by touch.", 150),
        _blk("BEGINNING AT 7TH LEVEL, your lantern never gutters.", 170),
        _blk("Ash Walk", 20, size=14, page=2),
        _blk("Padding line one.", 40, page=2),
        _blk("Padding line two.", 52, page=2),
        _blk("Padding line three.", 64, page=2),
        _blk("Padding line four.", 76, page=2),
        # gates that only exist once the glyphs are cleaned: a dropped private-use glyph inside
        # the word, a control character and no-break spaces between the words
        _blk("When you reach 11th le\uf0d7vel you can cross embers unharmed.", 88, page=2),
        _blk("Gate by control: at\x0315th level the hearth answers.", 100, page=2),
        _blk("By\u00a018th\u00a0level you are the hearth.", 112, page=2),
        # no gates: a spell level, a bare 'level 3', a ligature that only looks like the word
        _blk("A 3rd-level spell is not a gate, nor is level 3.", 124, page=2),
        _blk("Nor is at 3rd ﬂevel, a misprint.", 136, page=2),
        _blk("You can also hum.", 148, page=2),
    ]


_FEATURES = [
    {"name": "Kindled Hands", "text": "Starting at 3rd level, you can warm a cup by touch."},
    {"name": "Kindled Hands", "text": "BEGINNING AT 7TH LEVEL, your lantern never gutters."},
    {"name": "Feature", "text": "When you reach 11th level you can cross embers unharmed."},
    {"name": "Feature", "text": "Gate by control: at 15th level the hearth answers."},
    {"name": "Feature", "text": "By 18th level you are the hearth."},
]


def test_class_supplement_yields_one_subclass_holding_every_gated_block():
    (sub,) = segment_subclasses(_result(_supplement()), "Books/Ember Paths.pdf")
    assert _fields(sub) == {
        "id": "books-ember-paths-b7b01958-subclass-ember-cleric-domain-p1",
        "name": "Ember Cleric Domain", "kind": "subclass", "source_pdf": "Books/Ember Paths.pdf",
        "pages": [1, 2], "bbox": (50.0, 80.0, 250.0, 92.0), "provenance": "digital",
        "needs_review": True, "parent_class": "Cleric",
        "raw_span": "Kindled Hands. Starting at 3rd level, you can warm a cup by touch.\n"
                    "Kindled Hands. BEGINNING AT 7TH LEVEL, your lantern never gutters.\n"
                    "Feature. When you reach 11th level you can cross embers unharmed.\n"
                    "Feature. Gate by control: at 15th level the hearth answers.\n"
                    "Feature. By 18th level you are the hearth.",
        "body_text": "Ember Cleric Domain (Cleric). "
                     "Kindled Hands Kindled Hands Feature Feature Feature",
        "extra": {"features": _FEATURES},
    }


def test_class_supplement_yields_no_feats_even_in_a_feat_book():
    res = _result(_supplement())
    assert segment_feats(res, "Books/Ember Paths Feats.pdf") == []
    ents = segment_document(res, "Books/Ember Paths Feats.pdf")
    assert [(e.kind, e.name) for e in ents] == [("subclass", "Ember Cleric Domain")]


@pytest.mark.parametrize("intro, heading, name, parent, bbox", [
    # no heading names the parent class -> 'Epic <Class>', boxed by the first gated block
    ("New options for the cleric, written for long campaigns.", "Circle of Embers",
     "Epic Cleric", "Cleric", (50.0, 150.0, 250.0, 162.0)),
    # no class word in the book -> the first subclass-keyword heading
    ("New options, written for long campaigns.", "Circle of Embers",
     "Circle of Embers", None, (50.0, 150.0, 250.0, 162.0)),
    # ... and without such a heading, the bare word
    ("New options, written for long campaigns.", "Keepers of Embers",
     "Subclass", None, (50.0, 150.0, 250.0, 162.0)),
])
def test_subclass_name_fallbacks(intro, heading, name, parent, bbox):
    (sub,) = segment_subclasses(_result(_supplement(intro, heading)), "Books/Ember Paths.pdf")
    assert (sub.name, sub.parent_class, sub.bbox) == (name, parent, bbox)
    assert sub.extra == {"features": _FEATURES}
    # quirk, pinned for the cleanup; free to fix deliberately
    assert sub.body_text.startswith(f"{name} ({parent or ''}). Kindled Hands ")   # an empty '()'


def test_three_gates_are_the_threshold():
    blocks = _supplement()[:7] + [_blk("By 9th level you can bank a fire.", 190)]
    (sub,) = segment_subclasses(_result(blocks), "Books/Ember Paths.pdf")
    assert [f["text"] for f in sub.extra["features"]] == [
        "Starting at 3rd level, you can warm a cup by touch.",
        "BEGINNING AT 7TH LEVEL, your lantern never gutters.",
        "By 9th level you can bank a fire."]
    assert segment_subclasses(_result(blocks[:-1]), "Books/Ember Paths.pdf") == []


# --- the gate's shortcut ------------------------------------------------------------------------
# A block is only tried against the gate pattern when its cleaned text holds the word 'level'
# (in any case). That is only right while every text the pattern matches holds the word.
_SPACES = " \t\n\u2003"
_DIGITS = "0123456789\u0663\uff13"


def _draw(tree, rng: random.Random) -> str:
    """One text the parsed pattern `tree` matches, its alternatives and repeats picked by `rng`."""
    out = []
    for op, arg in tree:
        if op is rx.LITERAL:
            out.append(chr(arg))
        elif op is rx.AT and arg is rx.AT_BOUNDARY:
            pass                                   # the text around the drawn one sees to it
        elif op is rx.BRANCH:
            out.append(_draw(rng.choice(arg[1]), rng))
        elif op is rx.SUBPATTERN:
            out.append(_draw(arg[3], rng))
        elif op in (rx.MAX_REPEAT, rx.MIN_REPEAT):
            low, high, item = arg
            out += [_draw(item, rng) for _ in range(rng.randint(low, min(high, low + 2)))]
        elif op is rx.IN and arg == [(rx.CATEGORY, rx.CATEGORY_SPACE)]:
            out.append(rng.choice(_SPACES))
        elif op is rx.IN and arg == [(rx.CATEGORY, rx.CATEGORY_DIGIT)]:
            out.append(rng.choice(_DIGITS))
        else:                                      # a construct this helper has to learn first
            raise AssertionError(f"cannot draw a text for {op} {arg}")
    return "".join(out)


def _drawn_gates(n: int = 3000) -> list[str]:
    """Texts drawn from the gate pattern itself (so from any alternative added to it), in the
    cases an ignore-case pattern takes."""
    assert _LEVEL_GATE.flags & re.IGNORECASE
    rng = random.Random(1107)
    tree = rx.parse(_LEVEL_GATE.pattern, _LEVEL_GATE.flags)
    gates = [rng.choice((str, str.upper, str.title, str.swapcase))(_draw(tree, rng))
             for _ in range(n)]
    assert all(_LEVEL_GATE.fullmatch(g) for g in gates)
    return gates


_HAND_PICKED = [
    ("at 3rd level", True), ("Starting at 1st level, you hum.", True),
    ("WHEN YOU REACH 20TH LEVEL", True), ("Beginning At 2nd Level", True),
    ("by\n14th\tlevel", True), ("at 3rd levels", True), ("...at 3rd LeVeL.", True),
    ("at 1\u017ft level", True),                   # long s: equal to 's' when case is ignored
    ("at \uff13rd level", True),                   # a full-width digit is a digit
    ("at 3rd le\uf0d7vel", True),                  # the word is whole only after the cleanup
    ("at\u00a03rd\x03level", True),
    ("at 3rd \ufb02evel", False), ("at 3rd l\u0435vel", False),     # a ligature; a Cyrillic 'e'
    ("at 3rd lev el", False), ("at 3rd lvl", False), ("at 3 level", False),
    ("bat 3rd level", False), ("a 3rd-level spell", False), ("level 3", False),
    ("at 3rd", False), ("", False),
]


# new with the cleanup (not a pin of older behaviour): guards the fast path
def test_every_text_the_gate_pattern_matches_holds_the_word_looked_for_first():
    gates = _drawn_gates()
    assert len(set(gates)) > 1000
    for text in gates + [f"Padding. {g}, and more." for g in gates]:
        assert _LEVEL_GATE.search(text) and "level" in text.lower(), ascii(text)
    for text, gated in _HAND_PICKED:
        cleaned = _clean(text)
        assert (_LEVEL_GATE.search(cleaned) is not None) == gated, ascii(text)
        assert "level" in cleaned.lower() or not gated, ascii(text)


def _gated_blocks(texts: list[str]) -> list[str]:
    """The cleaned text of every block the segmenter took for a gate, in order."""
    blocks = [_blk(text, 12.0 * i) for i, text in enumerate(texts)]
    (sub,) = segment_subclasses(_result(blocks), "Books/Ember Paths.pdf")
    return [f["text"] for f in sub.extra["features"]]


# new with the cleanup (not a pin of older behaviour): guards the fast path
def test_gated_blocks_are_the_ones_the_pattern_alone_finds_in_generated_text():
    rng = random.Random(4418)
    noise = ["", "Padding. ", "level ", "LEVEL", "at ", "3rd ", "by 3rd", " lev", "el", "x",
             "\n", "\u00a0", "\uf0d7", "\x03", "\ufb02evel"]
    texts = [text for text, _gated in _HAND_PICKED]
    assert _gated_blocks(texts) == [_clean(text) for text, gated in _HAND_PICKED if gated]
    for gate in _drawn_gates():
        at = rng.randrange(len(gate) + 1)
        # as drawn; with a glyph the cleanup drops, or turns into a blank, put in somewhere;
        # or broken by a letter
        texts += [gate, gate[:at] + rng.choice("\uf0d7\x03\u00a0x") + gate[at:]]
        texts.append(rng.choice(noise) + rng.choice(texts[-2:]) + rng.choice(noise))
    for _ in range(2000):
        texts.append("".join(rng.choice(noise) for _ in range(rng.randrange(1, 8))))
    # the pattern tried on every cleaned text, as it was before the shortcut
    cleaned = [_clean(text) for text in texts]
    by_pattern = [c for c in cleaned if _LEVEL_GATE.search(c)]
    assert _gated_blocks(texts) == by_pattern
    # the generator reaches each side: gates, gates the cleanup completes, texts that hold the
    # word without a gate, and texts without the word
    with_word = [c for c in cleaned if "level" in c.lower()]
    assert len(by_pattern) > 3000
    assert sum("level" not in t.lower() and _LEVEL_GATE.search(c) is not None
               for t, c in zip(texts, cleaned, strict=True)) > 100
    assert len(with_word) - len(by_pattern) > 300
    assert len(cleaned) - len(with_word) > 300
