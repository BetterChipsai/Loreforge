"""Q&A context assembly (src/answer/context.py). End-to-end cases run on a tiny real index
(SQLite + LanceDB in a temp dir, bag-of-words embedder); packing rules are unit-tested on
hand-made pieces. Offline — no model, no LLM."""
from __future__ import annotations

import numpy as np

from src.answer import context, llm
from src.answer.context import _header, _pack, _Piece, _pieces, _Section, assemble
from src.config import Config
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from src.retrieve.search import Hit
from src.retrieve.topic import Topic
from tests._library import build_index

_CLIMB = ("Climbing a sheer wall costs extra movement and may need a check. Swimming through "
          "rough water is slow. A long jump covers a number of feet up to your Strength score "
          "if you move first. A high jump reaches three feet plus your Strength modifier.")
_GRAB = ("When you want to grab a creature or wrestle with it, you can make a grapple attack. "
         "Using a free hand, you try to seize the target with a grapple check, contested by "
         "the target's Athletics or Acrobatics.")


def _grapple_book() -> list[Passage]:
    """p.10: the 'GRAPPLING' heading ends chunk 0; chunk 1 (which repeats chunk 0's last 200
    chars, as the chunker does) holds the rule. p.12 is unrelated."""
    c0 = _CLIMB + "\nGRAPPLING"
    return [Passage("r-p10-c0", "Rules.pdf", 10, c0),
            Passage("r-p10-c1", "Rules.pdf", 10, c0[-200:] + "\n" + _GRAB),
            Passage("r-p12-c0", "Rules.pdf", 12, "Falling damage is 1d6 per 10 feet fallen.")]


_VOCAB = ["grappl", "athletics", "climb", "wall", "falling", "commander", "thorne", "watch",
          "underking", "contents", "gradford"]


def test_heading_at_the_end_of_the_previous_chunk_is_pulled_in(tmp_path, monkeypatch):
    # regression (grappling): only the rule chunk is retrieved; its 'GRAPPLING' heading sits at
    # the end of the previous chunk, which no retriever ranks
    idx = build_index(tmp_path, monkeypatch, _VOCAB, _grapple_book(), candidate_k=1)
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    assert [s.citation for s in srcs] == ["[Rules.pdf p.10]"]
    s = srcs[0]
    assert s.ids == ["r-p10-c0", "r-p10-c1"]
    assert s.text == "GRAPPLING\n" + _GRAB            # trimmed to the heading, overlap stripped
    assert s.source_pdf == "Rules.pdf" and s.page == 10 and s.kind == "passage"


def test_assembly_never_reencodes_stored_text(tmp_path, monkeypatch):
    # regression: every candidate passage and entity body was re-encoded per question (~30 s)
    idx = build_index(tmp_path, monkeypatch, _VOCAB, _grapple_book(), _thorne())
    idx.emb.encoded.clear()
    assemble(idx.cfg, idx, "How does grappling work?")
    assemble(idx.cfg, idx, "Who is Commander Thorne?")
    assert idx.emb.encoded == ["How does grappling work?", "Who is Commander Thorne?"]


def test_sections_follow_reading_order_one_source_per_page(tmp_path, monkeypatch):
    lore = "Grappling Holds\n" + "A grapple hold pins the target. " * 8   # repetitive on purpose
    book = [Passage("g-p3-c0", "G.pdf", 3, lore),
            Passage("g-p3-c1", "G.pdf", 3, lore[-200:] + "\nA grapple ends when you let go."),
            Passage("g-p4-c0", "G.pdf", 4, "Escaping a grapple: the target uses its action."),
            Passage("g-p5-c0", "G.pdf", 5, "A climb up a wall is slow work in the mountains.")]
    idx = build_index(tmp_path, monkeypatch, _VOCAB, book)
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    assert [s.citation for s in srcs] == ["[G.pdf p.3]", "[G.pdf p.4]"]
    assert srcs[0].ids == ["g-p3-c0", "g-p3-c1"]
    assert srcs[0].text.count("A grapple hold pins the target.") == 8   # overlap not repeated


