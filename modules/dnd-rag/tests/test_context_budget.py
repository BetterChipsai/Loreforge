"""The LLM-window guard of context assembly (src/answer/context.py): the context is packed
against a token budget as well as the char budget, so a number-dense table cannot push the
prompt past num_ctx - num_predict. Tokens are estimated without the tokenizer; the exact
Qwen2.5 counts pinned below were measured once with the tokenizer rebuilt from the model's GGUF
(reports/verify/r2_context/tokfix.py). Offline — no model, no LLM."""
from __future__ import annotations

import re

from src.answer import context, llm
from src.answer.context import CUT, _header, _header_tokens, _pack, _Piece, _sources, _tokens
from src.config import Config
from src.ingest.chunk import Passage
from tests._library import build_index

PROSE = (
    "A traveller who rests through a whole night beside a fire wakes with the strength the\n"
    "road took from them. When the camp is disturbed before dawn, the rest is broken and has\n"
    "to begin again, though a short watch or a quiet meal does not count as a disturbance.\n"
    "Characters who march on without sleep grow weary: each further day on the road makes\n"
    "their steps slower and their aim less certain, until they finally stop to recover.\n") * 4
PRICES = "\n".join(f"Item {i:02d} {3 * i + 1} gp {i % 7 + 1} lb. 1d{4 + 2 * (i % 4)} {k}"
                   for i, k in zip(range(40), ["slashing", "piercing", "bludgeoning", "fire"] * 10,
                                   strict=True))
NAMES = "\n".join(f"{a}{b} {c}" for a, b, c in zip(
    ["Bramble", "Quill", "Mire", "Thorn", "Vulk", "Gloam", "Skarn", "Wyth"] * 5,
    ["back Hulk", "fang Stalker", "wight Drudge", "veil Matron", "nar Raider", "spore Myconid",
     "hide Wyrmling", "ren Quaggoth"] * 5,
    ["1/2", "3", "1/8", "11", "2", "1/4", "5", "7"] * 5, strict=True))
HEADINGS = "\n".join(f"CHAPTER {i}: {w}\nMAGIC ITEM TABLE {chr(65 + i)}\nTreasure Hoard: "
                     f"Challenge {i}-{i + 4}" for i, w in enumerate(
                         ["TREASURE", "SPELLCASTING", "THE PLANES", "ADVENTURES", "DUNGEONS"]))
# exact Qwen2.5 tokens of each text (tokenizer from the GGUF; reports/verify/r2_context/tokfix.py)
EXACT = {"PROSE": 356, "PRICES": 753, "NAMES": 394, "HEADINGS": 124}
TEXTS = {"PROSE": PROSE, "PRICES": PRICES, "NAMES": NAMES, "HEADINGS": HEADINGS}


def test_chars_alone_cannot_bound_tokens():
    # a price table costs ~2.7x the tokens of prose per char: every digit is a token
    cpt = {k: len(t) / EXACT[k] for k, t in TEXTS.items()}
    assert cpt["PROSE"] > 4.5 and cpt["PRICES"] < 1.8


def test_the_token_estimate_follows_exact_counts():
    for k, t in TEXTS.items():
        assert 0.85 <= EXACT[k] / _tokens(t) <= context._TOKEN_SAFETY, k
    # whole contexts mix such texts; the guard (estimate x TOKEN_SAFETY) covers the mix
    mix = PROSE + "\n" + PRICES + "\n" + NAMES + "\n" + HEADINGS
    assert sum(EXACT.values()) <= context._TOKEN_SAFETY * _tokens(mix)


def test_budget_leaves_the_answer_room_in_the_llm_window():
    cfg = Config()
    q = "q" * 200                                      # a long (condensed) question
    chars, tokens = context._budget(cfg, q)
    assert chars == cfg.ask.max_context_chars
    m = cfg.models.llm
    prompt = context._TOKEN_SAFETY * (tokens + _tokens(llm._QA_SYSTEM) + _tokens(q)) \
        + context._FRAME_TOKENS
    assert prompt <= m.num_ctx - m.num_predict + 1e-6
    prose = (PROSE * 10)[:chars]                       # the default char budget of prose fits
    assert _tokens(prose) + 12 * _header_tokens("[A Long Book Title.pdf p.123]", 12) < tokens
    # a price table that long is cut by the token budget, which leaves the thinking and the
    # answer their num_predict ...
    assert _tokens((PRICES * 14)[:chars]) > tokens
    cfg.models.llm.num_ctx = 32768                     # ... and fits a larger window whole
    assert _tokens((PRICES * 14)[:chars]) < context._budget(cfg, q)[1]
    cfg.models.llm.num_ctx = 16384
    base = context._budget(cfg, "q")[1]
    cfg.models.llm.num_predict = 6144                  # a longer answer cap: fewer tokens
    longer = context._budget(cfg, "q")[1]
    assert longer < base
    cfg.models.llm.num_ctx = 2048
    assert context._budget(cfg, "q")[1] == context._MIN_TOKENS
    cfg.ask.max_context_chars = 800
    assert context._budget(cfg, "q")[0] == 800


