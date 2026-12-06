"""Characterization of the Q&A helpers around the LLM answer: the fallback excerpt
(`_best_window`) on exact text, a mis-cited sentence re-cited to its supporter whatever ends
it, the document-frequency lookup `assemble` hands the topic, and the source-image renderer.
Invented text, a synthetic index and a PDF drawn with PyMuPDF; no models."""
from __future__ import annotations

import pymupdf
import pytest

from src.answer import context, llm
from src.answer.ask import _best_window
from src.answer.crops import PageNotFound, render_crop_png, save_crop
from src.ingest.chunk import Passage
from tests._library import build_index

# --- the fallback excerpt ------------------------------------------------------------------
_OIL = ("Lantern oil burns for six hours. A hooded lantern sheds light in a cone. "
        "Mélusine's half-orc porters can’t carry more than ten flasks each. "
        "Smugglers hide flasks under false floors! Do the porters complain? Rarely. "
        "Pursuers gain ground when a porter drops a flask, and the pursuer's dogs follow the "
        "oil. Chased porters scatter into the reed beds; chasing them there is slow work. "
        "The harbour watch fines each smuggler twelve silver per flask found.")


@pytest.mark.parametrize("question,width,window", [
    ("How do pursuers chase the porters?", 120,
     "…Pursuers gain ground when a porter drops a flask, and the pursuer's dogs follow the oil. "
     "Chased porters scatter into…"),
    ("How do pursuers chase the porters?", 200,
     "…Do the porters complain? Rarely. Pursuers gain ground when a porter drops a flask, and "
     "the pursuer's dogs follow the oil. Chased porters scatter into the reed beds; chasing "
     "them there is slow work.…"),
    ("Mélusine's half-orc", 90,
     "…Mélusine's half-orc porters can’t carry more than ten flasks each. Smugglers hide "
     "flasks…"),
    ("what does the harbour watch fine?", 80,
     "…The harbour watch fines each smuggler twelve silver per flask found."),
    ("the of a", 100,                                    # no topic word: the latest start wins
     "…Do the porters complain? Rarely. Pursuers gain ground when a porter drops a flask, and "
     "the…"),
    ("flask", 60, "…Smugglers hide flasks under false floors! Do the porters…"),
    ("smuggler's floors", 75,
     "…Smugglers hide flasks under false floors! Do the porters complain? Rarely.…"),
    ("lantern oil", 500, _OIL),                          # fits: returned whole
])
def test_the_excerpt_is_the_window_most_about_the_question(question, width, window):
    assert _best_window(_OIL, question, width) == window
    spaced = _OIL.replace(". ", ".\n\n").replace(" a ", " \t a  ")
    assert _best_window(spaced, question, width) == window      # whitespace is collapsed first


def test_the_excerpt_of_short_or_unbroken_text():
    assert _best_window("  Short \n text.  ", "anything", 40) == "Short text."
    assert _best_window("word " * 40, "word", 50) == "word " * 9 + "word…"
    unbroken = "Onelongunbrokenstringwithoutanyspaces" * 3 + " tail word here"
    assert _best_window(unbroken, "tail", 30) == "Onelongunbrokenstringwithoutan…"


# --- re-citing a mis-cited sentence --------------------------------------------------------
_FEVER = [("[A.pdf p.7]", "Marsh fever is carried by gnats; resist it with a Constitution save."),
          ("[B.pdf p.19]", "A bout of marsh fever lasts 2d6 hours."),
          ("[C.pdf p.4]", "Curing marsh fever: a night beside a peat fire, a draught of willow "
                          "tea, or a vigil at the standing stone.")]
_CURE = ("Curing marsh fever takes a night beside a peat fire, willow tea or a vigil at the "
         "standing stone")


@pytest.mark.parametrize("end", [".", ":", "!", "", "...", ";", "?!", ".:;"])
def test_a_recited_sentence_keeps_its_closing_punctuation_after_the_tag(end):
    out = llm.ground_qa(f"{_CURE} [A.pdf p.7][B.pdf p.19]{end}", _FEVER)
    assert out == f"{_CURE} [C.pdf p.4]{end}"