def test_contents_page_never_takes_a_slot(tmp_path, monkeypatch):
    toc = "\n".join(["Contents", "Grappling ........ 10", "Grappling Holds .. 11",
                     "Escaping a Grapple 12", "Climbing ......... 13", "Falling .......... 14"])
    book = [Passage("r-p2-c0", "Rules.pdf", 2, toc), *_grapple_book()]
    idx = build_index(tmp_path, monkeypatch, _VOCAB, book)
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    assert srcs and all(s.page != 2 for s in srcs)


def test_contents_page_never_leads_into_a_section(tmp_path, monkeypatch):
    # regression: the contents page just before the rule ('Grappling 3' reads as a heading
    # naming the topic) was pulled in as the seed's lead-in and took Source 1
    toc = "\n".join(["Contents", "Introduction 1", "Grappling 3", "Grappling Holds 4",
                     "Climbing 5", "Swimming 6", "Falling 7", "Credits 8"])
    rule = ("You can use the Attack action to make a special melee attack, a grapple. You try to "
            "seize the target with a grapple check, an Athletics check contested by the "
            "target's Athletics or Acrobatics check.")
    book = [Passage("r-p2-c0", "Rules.pdf", 2, toc), Passage("r-p3-c0", "Rules.pdf", 3, rule),
            Passage("r-p40-c0", "Rules.pdf", 40, "Index of everything. The end.")]
    idx = build_index(tmp_path, monkeypatch, _VOCAB, book, candidate_k=1)
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    assert [(s.citation, s.ids) for s in srcs] == [("[Rules.pdf p.3]", ["r-p3-c0"])]


def _warden(raw_extra: int) -> tuple[Passage, Entity]:
    """A creature whose page chunk is its statblock; the entity's own text is longer."""
    block = ("Grimlock Warden\nMedium humanoid\nArmor Class 15 (hide)\nHit Points 60 (8d8 + 24)\n"
             "Speed 30 ft.\nChallenge 4\n")
    e = Entity(id="w-warden", name="Grimlock Warden", kind="creature", source_pdf="W.pdf",
               pages=[5], cr=4, cr_text="4", body_text="grimlock warden",
               raw_span=block + "The warden guards the deep gate. " * raw_extra)
    return Passage("w-p5-c0", "W.pdf", 5, block + "It guards the deep gate."), e


def test_statblock_chunk_stands_in_when_its_entity_does_not_fit(tmp_path, monkeypatch):
    # regression: the entity superseded its page's statblock chunk before packing; when the
    # entity then lost the budget race, the creature was in neither form (here: no context)
    chunk, e = _warden(raw_extra=40)                         # entity ~1400 chars, chunk ~150
    idx = build_index(tmp_path, monkeypatch, ["grimlock", "warden"], [chunk], [e],
                      max_context_chars=1000)
    srcs = assemble(idx.cfg, idx, "What is the Armor Class of the Grimlock Warden?")
    assert [(s.citation, s.kind, s.ids) for s in srcs] == [("[W.pdf p.5]", "passage", ["w-p5-c0"])]
    assert "Armor Class 15" in srcs[0].text


def test_statblock_chunk_stays_out_when_its_entity_is_packed(tmp_path, monkeypatch):
    chunk, e = _warden(raw_extra=2)
    idx = build_index(tmp_path, monkeypatch, ["grimlock", "warden"], [chunk], [e])
    srcs = assemble(idx.cfg, idx, "What is the Armor Class of the Grimlock Warden?")
    assert [(s.kind, s.ids) for s in srcs] == [("entity", ["w-warden"])]


class _EntityIndex:
    def __init__(self, hits):
        self.hits = hits

    def entity_hits(self, question, k):
        return self.hits


class _Pages:
    def last_page(self, pdf):
        return 300


def test_a_version_group_clears_the_floor_when_any_version_does():
    # regression: every version got the best-SCORING version's cosine; when that one was just
    # under the floor, the whole creature was dropped although another version cleared it
    def ogre(cr: int, page: int) -> Entity:
        return Entity(id=f"o{cr}", name=f"Ogre Chief (CR {cr})", kind="creature",
                      source_pdf="M.pdf", pages=[page], cr=cr, cr_text=str(cr),
                      raw_span=f"Ogre Chief (CR {cr})\nArmor Class 15\nHit Points {cr * 20}\n")
    cfg, q = Config(), "Who is the Ogre Chief?"
    index = _EntityIndex([(Hit(ogre(5, 10), 0.1, retrievers={"fts": 2}), 0.501),
                          (Hit(ogre(8, 11), 0.1, retrievers={"fts": 1}), 0.499)])
    ents = context._entity_sources(cfg, index, q, Topic(q), [], {}, _Pages())
    assert len(ents) == 2 and all(cos == 0.501 for _, cos in ents)
    pieces = [_Piece(f"E{n}", s.text, cos, True, pdf=s.source_pdf, pri=s.score, src=s)
              for n, (s, cos) in enumerate(ents)]
    assert len(_pack(pieces, _FakeCorpus({}, {}), 6500, cfg.ask.min_score)) == 2


