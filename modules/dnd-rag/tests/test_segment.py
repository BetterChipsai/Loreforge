"""Segmentation tests for feats and subclasses (needs the sample PDFs present)."""
from __future__ import annotations

import pytest

from src.config import load_config
from src.ingest.pipeline import parse_pdf
from src.ingest.segment import segment_document

cfg = load_config()
FEATS = "100 Feats and Backgrounds.pdf"
CLERIC = "Epic Heroes Encyclopedia - Cleric.pdf"


@pytest.mark.skipif(not (cfg.pdf_dir / FEATS).exists(), reason="sample PDF absent")
def test_feats_extracted():
    r = parse_pdf(cfg, cfg.pdf_dir / FEATS, parser_name="pymupdf").result
    ents = segment_document(r, FEATS)
    feats = [e for e in ents if e.kind == "feat"]
    assert len(feats) >= 50
    # at least one feat carries a parsed prerequisite, and none is a bogus mid-sentence match
    with_prereq = [e for e in feats if e.prerequisite]
    assert with_prereq
    assert all("for it" not in (e.prerequisite or "") for e in feats)
    # a feat book should not spawn a spurious subclass
    assert not [e for e in ents if e.kind == "subclass"]


@pytest.mark.skipif(not (cfg.pdf_dir / CLERIC).exists(), reason="sample PDF absent")
def test_subclass_extracted():
    r = parse_pdf(cfg, cfg.pdf_dir / CLERIC, parser_name="pymupdf").result
    subs = [e for e in segment_document(r, CLERIC) if e.kind == "subclass"]
    assert len(subs) == 1
    s = subs[0]
    assert s.parent_class == "Cleric"
    assert "Cleric" in s.name
    assert len(s.extra.get("features", [])) >= 3
    assert s.needs_review  # subclass grouping is approximate