def test_a_recited_sentence_is_tidied_and_keeps_its_place_in_a_list():
    loose = _CURE.replace("fire,", "fire ,") + "  [A.pdf p.7] ."
    assert llm.ground_qa(loose, _FEVER) == f"{_CURE} [C.pdf p.4]."
    listed = ("- Curing marsh fever takes a night beside a peat fire [B.pdf p.19]:\n"
              "- A bout lasts 2d6 hours [B.pdf p.19].")
    assert llm.ground_qa(listed, _FEVER) == (
        "- Curing marsh fever takes a night beside a peat fire [C.pdf p.4]:\n"
        "- A bout lasts 2d6 hours [B.pdf p.19].")


# --- the topic's document frequencies ------------------------------------------------------
def test_assemble_gives_the_topic_the_index_term_counts(tmp_path, monkeypatch):
    idx = build_index(tmp_path, monkeypatch, ["grappl", "athletics", "falling"], [
        Passage("r-p1-c0", "Rules.pdf", 1, "GRAPPLING\nA grapple is an Athletics check."),
        Passage("r-p2-c0", "Rules.pdf", 2, "Falling damage is 1d6 per 10 feet fallen.")])
    made = []

    class _Topic(context.Topic):
        def __init__(self, question, df=None):
            made.append((question, df))
            super().__init__(question, df=df)

    monkeypatch.setattr(context, "Topic", _Topic)
    srcs = context.assemble(idx.cfg, idx, "How does grappling work?")
    assert made == [("How does grappling work?", idx.term_df)]
    assert made[0][1]("grappl") == 1 and made[0][1]("zzzz") == 0
    assert [s.citation for s in srcs] == ["[Rules.pdf p.1]"]
    idx.close()


# --- source images -------------------------------------------------------------------------
_PNG = b"\x89PNG\r\n\x1a\n"


def _pdf(tmp_path):
    path = tmp_path / "Drawn Book.pdf"
    doc = pymupdf.open()
    doc.new_page(width=300, height=400).insert_text((36, 60), "An invented page", fontsize=10)
    doc.save(path)
    doc.close()
    return path


def _size(png: bytes) -> tuple[int, int]:
    pix = pymupdf.Pixmap(png)
    return pix.width, pix.height


def test_a_page_or_a_region_of_it_renders_as_png(tmp_path):
    path = _pdf(tmp_path)
    page = render_crop_png(path, 1, dpi=72)
    assert page.startswith(_PNG) and _size(page) == (300, 400)
    assert _size(render_crop_png(path, 1)) == (625, 834)                 # 150 dpi by default
    crop = render_crop_png(path, 1, bbox=(30, 50, 130, 70), dpi=72)      # + 6 pt padding
    assert crop.startswith(_PNG) and _size(crop) == (112, 32)
    edge = render_crop_png(path, 1, bbox=(-20, 2, 500, 398), dpi=72)     # clipped to the page
    assert _size(edge) == (300, 400)
    assert render_crop_png(path, 1, (30, 50, 130, 70), 72, 0.0) != crop
    for missing in (0, 2, -1):
        with pytest.raises(PageNotFound, match=rf"^Drawn Book\.pdf has no page {missing}$"):
            render_crop_png(path, missing)
    assert issubclass(PageNotFound, LookupError)


def test_save_crop_writes_the_png_and_makes_its_folder(tmp_path):
    path = _pdf(tmp_path)
    out = tmp_path / "reports" / "crops" / "an-entity.png"
    assert save_crop(path, 1, out, bbox=(30, 50, 130, 70), dpi=72) == out
    assert out.read_bytes() == render_crop_png(path, 1, (30, 50, 130, 70), 72)
    assert save_crop(path, 1, out) == out and _size(out.read_bytes()) == (625, 834)
    with pytest.raises(PageNotFound):
        save_crop(path, 3, tmp_path / "never" / "x.png")
    # quirk, pinned for the cleanup; free to fix deliberately
    assert (tmp_path / "never").is_dir()                 # the folder is made before the render