def _statblock(cr: int, ac: int, hp: int) -> str:
    return (f"Commander Thorne (CR {cr})\nMedium humanoid, lawful evil\nArmor Class {ac} (plate)\n"
            f"Hit Points {hp} (20d8 + 60)\nSpeed 30 ft.\nChallenge {cr}\nCommander Thorne leads "
            "the city watch and secretly serves the Underking. " + "He drills the watch at dawn. " * 12)


def _thorne() -> list[Entity]:
    body = "commander thorne of the city watch serves the underking"
    vers = [Entity(id=f"b-thorne-cr-{cr}", name=f"Commander Thorne (CR {cr})", kind="creature",
                   source_pdf="BBEG.pdf", pages=[pg], cr=cr, cr_text=str(cr), body_text=body,
                   raw_span=_statblock(cr, ac, hp), abilities={"STR": 18, "DEX": 12})
            for cr, pg, ac, hp in ((7, 6, 18, 150), (10, 7, 19, 210), (13, 8, 20, 262))]
    toc = Entity(id="b-toc", name="Table of Contents", kind="unknown", source_pdf="BBEG.pdf",
                 pages=[2], raw_span="Table of Contents\n2-4 Gradford\n5-7 Commander Thorne",
                 body_text="contents commander thorne gradford")
    return [toc, *vers]


def test_cr_versions_grouped_and_contents_entity_dropped(tmp_path, monkeypatch):
    # regression (Thorne): the TOC entity took a slot and only one CR version was used
    page6 = Passage("b-p6-c0", "BBEG.pdf", 6, _statblock(7, 18, 150))
    lore = Passage("b-p10-c0", "BBEG.pdf", 10,
                   "Commander Thorne was born into humble beginnings and rose in the watch.")
    idx = build_index(tmp_path, monkeypatch, _VOCAB, [page6, lore], _thorne())
    srcs = assemble(idx.cfg, idx, "Who is Commander Thorne?")
    ents = [s for s in srcs if s.kind == "entity"]
    assert sorted(s.citation for s in ents) == ["[BBEG.pdf p.6]", "[BBEG.pdf p.7]",
                                                "[BBEG.pdf p.8]"]
    full = [s for s in ents if "drills the watch" in s.text]
    assert len(full) == 1                                   # the best version verbatim
    for s in ents:
        if s not in full:                                   # the others: compact stat lines
            assert len(s.text) <= 420 and "Armor Class" in s.text and "Hit Points" in s.text
    ctx = "\n".join(s.text for s in srcs)
    for stat in ("Armor Class 18", "Armor Class 19", "Armor Class 20", "Hit Points 262"):
        assert stat in ctx
    assert "Table of Contents" not in ctx and all(s.page != 2 for s in srcs)
    assert not any(s.kind == "passage" and s.page == 6 for s in srcs)   # superseded by entity
    assert any(s.citation == "[BBEG.pdf p.10]" for s in srcs)           # the lore page


def test_budget_counts_source_headers_and_text_stays_verbatim(tmp_path, monkeypatch):
    book = [Passage(f"r-p{pg}-c0", f"Book{pg % 3}.pdf", pg,
                    "\n".join(f"Grapple rule {pg}.{i}: grappling uses Athletics." for i in range(12)))
            for pg in range(1, 9)]
    idx = build_index(tmp_path, monkeypatch, _VOCAB, book, max_context_chars=1500)
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    assert sum(len(s.text) + _header(s.citation, k) for k, s in enumerate(srcs, 1)) <= 1500
    stored = {p.id: p.text for p in book}
    for s in srcs:
        assert all(ln in stored[s.ids[0]] for ln in s.text.split("\n"))     # verbatim lines