def _ctx_tokens(srcs) -> float:
    return sum(_tokens(s.text) + _header_tokens(s.citation, k) for k, s in enumerate(srcs, 1))


def _ctx_chars(srcs) -> int:
    return sum(len(s.text) + _header(s.citation, k) for k, s in enumerate(srcs, 1))


def test_a_price_table_context_stays_within_the_llm_window(tmp_path, monkeypatch):
    # regression (review r3): at 8000 chars a weapon/price-table context reached 3753 prompt
    # tokens, past num_ctx 4096 - num_predict 800; the char budget never noticed
    rows = PRICES.split("\n")
    book = [Passage(f"t-p{pg}-c0", f"Arms{pg % 3}.pdf", pg, f"Weapon table {pg}\n"
                    + "\n".join(f"Weapon {r}" for r in rows[:30])) for pg in range(1, 13)]
    idx = build_index(tmp_path, monkeypatch, ["weapon", "table"], book, max_context_chars=8000)
    idx.cfg.models.llm.num_ctx = 4096                      # the window of the original regression
    idx.cfg.models.llm.num_predict = 800
    q = "What does each weapon cost?"
    chars, tokens = context._budget(idx.cfg, q)
    srcs = context.assemble(idx.cfg, idx, q)
    assert srcs and _ctx_tokens(srcs) <= tokens
    assert _ctx_chars(srcs) < chars - 1500                 # the token budget bound, not chars
    stored = {p.id: p.text for p in book}
    for s in srcs:                                         # still verbatim, cut at a line end
        body = s.text.removesuffix(CUT)
        assert body in stored[s.ids[0]] and stored[s.ids[0]].startswith(body)
    idx.cfg.models.llm.num_ctx = 16384                     # a big window: chars bind again
    assert _ctx_chars(context.assemble(idx.cfg, idx, q)) > chars - 1000


def _piece(pid: str, text: str, pri: float) -> _Piece:
    return _Piece(f"S{pid}", text, 0.8, True, pid=pid, pdf="A.pdf", page=int(pid[1:]), pri=pri)


class _Pages:
    """Each piece a whole one-chunk page (what _pack and _sources read)."""
    overlap = 200

    def __init__(self, texts: dict[str, str]):
        self.p = {i: Passage(i, "A.pdf", int(i[1:]), t) for i, t in texts.items()}

    def text(self, pid):
        return self.p[pid].text

    def prev(self, pid):
        return None

    def next(self, pid):
        return None

    def order(self, pid):
        return int(pid[1:])

    def vec(self, pid):
        return None

    def overlap_len(self, a, b):
        return 0


def test_packing_counts_tokens_as_well_as_chars():
    short = PROSE.split("\n")[0]
    texts = {"p1": PROSE, "p2": PRICES, "p3": short}
    c = _Pages(texts)
    pieces = [_piece("p1", PROSE, 0.9), _piece("p2", PRICES, 0.8), _piece("p3", short, 0.7)]
    big = 10 * len(PROSE)                                  # chars never bind here
    assert [p.text for p in _pack(pieces, c, big, 0.5)] == [PROSE, PRICES, short]
    frame = _header_tokens("[A.pdf p.1]", 1) + _tokens(CUT)
    # tokens for the prose page and half the table: the table is cut to fit, at a row end
    room = _tokens(PROSE) + 2 * frame + 0.5 * _tokens(PRICES)
    chosen = _pack(pieces, c, big, 0.5, tokens=room)
    assert [p.pid for p in chosen] == ["p1", "p2"] and PRICES.startswith(chosen[1].text)
    assert 400 <= len(chosen[1].text) < 0.6 * len(PRICES)
    assert _ctx_tokens(_sources(chosen, c, big, room)) <= room
    # too few tokens for a 400-char cut of the table: skipped, the short page still fits
    room = _tokens(PROSE) + 2 * frame + _tokens(short) + 10
    chosen = _pack(pieces, c, big, 0.5, tokens=room)
    assert [p.pid for p in chosen] == ["p1", "p3"]
    assert _ctx_tokens(_sources(chosen, c, big, room)) <= room


def test_the_final_cut_keeps_the_token_budget():
    # the exact accounting in _sources cuts the weakest source (at a line end, marked when it
    # stops mid-row) until the estimated tokens fit
    c = _Pages({"p1": PROSE, "p2": PRICES})
    chosen = [_piece("p1", PROSE, 0.9), _piece("p2", PRICES, 0.8)]
    room = _tokens(PROSE) + 0.5 * _tokens(PRICES)
    srcs = _sources(chosen, c, 10**6, room)
    assert _ctx_tokens(srcs) <= room
    assert srcs[0].text == PROSE.rstrip("\n") or srcs[0].text == PROSE
    table = srcs[1].text.removesuffix(CUT)
    assert PRICES.startswith(table) and 300 <= len(table) < len(PRICES)
    assert re.fullmatch(r"(Item .*\n)*Item .*", table)    # whole rows only