def test_header_cost_matches_the_llm_prompt(tmp_path, monkeypatch):
    idx = build_index(tmp_path, monkeypatch, _VOCAB, _grapple_book())
    srcs = assemble(idx.cfg, idx, "How does grappling work?")
    seen = {}
    monkeypatch.setattr(llm, "is_available", lambda cfg: True)
    monkeypatch.setattr(llm, "_call_ollama", lambda cfg, prompt, system=None: seen.update(p=prompt))
    llm.answer_from_passages(idx.cfg, "q", [(s.citation, s.text) for s in srcs])
    blocks = seen["p"].split("Sources:\n", 1)[1].split("\n\nQuestion:", 1)[0]
    assert len(blocks) == sum(len(s.text) + _header(s.citation, k)
                              for k, s in enumerate(srcs, 1)) - 2


# --- packing rules on hand-made pieces ----------------------------------------------------
class _FakeCorpus:
    """What the packer reads: texts, vectors, neighbours (none: every piece its own chunk)."""
    overlap = 200

    def __init__(self, texts: dict[str, str], vecs: dict[str, np.ndarray], cos=None, pages=None):
        self._t, self._v, self._cos = texts, vecs, cos or {}
        self.p = {i: Passage(i, "A.pdf", (pages or {}).get(i, 1), t) for i, t in texts.items()}

    def text(self, pid):
        return self._t[pid]

    def vec(self, pid):
        return self._v.get(pid)

    def cos(self, pid):
        return self._cos.get(pid, 0.6)

    def prev(self, pid):
        return None

    def next(self, pid):
        return None

    def order(self, pid):
        return 0

    def overlap_len(self, a, b):
        return 0


def _entity_piece(n: int, chars: int, pri: float) -> _Piece:
    src = context.Source(f"[E.pdf p.{n}]", "x" * chars, "E.pdf", n, pri, "entity", [f"e{n}"])
    return _Piece(f"E{n}", src.text, 0.9, True, pdf="E.pdf", page=n, pri=pri, src=src)


def test_a_source_that_does_not_fit_is_skipped_not_the_end():
    # regression: packing stopped at the first source that did not fit
    pieces = [_entity_piece(1, 700, 0.9), _entity_piece(2, 600, 0.8), _entity_piece(3, 100, 0.7)]
    chosen = _pack(pieces, _FakeCorpus({}, {}), budget=1000, floor=0.5)
    assert [p.unit for p in chosen] == ["E1", "E3"]


def _passage_piece(pid: str, pdf: str, pri: float, text: str = "y" * 100) -> _Piece:
    return _Piece(f"S-{pid}", text, 0.7, True, pid=pid, pdf=pdf, page=1, pri=pri)


def test_other_books_win_close_calls_and_reprints_are_penalised():
    e = np.eye(4, dtype=np.float32)
    pieces = [_passage_piece("a1", "A.pdf", 0.80), _passage_piece("a2", "A.pdf", 0.79),
              _passage_piece("b1", "B.pdf", 0.775)]
    texts = {p.pid: p.text for p in pieces}
    distinct = _FakeCorpus(texts, {"a1": e[0], "a2": e[1], "b1": e[2]})
    assert [p.pid for p in _pack(pieces, distinct, 10_000, 0.5)] == ["a1", "b1", "a2"]
    reprint = _FakeCorpus(texts, {"a1": e[0], "a2": e[1], "b1": e[0]})     # b1 == a1's text
    for p in pieces:
        p.near = 0.0
    assert [p.pid for p in _pack(pieces, reprint, 10_000, 0.5)] == ["a1", "a2", "b1"]


def test_last_piece_is_cut_at_a_line_end_then_packing_stops():
    long = "\n".join(f"line {i:03d} " + "z" * 90 for i in range(20))       # ~100-char lines
    pieces = [_passage_piece("p0", "A.pdf", 0.9, "w" * 600), _passage_piece("p1", "B.pdf", 0.8, long),
              _passage_piece("p2", "C.pdf", 0.7, "v" * 50)]
    c = _FakeCorpus({p.pid: p.text for p in pieces}, {})
    chosen = _pack(pieces, c, budget=1500, floor=0.5)
    assert [p.pid for p in chosen] == ["p0", "p1"]                        # stops after the cut
    cut = chosen[1].text
    assert long.startswith(cut) and long[len(cut)] == "\n" and 400 <= len(cut) < 1500 - 600


def test_continuations_ride_on_their_seed_and_lead_in_ranks_with_it():
    ids = ["l", "s", "n1", "n2"]
    c = _FakeCorpus({i: f"plain text {i}." for i in ids}, {})
    sec = _Section("S0", "A.pdf", ids, {"s"}, {"s": "l"})
    ps = _pieces([sec], c, Topic("grappling"), {"s": 0.8})
    pri = {p.pid: round(p.pri, 4) for p in ps}
    assert pri == {"l": 0.8, "s": 0.8, "n1": 0.77, "n2": 0.74}
    seed = next(p for p in ps if p.pid == "s")
    assert seed.lead is ps[0] and ps[0].lead_for == "s"
    # a continuation is only eligible after its predecessor: here everything fits, in order
    assert [p.pid for p in _pack(ps, c, 10_000, 0.5)] == ["l", "s", "n1", "n2"]


def test_base_name_and_compact_statblock():
    assert context.base_name("Commander Thorne (CR 7)") == "commander thorne"
    assert context.base_name("Lich [Level 15 Version]") == "lich"
    assert context.base_name("Goblin Boss CR 1/2") == "goblin boss"
    e = Entity(id="x", name="Commander Thorne (CR 10)", kind="creature", source_pdf="B.pdf",
               pages=[7], cr_text="10", abilities={"STR": 18}, raw_span=_statblock(10, 19, 210))
    lines = context.compact_statblock(e).split("\n")
    assert lines == ["Commander Thorne (CR 10)", "Armor Class 19 (plate)",
                     "Hit Points 210 (20d8 + 60)", "Speed 30 ft.", "Challenge 10", "STR 18"]


def test_compact_statblock_rejoins_wrapped_stat_lines():
    # regression: only a stat line's first physical line was kept, so a qualifier was lost
    # ('Damage Immunities Bludgeoning, Piercing, and' — immune to ALL physical damage)
    raw = ("Commander Thorne (CR 7)\nArmor Class 18 (plate)\nHit Points 150 (20d8 + 60)\n"
           "Saving Throws Con +7, Wis +9, +1 to other saves due \nto ring of protection\n"
           "Skills Insight +8, Intimidation +9\n"
           "Damage Immunities Bludgeoning, Piercing, and \n"
           "Slashing from nonmagical attacks not made with \nsilvered weapons\n"
           "Damage Resistance Necrotic, Poison\n"
           "Legendary Resistance (2/Day) If Thorne fails a saving \n"
           "throw, he can choose to succeed instead.\n"
           "Relentless. If damage reduces Thorne to 0\n"
           "hit points but not killed outright, he drops to 1 hit point instead.\n")
    e = Entity(id="x", name="Commander Thorne (CR 7)", kind="creature", source_pdf="B.pdf",
               pages=[6], cr_text="7", raw_span=raw)
    assert context.compact_statblock(e).split("\n")[1:] == [
        "Armor Class 18 (plate)", "Hit Points 150 (20d8 + 60)",
        "Saving Throws Con +7, Wis +9, +1 to other saves due to ring of protection",
        "Damage Immunities Bludgeoning, Piercing, and Slashing from nonmagical attacks not "
        "made with silvered weapons",
        "Damage Resistance Necrotic, Poison",
        "Legendary Resistance (2/Day) If Thorne fails a saving throw, he can choose to "
        "succeed instead.",
        "Challenge 7"]                    # the trait's wrapped 'hit points but ...' is no stat


def test_compact_statblock_keeps_whole_lines_within_the_cap():
    lines = [f"Damage Resistances {kind} from {'very ' * 12}magical attacks"
             for kind in ("cold", "fire", "acid", "thunder", "radiant")]
    e = Entity(id="x", name="Wyrm (CR 9)", kind="creature", source_pdf="B.pdf", pages=[1],
               cr_text="9", raw_span="Armor Class 19\n" + "\n".join(lines))
    out = context.compact_statblock(e)
    assert len(out) <= 420
    kept = out.split("\n")[1:]
    assert kept[0] == "Armor Class 19" and kept[-1] == "Challenge 9"
    assert 1 <= len(kept) - 2 < len(lines) and all(ln in lines for ln in kept[1:-1])
