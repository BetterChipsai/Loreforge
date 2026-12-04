"""Statblock-aware segmentation: turn parsed pages into Entity rows.

Boring, inspectable regexes (edit them yourself). Operates on the PyMuPDF reading
order, which preserves label<->value adjacency (see the Phase-1 bake-off). The 5e
anchors and the stylized-name/font handling match the real corpus, e.g. the Aconite
Dragon stat box where the ability grid is 6 labels followed by 6 values, each on its
own line, and minus signs are Unicode U+2212.
"""
from __future__ import annotations

import re
from unicodedata import normalize as _unorm

from slugify import slugify

from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.entities import Entity, NamedText
from src.ingest.ids import file_slug
from src.ingest.textnorm import normalize_name

# ---- normalization of odd glyphs so regexes are simple -------------------
_GLYPHS = {"−": "-", "–": "-", "—": "-", "’": "'", "‘": "'",
           " ": " ", "": "", "ﬁ": "fi", "ﬂ": "fl"}


# C0 control characters some books use as a tab glyph ('Armor Class\x0312')
_CTRL = re.compile(r"[\x00-\x08\x0b-\x1f\x7f]")
# a lone fraction glyph is a value ('Challenge ½ (100 XP)'); after a digit it is a mixed number
_FRACTION = re.compile(r"(?<!\d)([½¼⅛])")
_FRACTIONS = {"½": "1/2", "¼": "1/4", "⅛": "1/8"}


def _clean(s: str) -> str:
    if s.isascii():  # NFC, the glyph table and the fractions only ever change non-ASCII text
        return _CTRL.sub(" ", s)
    s = _unorm("NFC", _CTRL.sub(" ", s))
    for k, v in _GLYPHS.items():
        s = s.replace(k, v)
    if any(f in s for f in _FRACTIONS):  # the lookbehind pattern is slow to scan a long text with
        s = _FRACTION.sub(lambda m: _FRACTIONS[m.group(1)], s)
    return s


SIZES = ("Tiny", "Small", "Medium", "Large", "Huge", "Gargantuan")
# A recovered creature name that is a lone generic type/size word ('Dragon', 'Humanoid')
# is a name-recovery artifact, never a real statblock name — real ones qualify the word
# ('Red Dragon', 'Apple Tree Dragon'). Such bare names pollute fuzzy matching and shrink
# confidence margins, so they are demoted to 'Unnamed statblock' (still body-searchable).
_GENERIC_NAME = {s.lower() for s in SIZES} | {
    "aberration", "beast", "celestial", "construct", "dragon", "drake", "elemental",
    "fey", "fiend", "giant", "humanoid", "monstrosity", "ooze", "plant", "undead",
    "swarm", "npc", "creature", "monster", "statblock", "boss", "minion",
}
_SIZE_ALT = "|".join(SIZES)
# "<Size> <type>, <alignment>"; a two-size line reads "Medium or Small humanoid, any alignment"
_TYPE_LINE = re.compile(
    rf"^\s*({_SIZE_ALT})(?:\s+or\s+(?:{_SIZE_ALT}))?\s+(.+?),\s*(.+?)\s*$", re.IGNORECASE
)
# ...or with no alignment ('Medium Aberration', 'Tiny Beast', 'Traits: Small Plant (Leshy);
# Neutral'). Without the comma the type must be a 5e creature type, so prose never qualifies.
_CREATURE_TYPES = ("aberration|beast|celestial|construct|dragon|elemental|fey|fiend|giant|"
                   "humanoid|monstrosity|ooze|plant|undead")
_TYPE_NOALIGN = re.compile(
    rf"^\s*(?:[A-Z][A-Za-z]{{1,15}}\s*:\s*)?({_SIZE_ALT})(?:\s+or\s+(?:{_SIZE_ALT}))?\s+"
    rf"((?:[A-Za-z'-]+\s+){{0,2}}?(?:{_CREATURE_TYPES})s?(?:\s*\([^)]{{1,40}}\))?"
    rf"(?:\s+swarm)?|swarm\s+of\s+(?:{_SIZE_ALT})\s+[a-z]+)"
    rf"\s*(?:[,;]\s*(.{{1,40}}?))?\s*$", re.IGNORECASE)
# label:?  — some books write "Armor Class: 16", others "Armor Class 16", 2024-style and
# abbreviated blocks "AC 15" / "HP 30". A bare 'AC' counts only at a line start (after at most
# 3 bullet glyphs), never in prose ('has AC 13'); the trailing text stays on the label's line.
_AC = re.compile(r"(?:Armou?r Class|^[^\w\n]{0,3}AC(?![A-Za-z]))\s*:?\s*(\d+)[ \t]*(.*)",
                 re.IGNORECASE | re.MULTILINE)
_HP = re.compile(r"(?:Hit Points?|\bHP(?![A-Za-z]))\s*:?\s*(\d+)[ \t]*(.*)", re.IGNORECASE)
# secondary (type-less) anchor tests: a line OPENING with the AC label, an HP label anywhere
_AC_LINE = re.compile(r"^[^\w\n]{0,3}(?:Armou?r\s+Class|AC(?![A-Za-z]))\s*:?\s*\d", re.IGNORECASE)
_HP_ANY = re.compile(r"(?:Hit\s+Points?|\bHP(?![A-Za-z]))\s*:?\s*\d", re.IGNORECASE)
_SPEED = re.compile(r"Speed:?\s*(.+)", re.IGNORECASE)
_ABILITIES = ("STR", "DEX", "CON", "INT", "WIS", "CHA")
_ABILITY_VAL = re.compile(r"(\d+)\s*\(\s*[+-]?\d+\s*\)")
# a score read from its own label: 'STR 11 (+0)', or 2024 'STR 4 -3 -3' (score, signed mod)
_SCORE = r"[^\S\n]*:?\s*(\d{1,2})(?=\s*\(\s*[+-]\s*\d+\s*\)|\s+[+-]\d+)"
_SCORE_BY_LABEL = {ab: re.compile(rf"\b(?:{ab}|{ab.capitalize()})\b{_SCORE}")
                   for ab in _ABILITIES}
# ...the same with the label glued to its value ('STR1 (-5)')
_SCORE_BY_GLUED_LABEL = {ab: re.compile(rf"(?<![A-Za-z])(?:{ab}|{ab.capitalize()})(?![A-Za-z])"
                                        rf"{_SCORE}") for ab in _ABILITIES}
_GRID_HEAD = re.compile(r"^\s*STR\b", re.IGNORECASE)        # a line that IS the STR label
_GRID_VAL = re.compile(r"(?<![+\-\d])(\d{1,2})\s*\(\s*[+-]?\d+\s*\)")  # 'NN (+N)', unsigned NN
_SAVES = re.compile(r"Saving Throws:?\s*(.+)", re.IGNORECASE)
_SKILLS = re.compile(r"^Skills:?\s*(.+)", re.IGNORECASE)
_SENSES = re.compile(r"Senses:?\s*(.+)", re.IGNORECASE)
_LANGS = re.compile(r"Languages:?\s*(.+)", re.IGNORECASE)
# "Challenge 5 (1,800 XP)", or a stat line abbreviating it: "CR: 5 (1800 XP)"
_CR = re.compile(r"(?:Challenge\b|^\s*CR\b)\s*:?\s*(\d+(?:/\d+)?)\s*(?:\(([^)]*)\))?",
                 re.IGNORECASE | re.MULTILINE)
# ...or only the heading carries it: "Commander Thorne (CR 7)", "Kobold CR 1/8 (25xp)"
_CR_IN_NAME = re.compile(r"\bCR\s*:?\s*(\d+(?:/\d+)?)\b")
# ...or only an 'XP 1,800' stat line: the CR then follows from the standard 5e XP-by-CR table
_XP = re.compile(r"(?:^|\n)[^\n]{0,12}?\bXP\s*:?\s*([\d,]+)", re.IGNORECASE)
_XP_CR = {10: "0", 25: "1/8", 50: "1/4", 100: "1/2", 200: "1", 450: "2", 700: "3", 1100: "4",
          1800: "5", 2300: "6", 2900: "7", 3900: "8", 5000: "9", 5900: "10", 7200: "11",
          8400: "12", 10000: "13", 11500: "14", 13000: "15", 15000: "16", 18000: "17",
          20000: "18", 22000: "19", 25000: "20", 33000: "21", 41000: "22", 50000: "23",
          62000: "24", 75000: "25", 90000: "26", 105000: "27", 120000: "28", 135000: "29",
          155000: "30"}
# the statblock's own CR label, as opposed to a 'CR n' badge printed in a heading
_CHALLENGE_WORD = re.compile(r"\bChallenge\b", re.IGNORECASE)
_SPEED_PART = re.compile(r"(walk|fly|swim|climb|burrow)?\s*(\d+)\s*ft\.?", re.IGNORECASE)

_SECTION_HEADERS = {
    "actions": re.compile(r"^\s*ACTIONS\s*$", re.IGNORECASE),
    "legendary": re.compile(r"^\s*LEGENDARY ACTIONS\s*$", re.IGNORECASE),
    "reactions": re.compile(r"^\s*REACTIONS\s*$", re.IGNORECASE),
    "bonus": re.compile(r"^\s*BONUS ACTIONS\s*$", re.IGNORECASE),
}
# a trait/action entry starts with a short Bolded name ending in a period
_ENTRY = re.compile(r"^([A-Z][A-Za-z0-9 ,'/()+-]{0,48}?)\.(?:\s|$)")
_PAGE_FOOTER = re.compile(r"^\s*\d{1,4}\s*$")

_CR_FRACTIONS = {"0": 0.0, "1/8": 0.125, "1/4": 0.25, "1/2": 0.5}


def _cr_to_float(text: str) -> float | None:
    text = text.strip()
    if text in _CR_FRACTIONS:
        return _CR_FRACTIONS[text]
    try:
        return float(text)
    except ValueError:
        return None


def _cr_fields(m: re.Match) -> tuple[str, float | None]:
    """(cr_text, cr) from a `_CR` match: ('5 (1,800 XP)', 5.0)."""
    xp = f" ({m.group(2)})" if m.group(2) else ""
    return (m.group(1) + xp).strip(), _cr_to_float(m.group(1))


def _cr_text_from_xp(text: str) -> str | None:
    """'XP 1,800' -> '5 (1,800 XP)' through the 5e XP-by-CR table; None if absent/off-table."""
    m = _XP.search(text)
    digits = m.group(1).replace(",", "") if m else ""
    cr = _XP_CR.get(int(digits)) if digits else None
    return f"{cr} ({m.group(1)} XP)" if cr else None


def _match_type_line(line: str, aligned_only: bool = False) -> tuple[str, str, str | None] | None:
    """(size, type, alignment) of a statblock type line, else None. The full '<Size> <type>,
    <alignment>' form wins; unless `aligned_only`, a short alignment-less line naming a 5e
    creature type also counts (alignment None when it is not printed)."""
    ln = _clean(line)
    if m := _TYPE_LINE.match(ln):
        return m.group(1), m.group(2), m.group(3)
    if not aligned_only and len(ln) <= 80 and (m := _TYPE_NOALIGN.match(ln)):
        return m.group(1), m.group(2), m.group(3)
    return None


def _type_line_index(lines: list[str]) -> int | None:
    """Where a block's type line sits among its first 3 lines. A full '<Size> <type>, <align>'
    line wins over an earlier alignment-less match, which may be the creature's own name printed
    above it ('Large Fire Elemental' / 'Large elemental, neutral')."""
    for aligned_only in (True, False):
        k = next((k for k, ln in enumerate(lines[:3]) if _match_type_line(ln, aligned_only)), None)
        if k is not None:
            return k
    return None


def _parse_speeds(text: str) -> dict[str, str]:
    speeds: dict[str, str] = {}
    for m in _SPEED_PART.finditer(text):
        mode = (m.group(1) or "walk").lower()
        speeds[mode] = f"{m.group(2)} ft."
    return speeds


def _parse_ability_grid(lines: list[str]) -> dict[str, int] | None:
    """Ability scores, most specific reading first: each score by its own label, then a label
    run followed by its values, then labels glued to their values, then the lenient reader."""
    lines = [_clean(x) for x in lines]
    text = "\n".join(lines)
    return (_scores_by_label(text, _SCORE_BY_LABEL) or _grid_by_position(lines)
            or _scores_by_label(text, _SCORE_BY_GLUED_LABEL) or _grid_lenient(lines))


def _scores_by_label(text: str, rxs: dict[str, re.Pattern]) -> dict[str, int] | None:
    """Each score read after its own label. The six must come from ONE grid: a stretch between
    them holding more than six 'NN (+N)' values mixes two (a label run's last label read with
    the value under the first, the rest from an embedded familiar's grid), so it is no reading."""
    found = [rx.search(text) for rx in rxs.values()]
    if not all(found):
        return None
    lo, hi = min(m.start() for m in found), max(m.end() for m in found)
    if len(_GRID_VAL.findall(text[lo:hi])) > 6:
        return None
    return {ab: int(m.group(1)) for ab, m in zip(rxs, found, strict=True)}


def _grid_by_position(lines: list[str]) -> dict[str, int] | None:
    """'STR DEX CON INT WIS CHA' labels, then six 'NN (+N)' values in that order."""
    idx = next((i for i, ln in enumerate(lines) if _GRID_HEAD.match(ln)), None)
    if idx is None:
        return None
    # read up to the NEXT grid (another creature's): some layouts print the values far below
    # the labels, but a creature never borrows its neighbour's. A STR label with no value since
    # the previous one is a doubled label run (side-by-side grids), not the next grid.
    end = next((j for j in range(idx + 1, len(lines)) if _GRID_HEAD.match(lines[j])
                and _GRID_VAL.search("\n".join(lines[idx:j]))), len(lines))
    vals = _GRID_VAL.findall("\n".join(lines[idx:end]))
    if len(vals) >= 6:
        return {ab: int(v) for ab, v in zip(_ABILITIES, vals, strict=False)}
    # values printed ABOVE the labels (a reading-order quirk): the last six before them
    before = _GRID_VAL.findall("\n".join(lines[max(0, idx - 8):idx]))
    if not vals and len(before) >= 6:
        return {ab: int(v) for ab, v in zip(_ABILITIES, before[-6:], strict=True)}
    return None


def _grid_lenient(lines: list[str]) -> dict[str, int] | None:
    """The first six 'NN (±N)' values after the first line starting with 'STR'. The last-resort
    reading, and on its own the test for a region cut short by a page break (see `_cut`)."""
    idx = next((i for i, ln in enumerate(lines) if ln.strip().upper().startswith("STR")), None)
    if idx is None:
        return None
    vals = _ABILITY_VAL.findall("\n".join(lines[idx:]))
    if len(vals) >= 6:
        return {ab: int(vals[k]) for k, ab in enumerate(_ABILITIES)}
    return None


def _split_entries(lines: list[str]) -> list[NamedText]:
    """Group lines into (name, text) entries by the bold-name-then-period pattern."""
    entries: list[NamedText] = []
    cur_name: str | None = None
    cur_text: list[str] = []
    for ln in lines:
        s = ln.strip()
        if not s or _PAGE_FOOTER.match(s):
            continue
        m = _ENTRY.match(s)
        if m and len(m.group(1).split()) <= 7:
            if cur_name is not None:
                entries.append(NamedText(name=cur_name, text=" ".join(cur_text).strip()))
            cur_name = m.group(1).strip()
            cur_text = [s[m.end():].strip()]
        elif cur_name is not None:
            cur_text.append(s)
    if cur_name is not None:
        entries.append(NamedText(name=cur_name, text=" ".join(cur_text).strip()))
    return entries


def _entity_id(source_pdf: str, kind: str, name: str, page: int) -> str:
    return f"{file_slug(source_pdf)}-{kind}-{slugify(name)[:40]}-p{page}"


def _unique_ids(ents: list[Entity]) -> list[Entity]:
    """One file can yield the same kind+name+page twice. Drop exact repeats (a print-and-play
    sheet showing a card twice) and suffix genuinely different entries — with a shared id the
    later one silently replaced the earlier one in the index."""
    out: list[Entity] = []
    seen: dict[str, list[Entity]] = {}
    for e in ents:
        same = seen.setdefault(e.id, [])
        if any(p.raw_span == e.raw_span for p in same):
            continue
        same.append(e)
        if len(same) > 1:
            e.id = f"{e.id}-{len(same)}"
        out.append(e)
    return out


def parse_creature(
    name: str, lines: list[str], source_pdf: str, pages: list[int], provenance: str,
    bbox, raw_span: str, heading: str = "",
) -> Entity:
    """`heading` is the text printed just above the statblock region (a CR source of last
    resort, see below); it is never part of the entity's own text."""
    lines = [_clean(x) for x in lines]
    text = "\n".join(lines)
    ent = Entity(
        id=_entity_id(source_pdf, "creature", name, pages[0] if pages else 0),
        name=name, kind="creature", source_pdf=source_pdf, pages=pages,
        bbox=bbox, provenance=provenance, raw_span=raw_span,
    )

    # type line: first line after the name that matches "<Size> <type>, <alignment>"; failing
    # that, the first one without the alignment ('Medium Aberration')
    head = lines[:6]
    typed = (next((t for ln in head if (t := _match_type_line(ln, aligned_only=True))), None)
             or next((t for ln in head if (t := _match_type_line(ln))), None))
    if typed:
        ent.size = typed[0].capitalize()
        ent.type = typed[1].strip().lower()
        ent.alignment = (typed[2] or "").strip() or None

    if m := _AC.search(text):
        ent.ac = int(m.group(1))
        ent.ac_text = f"{m.group(1)} {m.group(2)}".strip()
    if m := _HP.search(text):
        ent.hp = int(m.group(1))
        ent.hp_text = f"{m.group(1)} {m.group(2)}".strip()
    if m := _SPEED.search(text):
        sp = _parse_speeds(m.group(1))
        ent.speeds = sp or None
    ent.abilities = _parse_ability_grid(lines)
    if m := _SAVES.search(text):
        ent.saves = m.group(1).strip()
    if m := _SKILLS.search(text):
        ent.skills = m.group(1).strip()
    if m := _SENSES.search(text):
        ent.senses = m.group(1).strip()
    if m := _LANGS.search(text):
        lang = m.group(1).strip()
        ent.languages = None if lang in {"-", "--", "—", "None"} else lang
    # CR, most explicit source first: the block's Challenge/CR line, a badge in the name, a CR
    # line in the heading above the block ('Baneberry Leshy' / 'CR 1 (200 XP)'), and only then
    # an 'XP N' line read through the 5e table — a printed CR always beats a derived one
    if m := _CR.search(text):
        ent.cr_text, ent.cr = _cr_fields(m)
    elif m := _CR_IN_NAME.search(_clean(name)):
        ent.cr_text = m.group(1)
        ent.cr = _cr_to_float(m.group(1))
    elif m := _CR.search(_clean(heading)):
        ent.cr_text, ent.cr = _cr_fields(m)
    elif cr_text := _cr_text_from_xp(text):
        ent.cr_text = cr_text
        ent.cr = _cr_to_float(cr_text.split()[0])

    # sections: split traits / actions / legendary / reactions
    _assign_sections(ent, lines)

    # anything the parser could not fill stays None; flag if core fields missing
    if ent.ac is None or ent.hp is None or ent.abilities is None:
        ent.needs_review = True
    ent.body_text = _creature_body_text(ent)
    return ent


def _section_header(line: str) -> str | None:
    return next((name for name, rx in _SECTION_HEADERS.items() if rx.match(line)), None)


def _assign_sections(ent: Entity, lines: list[str]) -> None:
    # the stat header block ends at the first Challenge/CR line. A CR line AFTER a section
    # header does not end it: the CR is printed at the foot of the block, or it is the NEXT
    # creature's 'CR n' heading. Then bucket from the top so the actions above it are kept,
    # dropping only that line and restarting at 'traits' there (as if the block began after it).
    cr = next((i for i, ln in enumerate(lines) if _CR.search(ln)), None)
    hdr = next((i for i, ln in enumerate(lines) if _section_header(ln)), None)
    late_cr = cr is not None and hdr is not None and cr > hdr
    start = 0 if cr is None or late_cr else cr + 1
    section = "traits"
    buckets: dict[str, list[str]] = {"traits": [], "actions": [], "legendary": [],
                                     "reactions": [], "bonus": []}
    for i in range(start, len(lines)):
        if late_cr and i == cr:
            section = "traits"
            continue
        if name := _section_header(lines[i]):
            section = name
            continue
        buckets[section].append(lines[i])
    ent.traits = _split_entries(buckets["traits"])
    ent.actions = _split_entries(buckets["actions"])
    ent.legendary = _split_entries(buckets["legendary"])
    ent.reactions = _split_entries(buckets["reactions"])


def _creature_body_text(ent: Entity) -> str:
    parts = [ent.name]
    if ent.type:
        parts.append(f"{ent.size or ''} {ent.type} {ent.alignment or ''}".strip())
    for grp in (ent.traits, ent.actions, ent.legendary, ent.reactions):
        for e in grp:
            parts.append(f"{e.name}. {e.text}")
    # no entry parsed (colon-style 'Bite: Melee Weapon Attack', an unusual layout): index the
    # statblock's own text instead, so the creature stays searchable by what it does
    if not (ent.traits or ent.actions or ent.legendary or ent.reactions):
        parts.append(_clean(ent.raw_span)[:1500])
    return "\n".join(p for p in parts if p)


# --------------------------------------------------------------------------
# Document-level segmentation
# --------------------------------------------------------------------------
def _flatten(result: ParseResult) -> list[tuple[Block, PageBlocks]]:
    out = []
    for pg in result.pages:
        for b in pg.blocks:
            out.append((b, pg))
    return out


def _body_size(flat: list[tuple[Block, PageBlocks]]) -> float:
    sizes = sorted(b.max_size for b, _ in flat if b.max_size > 0)
    return sizes[len(sizes) // 2] if sizes else 0.0


def _looks_like_name(block: Block, body: float) -> bool:
    t = block.text.strip()
    if not t:
        return False
    # reject page-number / footer bands even when they carry a large font — some books
    # render the folio big and column-doubled ('16', '1616', '64 64'), which otherwise
    # gets glued onto the recovered name.
    if re.fullmatch(r"[\d\s]+", t):
        return False
    if body <= 0:  # no font info (ocr/vlm) -> can't use size
        return len(t.split()) <= 6 and t[:1].isupper()
    return block.max_size >= body * 1.35 and 1 <= len(block.text.split()) <= 6


# --- name recovery --------------------------------------------------------
# lines that are statblock section labels, not a creature name
_SECTION_WORDS = re.compile(
    r"^\s*(actions?|reactions?|bonus\s+actions?|legendary\s+actions?|lair\s+actions?|"
    r"regional\s+effects?|special\s+traits?|traits?|skills?|senses?|languages?|challenge|"
    r"damage|condition|saving\s+throws?|spellcasting|innate\s+spellcasting|"
    r"armou?r\s+class|hit\s+points?|speed|proficiency\s+bonus)\b", re.IGNORECASE)
# bookmark titles that are sections/front-matter, never a creature name
_TOC_STOP = {
    "table of contents", "contents", "introduction", "index", "cover", "credits",
    "appendix", "foreword", "preface", "glossary", "legal", "license", "kickstarter",
    "backers", "changelog", "acknowledgements", "about the author", "monsters",
    "creatures", "bestiary", "appendices",
}


_REPEATED_TAIL = re.compile(r"^(.*?)\b((?:\S+\s+){0,4}\S+)\s+\2$", re.IGNORECASE)
# a run of 3 letters: a name holds a word, unlike a row number ('85'), a year ('2024'), or a
# stray capital ('H') read from the line above an entry. One kana, CJK or Hangul character is a
# word of its own ('부채', '狐').
_WORD = re.compile(r"[^\W\d_]{3,}|[぀-ヿ㐀-䶿一-鿿가-힯]")
# a heading candidate ending a sentence, or running on past one into lowercase text, is prose
# (a wrapped paragraph's tail 'cataclysm of bones.'), never a name; 'St. Cuthbert' is fine
_PROSE = re.compile(r"[.!?][\"'”’)]?(?:$|\s+[a-z])")


def _clean_name(name: str) -> str:
    """Collapse immediately-repeated tokens from doubled text ('Dragon Dragon' -> 'Dragon'),
    and a doubled trailing phrase of up to 5 words ('Flesh Fairy Flesh Fairy' -> 'Flesh Fairy')."""
    out: list[str] = []
    for tok in name.split():
        if out and out[-1].lower() == tok.lower():
            continue
        out.append(tok)
    name = " ".join(out)
    if m := _REPEATED_TAIL.match(name):
        name = m.group(1) + m.group(2)
    return name


def _bad_name(s: str) -> bool:
    """A candidate name is unusable if it is empty/too long, a bare generic type word,
    letter-less, a type line, or a statblock section label."""
    t = " ".join(s.split())
    if not t or len(t) > 60:
        return True
    if t.lower().strip(" .,:-–") in _GENERIC_NAME:
        return True
    if not any(c.isalpha() for c in t):
        return True
    if _match_type_line(t):
        return True
    return bool(_SECTION_WORDS.match(t))


def _toc_title(toc: list, page: int, used: set[str]) -> str:
    """Recover the name from the PDF outline: the bookmark landing on this page — but only
    when exactly one usable (non-section) title lands there, so ambiguity is never guessed."""
    cand = []
    for entry in toc or []:
        # entries are [level, title, page]; be defensive about shape
        if not isinstance(entry, (list, tuple)) or len(entry) < 3 or entry[2] != page:
            continue
        title = " ".join(str(entry[1]).split())
        low = title.lower()
        if low in _TOC_STOP or low in used or _bad_name(title):
            continue
        cand.append(title)
    if len(cand) == 1:
        used.add(cand[0].lower())
        return cand[0]
    return ""


def _x_overlap(a: tuple, b: tuple) -> bool:
    """Two bboxes share some horizontal extent."""
    return a[0] < b[2] and b[0] < a[2]


def _page_heading_above(page: PageBlocks, anchor: Block, body: float, used: set[str]) -> str:
    """Nearest genuine heading (font clearly above body) placed above the anchor in the same
    column — recovers names a book positions away from the type line. Conservative on font so
    body-size loot lines ('+1 Longsword') are not mistaken for the name. A line ending a
    sentence or running on past one ('cataclysm of bones.', a subtitle's wrapped tail) is prose,
    never a name. Of headings level with the nearest one (the two halves of a spread), the one
    over the anchor."""
    ay = anchor.bbox[1]
    col = anchor.column
    cands: list[tuple[float, float, str, tuple]] = []
    for b in page.blocks:
        if b is anchor or b.bbox[1] >= ay:
            continue
        if col and b.column and b.column != col:
            continue
        if body > 0 and b.max_size < body * 1.15:  # require a real heading font
            continue
        t = " ".join(b.text.split())
        if len(t.split()) > 6 or _bad_name(t) or re.fullmatch(r"[\d\s]+", t) or t.lower() in used:
            continue
        if _PROSE.search(t):
            continue
        cands.append((b.bbox[1], b.max_size, t, b.bbox))
    if not cands:
        return ""
    near = max(cands, key=lambda c: c[:2])  # nearest above (max y0), tiebreak larger font
    level = [c for c in cands if _level(c[3], near[3])]
    best = max([c for c in level if _x_overlap(c[3], anchor.bbox)] or level, key=lambda c: c[:2])
    used.add(best[2].lower())
    return best[2]


def _level(a: tuple, b: tuple) -> bool:
    """Two boxes sit on one visual line: centres within half the smaller height, at most 4pt."""
    h = min(max(a[3] - a[1], 1.0), max(b[3] - b[1], 1.0))
    return abs((a[1] + a[3]) / 2 - (b[1] + b[3]) / 2) <= min(0.5 * h, 4.0)


def _recover_name(flat, start: int, tl_line: int, body: float,
                  page: PageBlocks, toc: list, used: set[str]) -> tuple[str, tuple]:
    """Layered, additive name recovery -> (name, bbox). Falls back to the PDF outline and
    then an on-page heading only when the strict adjacent-heading step yields nothing usable,
    so it never overrides a good adjacent name (bounds regression to the Unnamed tail)."""
    anchor = flat[start][0]
    anchor_lines = anchor.text.splitlines()
    if tl_line > 0:  # name is the block's own line(s) above the type line
        name = " ".join(" ".join(anchor_lines[x].split()) for x in range(tl_line)).strip()
        bbox = anchor.bbox
    else:  # preceding big-font/short blocks (e.g. 'Aconite' + 'Dragon')
        blocks: list[Block] = []
        j = start - 1
        while j >= 0 and _looks_like_name(flat[j][0], body) and (start - j) <= 3:
            blocks.insert(0, flat[j][0])
            j -= 1
        name = " ".join(" ".join(b.text.split()) for b in blocks).strip()
        bbox = blocks[0].bbox if blocks else anchor.bbox
    name = _clean_name(name)
    if name.lower().strip(" .,:-–") in _GENERIC_NAME:
        name = ""  # bare type/size word -> not a usable name
    if name:
        used.add(name.lower())
        return name, bbox
    if t := _toc_title(toc, page.page, used):      # (2) PDF outline
        return t, anchor.bbox
    if h := _page_heading_above(page, anchor, body, used):  # (3) on-page heading
        return h, anchor.bbox
    return f"Unnamed statblock p{page.page}", anchor.bbox


def _dedupe_creatures(ents: list[Entity]) -> list[Entity]:
    """Collapse twin statblocks from doubled/shadow text: same page + AC + HP AND compatible
    names (one Unnamed, equal, or one contained in the other). Distinct same-page minions with
    different real names are left alone. Keeps the better-named / more-complete copy."""
    def named_str(n: str) -> bool:
        return not n.startswith("Unnamed statblock")

    def named(e: Entity) -> bool:
        return named_str(e.name)

    def compatible(a: str, b: str) -> bool:
        na, nb = normalize_name(a), normalize_name(b)
        return (not named_str(a)) or (not named_str(b)) or na == nb or na in nb or nb in na

    def _rank(e: Entity) -> tuple:
        # named beats Unnamed; then the more specific (longer superset) name; then the
        # more complete statblock text.
        return (named(e), len(e.name), len(e.raw_span or ""))

    kept: list[Entity] = []
    for e in ents:
        e.name = _clean_name(e.name)
        match = None
        for k in kept:
            same = (k.ac is not None and k.ac == e.ac and k.hp == e.hp
                    and (k.pages[:1] == e.pages[:1]))
            if same and compatible(k.name, e.name):
                match = k
                break
        if match is None:
            kept.append(e)
        elif _rank(e) > _rank(match):  # keep better-named (then more specific, then complete)
            kept[kept.index(match)] = e
    return kept


def segment_creatures(result: ParseResult, source_pdf: str) -> list[Entity]:
    """Find statblock regions (anchored on the type line + Armor Class; a block without a
    type line on AC + HP + an ability grid) and parse them."""
    flat = _flatten(result)
    body = _body_size(flat)

    # anchor: a block whose first lines contain a 5e type line ("<Size> <type>[, <align>]")
    # with an 'Armor Class' / 'AC' block close after. Some layouts merge the creature name and
    # the type line into ONE block (name on line 0, type line on line 1), so scan the
    # first few lines rather than only line 0, and remember where the type line sat so
    # the name can be recovered from the same block.
    anchors: list[tuple[int, int]] = []  # (block index, type-line index within that block)
    for i, (b, _pg) in enumerate(flat):
        tl = _type_line_index(b.text.splitlines() if b.text else [])
        if tl is None:
            continue
        # newline-joined, so a block opening with the abbreviated 'AC 15' sits at a line start
        window = "\n".join(x.text for x, _ in flat[i:i + 6])
        if _AC.search(_clean(window)):
            anchors.append((i, tl))
    anchors = sorted(anchors + _typeless_anchors(flat, anchors))

    toc = result.meta.get("toc") or []
    used: set[str] = set()
    entities: list[Entity] = []
    taken_cr: Block | None = None  # the block whose CR line the last statblock took as its own
    for a_idx, (start, tl_line) in enumerate(anchors):
        # only an anchor that yields a statblock claims its name: a doubled type line opens an
        # empty region, and the name above it belongs to the real block at the next anchor
        claimed = set(used)
        name, name_bbox = _recover_name(flat, start, tl_line, body, flat[start][1], toc, claimed)

        # region: the statblock's start page, name -> page end, dropping the bottom
        # footer band (page number + running title). Single-page covers the vast
        # majority. If the start page is clearly CUT (no ability grid and no ACTIONS
        # header), stitch in exactly one continuation page — bounded by the next anchor
        # and that page's footer — so two-page statblocks are captured without letting
        # a complete single-page block bleed into the following page's lore.
        start_page = flat[start][1].page
        next_start = anchors[a_idx + 1][0] if a_idx + 1 < len(anchors) else len(flat)
        end_limit = min(next_start, len(flat))

        def _footer(b, pg) -> bool:
            return bool(pg.height) and b.bbox[1] > pg.height * 0.92

        region: list[tuple[Block, PageBlocks]] = []
        k = start
        while k < end_limit and flat[k][1].page == start_page:
            b, pg = flat[k]
            if not _footer(b, pg):
                region.append((b, pg))
            k += 1

        def _cut(reg) -> bool:
            # the lenient grid reader on purpose: a grid that only the label-aware readers
            # find must not keep a cut region from its continuation page (with its actions)
            lines = [ln for b, _ in reg for ln in b.text.splitlines()]
            text = "\n".join(lines)
            return _grid_lenient(lines) is None and not _SECTION_HEADERS["actions"].search(text) \
                and not any(_SECTION_HEADERS["actions"].match(ln) for ln in lines)

        if region and _cut(region) and k < end_limit:
            cont_page = flat[k][1].page
            while k < end_limit and flat[k][1].page == cont_page:
                b, pg = flat[k]
                if not _footer(b, pg):
                    region.append((b, pg))
                k += 1

        if not region:
            continue

        lines = []
        for b, _pg in region:
            lines.extend(b.text.splitlines())
        raw_span = "\n".join(b.text for b, _ in region)
        pages = sorted({pg.page for _, pg in region})
        prov = "ocr_derived" if any(pg.provenance == "ocr_derived" for _, pg in region) else "digital"

        heading = _heading_for_cr(flat, start, taken_cr)
        ent = parse_creature(name, lines, source_pdf, pages, prov, name_bbox, raw_span,
                             heading=heading)
        # skip anchors that did not actually yield a statblock (no AC and no HP)
        if ent.ac is None and ent.hp is None:
            continue
        used = claimed
        taken_cr = next((b for b, _ in region if _CR.search(_clean(b.text))), None)
        entities.append(ent)
    return _dedupe_creatures(entities)


def _heading_for_cr(flat, start: int, taken: Block | None) -> str:
    """The two blocks just above an anchor on its page: a heading that may carry the CR
    ('Baneberry Leshy' / 'CR 1 (200 XP)'). The 'Challenge' line of `taken`, the block whose
    CR line the statblock before already took as its own (printed at its foot), is left out:
    a creature printing no CR must not inherit it. A 'CR n' line stays, as some books print one
    above each creature's name, after the statblock before it."""
    page = flat[start][1].page
    out: list[str] = []
    for j in (start - 2, start - 1):
        if j < 0 or flat[j][1].page != page:
            continue
        b = flat[j][0]
        out += [ln for ln in b.text.splitlines()
                if b is not taken or not _CHALLENGE_WORD.search(ln)]
    return "\n".join(out)


def _typeless_anchors(flat, anchors: list[tuple[int, int]]) -> list[tuple[int, int]]:
    """Secondary anchors for statblocks printed without a type line: a block with a line
    opening on the AC label, an HP label within that line and the next 2, and a full ability
    grid within the next 8 blocks of the same page. The 6 blocks from a type-line anchor on
    are that statblock's own stat lines. The name is then recovered from the blocks above."""
    covered = {i + d for i, _ in anchors for d in range(6)}
    found: list[tuple[int, int]] = []
    for i, (b, pg) in enumerate(flat):
        if i in covered:
            continue
        lines = [_clean(x) for x in b.text.splitlines()]
        k = next((k for k, ln in enumerate(lines) if _AC_LINE.match(ln)), None)
        if k is None:
            continue
        near = lines[k:k + 3]
        if len(near) < 3 and i + 1 < len(flat):
            near += [_clean(x) for x in flat[i + 1][0].text.splitlines()][:3 - len(near)]
        if not any(_HP_ANY.search(x) for x in near):
            continue
        region = [x for bb, pp in flat[i:i + 8] if pp.page == pg.page
                  for x in bb.text.splitlines()]
        if _parse_ability_grid(region) is not None:
            found.append((i, 0))
    return found


# --- shared name recovery -------------------------------------------------
def _name_before(flat, idx: int, body: float, max_up: int = 3) -> tuple[str, object]:
    """Recover the entity name from the blocks just above an anchor (big font / short)."""
    blocks = []
    j = idx - 1
    while j >= 0 and (idx - j) <= max_up and _looks_like_name(flat[j][0], body):
        blocks.insert(0, flat[j][0])
        j -= 1
    if not blocks and idx > 0:  # fallback: the single line above
        blocks = [flat[idx - 1][0]]
    name = " ".join(" ".join(b.text.split()) for b in blocks).strip().rstrip(":")
    bbox = blocks[0].bbox if blocks else flat[idx][0].bbox
    return name, bbox


def _first_line(anchor: Block) -> tuple[Span | None, float]:
    """(span, top y) of an entry's first line: the span its text starts with, when the parser kept
    spans (a card's type line read before the title printed above it), else the block's top."""
    first = anchor.text.splitlines()[0].strip()
    lead = next((s for s in anchor.spans if s.text.strip() and first.startswith(s.text.strip())),
                None)
    return lead, (lead.bbox[1] if lead else anchor.bbox[1])


def _block_lines(b: Block) -> list[tuple[str, tuple, float]]:
    """A block's visual lines (`_visual_lines`); without spans, its text lines, each given the
    block's box."""
    if b.spans:
        return _visual_lines(b.spans)
    return [(" ".join(ln.split()), b.bbox, b.max_size) for ln in b.text.splitlines() if ln.strip()]


def _lines_between(page: PageBlocks, anchor: Block, y_hi: float, y_lo: float) -> int:
    """Worded lines of other text printed over an entry (overlapping its anchor horizontally)
    whose centre lies between `y_hi` (a heading's bottom) and `y_lo` (the entry's first line)."""
    n = 0
    for b in page.blocks:
        if b is anchor or b.bbox[3] <= y_hi or b.bbox[1] >= y_lo:
            continue
        n += sum(1 for t, bb, _ in _block_lines(b) if y_hi < (bb[1] + bb[3]) / 2 < y_lo
                 and _x_overlap(bb, anchor.bbox) and _WORD.search(t))
    return n


def _heading_over(page: PageBlocks, anchor: Block, body: float) -> tuple[str, tuple] | None:
    """(text, bbox) of the nearest heading-font text above an entry's first line on its page
    that overlaps it horizontally: the entry's own title when the line just above it in reading
    order belongs to something else (a neighbouring column's row number '85', the previous
    card's footer '2024'). A title the anchor block itself sets above its first line (a card's
    name span printed over its type line) counts too. A heading with more than one line of other
    text between it and the entry (a source note is fine) titles that text — another item's
    paragraphs, a table's rows — not this entry. None when there is no such heading."""
    if body <= 0 or not anchor.text:
        return None
    lead, top = _first_line(anchor)
    best: tuple[tuple[float, float], str, tuple] | None = None
    for b in page.blocks:
        if b is anchor:   # its own spans set above the type line, larger than it
            lines = [ln for ln in _visual_lines([s for s in b.spans if s is not lead
                                                 and s.bbox[3] <= top + 1.0])
                     if ln[2] >= max(body, lead.size * 1.15) and _x_overlap(ln[1], lead.bbox)
                     ] if lead else []
        elif b.bbox[1] < top and b.max_size >= body * 1.15:
            lines = [ln for ln in (_visual_lines(b.spans) if b.spans
                                   else [(" ".join(b.text.split()), b.bbox, b.max_size)])
                     if ln[1][1] < top and ln[2] >= body * 1.15 and _x_overlap(ln[1], anchor.bbox)]
        else:
            continue
        run = _title_run(lines)
        if not run:
            continue
        t = _clean_name(" ".join(ln[0] for ln in run)).rstrip(":").strip()
        if (not _WORD.search(t) or len(t.split()) > 8 or _bad_name(t) or _PROSE.search(t)
                or _is_item_line(_clean(t))):
            continue
        bbox = (min(ln[1][0] for ln in run), run[0][1][1], max(ln[1][2] for ln in run),
                run[-1][1][3])
        if _lines_between(page, anchor, bbox[3], top) > 1:
            continue
        key = (bbox[1], max(ln[2] for ln in run))  # nearest above (max y0), then larger font
        if best is None or key > best[0]:
            best = (key, t, bbox)
    return (best[1], best[2]) if best else None


def _visual_lines(spans) -> list[tuple[str, tuple, float]]:
    """Spans grouped into visual lines, top to bottom: (text, bbox, largest size). A line's spans
    are concatenated left to right as the parser joins them ('vault' + "'" + 's bane', 'BOOTS' +
    ' ' + 'OF'); a shadow copy of a span (same text, same box) counts once."""
    lines: list[list] = []
    seen: set = set()
    for s in sorted(spans, key=lambda s: (s.bbox[1], s.bbox[0])):
        k = (s.text, tuple(round(v) for v in s.bbox))
        if not s.text or k in seen:
            continue
        seen.add(k)
        h, cy = max(s.bbox[3] - s.bbox[1], 1.0), (s.bbox[1] + s.bbox[3]) / 2
        ln = next((ln for ln in lines if abs(ln[0] - cy) <= min(0.5 * min(ln[1], h), 4.0)),
                  None)
        if ln is None:
            lines.append([cy, h, [s]])
        else:
            ln[2].append(s)
    out = []
    for _cy, _h, ss in lines:
        ss.sort(key=lambda s: s.bbox[0])
        words = [s for s in ss if s.text.strip()]
        if words:   # a line of blank spans alone is no line
            out.append((" ".join("".join(s.text for s in ss).split()),
                        (min(s.bbox[0] for s in words), min(s.bbox[1] for s in words),
                         max(s.bbox[2] for s in words), max(s.bbox[3] for s in words)),
                        max(s.size for s in words)))
    return out


def _title_run(lines: list[tuple[str, tuple, float]]) -> list[tuple[str, tuple, float]]:
    """The heading closest above: the last line, with the lines just above it that continue it
    (about the same size, at most half a line apart) — a two-line title, not the larger
    decoration or the smaller text it sits under."""
    run = lines[-1:]
    for ln in reversed(lines[:-1]):
        head = run[0]
        h = head[1][3] - head[1][1]
        if abs(ln[2] - head[2]) > 0.15 * head[2] or head[1][1] - ln[1][3] > 0.5 * h:
            break
        run.insert(0, ln)
    return run


def _title_above(page: PageBlocks, anchor: Block, body: float) -> tuple[str, tuple] | None:
    """(text, bbox) of a one-line block printed directly over an entry's first line — overlapping
    it, at most one blank line above it, at least body size: a title set barely above body text
    ('Bracelet of Leonine Defense', 10.5pt over 10pt) that reading order parted from its type
    line. The last line of a paragraph, prose, a word-less line, or two such titles side by side
    is no name (None)."""
    if body <= 0 or not anchor.text:
        return None
    top = _first_line(anchor)[1]
    lines = [(ln, b) for b in page.blocks if b is not anchor for ln in _block_lines(b)
             if ln[1][3] <= top + 1.0 and _x_overlap(ln[1], anchor.bbox)]
    if not lines:
        return None
    near = max(ln[1][3] for ln, _ in lines)
    found = []
    for (t, bb, size), b in lines:
        t = _clean_name(t).rstrip(":").strip()
        if (bb[3] < near - 1.0 or top - bb[3] > 1.5 * (bb[3] - bb[1]) or size < body
                or sum(1 for x in _block_lines(b) if _WORD.search(x[0])) != 1
                or not _WORD.search(t) or len(t.split()) > 8 or _bad_name(t) or _PROSE.search(t)
                or _is_item_line(_clean(t))):
            continue
        found.append((t, bb))
    return found[0] if len(found) == 1 else None


def _entry_name(flat, idx: int, body: float, clean=lambda s: s) -> tuple[str, object]:
    """An item's or spell's name: the blocks just above its first line (`_name_before`). When
    those hold no word (a row number, a year, a stray capital), the nearest heading above it in
    its own column instead (`_heading_over`), else a one-line title right over it
    (`_title_above`); failing both '' (the caller's Unnamed default)."""
    name, bbox = _name_before(flat, idx, body)
    name = clean(name)
    if _WORD.search(name):
        return name, bbox
    b, pg = flat[idx]
    found = _heading_over(pg, b, body) or _title_above(pg, b, body)
    return (clean(found[0]), found[1]) if found else ("", bbox)


# a block that is only a roll key: '85', '2-3'
_ROW_KEY = re.compile(r"^\s*(\d{1,3})(?:\s*-\s*\d{1,3})?\s*$")


def _entry_region(flat, start: int, end: int, limit: int) -> list[tuple[Block, PageBlocks]]:
    """An entry's blocks: from its anchor up to the next anchor (`end`), at most `limit`. A page
    read row by row across its columns interleaves a numbered list printed beside the entry (a
    d100 trinket table's rows '86', '87' ...) with the entry's own paragraphs. When such a list
    is there — a run of at least 3 bare row keys counting up, beside the anchor (no horizontal
    overlap with it), with a paragraph of the entry read after the first of them — every block
    beside the anchor on its page is another column's and is left out, and the entry ends with
    its page: reading on from a page interleaved this way continues no single column."""
    anchor, apg = flat[start]
    window = [(b, pg) for b, pg in flat[start:end] if pg.page == apg.page]
    keys = [(i, int(m.group(1))) for i, (b, _) in enumerate(window)
            if not _x_overlap(b.bbox, anchor.bbox) and (m := _ROW_KEY.match(_clean(b.text)))]
    run = best = 1 if keys else 0
    for (_, a), (_, b) in zip(keys, keys[1:], strict=False):
        run = run + 1 if b > a else 1
        best = max(best, run)
    if best < 3 or not any(_x_overlap(b.bbox, anchor.bbox) for b, _ in window[keys[0][0]:]):
        return flat[start:min(end, start + limit)]
    return [(b, pg) for b, pg in window if _x_overlap(b.bbox, anchor.bbox)][:limit]


# --- spells ---------------------------------------------------------------
_SPELL_LEVEL = re.compile(
    r"^\s*(?:(\d+)(?:st|nd|rd|th)[- ]level\s+([a-z]+)|([a-z]+)\s+cantrip)", re.IGNORECASE)
_CASTING = re.compile(r"Casting Time:\s*(.+)", re.IGNORECASE)
_RANGE = re.compile(r"Range:\s*(.+)", re.IGNORECASE)
_CLASS_TAGS = {"artificer", "barbarian", "bard", "bloodhunter", "blood hunter", "cleric",
               "druid", "fighter", "monk", "paladin", "ranger", "rogue", "sorcerer",
               "warlock", "wizard"}


def _strip_class_tags(name: str) -> str:
    words = name.split()
    while len(words) > 1 and words[0].lower() in _CLASS_TAGS:
        words.pop(0)
    return " ".join(words)
_COMPONENTS = re.compile(r"Components:\s*(.+)", re.IGNORECASE)
_DURATION = re.compile(r"Duration:\s*(.+)", re.IGNORECASE)


def segment_spells(result: ParseResult, source_pdf: str) -> list[Entity]:
    flat = _flatten(result)
    body = _body_size(flat)
    anchors = []
    for i, (b, _pg) in enumerate(flat):
        first = _clean(b.text.splitlines()[0]) if b.text else ""
        if _SPELL_LEVEL.match(first):
            window = " ".join(x.text for x, _ in flat[i:i + 5])
            if _CASTING.search(_clean(window)):
                anchors.append(i)
    out = []
    for a, start in enumerate(anchors):
        name, bbox = _entry_name(flat, start, body, _strip_class_tags)
        end = anchors[a + 1] if a + 1 < len(anchors) else len(flat)
        end = min(end, start + 30)
        region = flat[start:end]
        text = _clean("\n".join(b.text for b, _ in region))
        pages = sorted({pg.page for _, pg in region})
        prov = "ocr_derived" if any(pg.provenance == "ocr_derived" for _, pg in region) else "digital"
        ent = Entity(id=_entity_id(source_pdf, "spell", name, pages[0] if pages else 0),
                     name=name or "Unnamed spell", kind="spell", source_pdf=source_pdf,
                     pages=pages, bbox=bbox, provenance=prov, raw_span=text)
        m = _SPELL_LEVEL.match(_clean(flat[start][0].text.splitlines()[0]))
        if m:
            ent.spell_level = int(m.group(1)) if m.group(1) else 0
            ent.school = (m.group(2) or m.group(3) or "").lower() or None
        if mm := _CASTING.search(text):
            ent.casting_time = mm.group(1).strip()
        if mm := _RANGE.search(text):
            ent.spell_range = mm.group(1).strip()
        if mm := _COMPONENTS.search(text):
            ent.components = mm.group(1).strip()
        if mm := _DURATION.search(text):
            ent.duration = mm.group(1).strip()
        ent.body_text = f"{ent.name}. {text[:1500]}"
        if ent.spell_level is None or ent.casting_time is None:
            ent.needs_review = True
        out.append(ent)
    return out


# --- items ----------------------------------------------------------------
_ITEM_TYPE = re.compile(
    r"^\s*(Wondrous item|Weapon|Armou?r|Potion|Ring|Rod|Scroll|Staff|Wand)\b(.*)$",
    re.IGNORECASE)
_RARITY = re.compile(
    r"\b(common|uncommon|rare|very rare|legendary|artifact|cursed|varies)\b", re.IGNORECASE)


def _is_item_line(line: str) -> bool:
    # a magic-item type line, e.g. "Weapon (Handaxe), cursed (requires attunement)".
    # Require a rarity/attunement marker so bestiary lines starting with "Weapon"/"Armor"
    # (e.g. a creature's gear) are NOT misread as items.
    if not _ITEM_TYPE.match(line):
        return False
    low = line.lower()
    return bool(_RARITY.search(line)) or "attunement" in low or "requires" in low


def segment_items(result: ParseResult, source_pdf: str) -> list[Entity]:
    flat = _flatten(result)
    body = _body_size(flat)
    anchors = [i for i, (b, _pg) in enumerate(flat)
               if _is_item_line(_clean(b.text.splitlines()[0]) if b.text else "")]
    out = []
    for a, start in enumerate(anchors):
        name, bbox = _entry_name(flat, start, body)
        end = anchors[a + 1] if a + 1 < len(anchors) else len(flat)
        region = _entry_region(flat, start, end, 25)
        text = _clean("\n".join(b.text for b, _ in region))
        pages = sorted({pg.page for _, pg in region})
        prov = "ocr_derived" if any(pg.provenance == "ocr_derived" for _, pg in region) else "digital"
        type_line = _clean(flat[start][0].text.splitlines()[0])
        m = _ITEM_TYPE.match(type_line)
        ent = Entity(id=_entity_id(source_pdf, "item", name, pages[0] if pages else 0),
                     name=name or "Unnamed item", kind="item", source_pdf=source_pdf,
                     pages=pages, bbox=bbox, provenance=prov, raw_span=text,
                     item_type=m.group(1).strip().lower() if m else None,
                     attunement="requires attunement" in type_line.lower())
        if rm := _RARITY.search(type_line):
            ent.rarity = rm.group(1).lower()
        ent.body_text = f"{ent.name}. {text[:1500]}"
        if ent.item_type is None:
            ent.needs_review = True
        out.append(ent)
    return out


# --- feats ----------------------------------------------------------------
_LEVEL_GATE = re.compile(
    r"\b(?:at|starting at|when you reach|beginning at|by)\s+\d+(?:st|nd|rd|th)\s+level", re.IGNORECASE)
_FEAT_PREREQ = re.compile(r"Prerequisite:\s*(.+)", re.IGNORECASE)  # colon required (avoid 'prerequisite for it')
_BENEFIT = re.compile(
    r"\b(you can|you gain|you have|you are|you know|you may|you add|whenever you|"
    r"as a bonus action|Additionally|Prerequisite)\b", re.IGNORECASE)
_SUBCLASS_KW = re.compile(
    r"\b(epic|subclass|archetype|path|domain|circle|oath|college|order|patron|"
    r"origin|tradition|discipline|way of|school of)\b", re.IGNORECASE)


def _level_gated(text: str) -> bool:
    """A block holding a level gate ('at 3rd level'). Every gate ends in the word 'level', so
    text without it is spared the regex, which has no literal to start from. The word is looked
    for after the cleanup, which can be what completes it (a dropped glyph inside it)."""
    s = _clean(text)
    return "level" in s.lower() and _LEVEL_GATE.search(s) is not None


def segment_feats(result: ParseResult, source_pdf: str) -> list[Entity]:
    flat = _flatten(result)
    body = _body_size(flat)
    # Feats are the weakest-signal kind, so gate hard on precision:
    #  - skip class/subclass supplements (level-gated) — their headings are class features;
    #  - only emit an entry that has a "Prerequisite:" line OR comes from an actual
    #    feat/background book (name says so). This avoids turning every guidebook's
    #    "you can ..." sidebar into a feat.
    if sum(1 for b, _pg in flat if _level_gated(b.text)) >= 3:
        return []
    is_feat_book = bool(re.search(r"\bfeats?\b|\bbackgrounds?\b", source_pdf, re.IGNORECASE))
    heads = [i for i, (b, _pg) in enumerate(flat) if _looks_like_name(b, body)]
    out = []
    for pos, hi in enumerate(heads):
        follow = _clean(" ".join(x.text for x, _ in flat[hi + 1:hi + 4]))
        if not _BENEFIT.search(follow):          # feats describe what "you can" do
            continue
        name = " ".join(flat[hi][0].text.split())
        name = re.split(r"\bPrerequisite\b", name, flags=re.IGNORECASE)[0].strip() or name
        end = heads[pos + 1] if pos + 1 < len(heads) else len(flat)
        end = min(end, hi + 20)
        region = flat[hi:end]
        text = _clean("\n".join(b.text for b, _ in region))
        if _LEVEL_GATE.search(text):             # level-gated -> a subclass feature, not a feat
            continue
        if not (_FEAT_PREREQ.search(text) or is_feat_book):
            continue                             # precision gate (see above)
        pages = sorted({pg.page for _, pg in region})
        prov = "ocr_derived" if any(pg.provenance == "ocr_derived" for _, pg in region) else "digital"
        ent = Entity(id=_entity_id(source_pdf, "feat", name, pages[0] if pages else 0),
                     name=name or "Unnamed feat", kind="feat", source_pdf=source_pdf,
                     pages=pages, bbox=flat[hi][0].bbox, provenance=prov, raw_span=text)
        if pm := _FEAT_PREREQ.search(text):
            ent.prerequisite = pm.group(1).splitlines()[0].strip()
        else:
            ent.needs_review = True             # no prerequisite -> lower confidence
        ent.body_text = f"{name}. {text[:1500]}"
        out.append(ent)
    return out


# --- subclasses -----------------------------------------------------------
def segment_subclasses(result: ParseResult, source_pdf: str) -> list[Entity]:
    flat = _flatten(result)
    body = _body_size(flat)
    gated = [i for i, (b, _pg) in enumerate(flat) if _level_gated(b.text)]
    if len(gated) < 3:   # a real subclass has several level-gated features
        return []
    parent = None
    for b, _pg in flat[:60]:
        for w in b.text.replace(",", " ").split():
            if w.lower() in _CLASS_TAGS:
                parent = w.capitalize()
                break
        if parent:
            break
    # subclass name: a subclass-keyword heading, preferring one that names the parent
    # class and is NOT an all-caps book title (e.g. prefer "Epic Cleric" over the title).
    # clean candidate: short, title-case, not a question/section header, not the title
    cands = [(" ".join(b.text.split()), b.bbox) for b, _pg in flat
             if _looks_like_name(b, body) and _SUBCLASS_KW.search(b.text)
             and 1 <= len(b.text.split()) <= 4 and not b.text.strip().isupper()
             and "?" not in b.text]
    name, name_bbox = None, flat[gated[0]][0].bbox
    if parent:
        for txt, bb in cands:
            if parent.lower() in txt.lower():
                name, name_bbox = txt, bb
                break
    if not name:
        name = f"Epic {parent}" if parent else (cands[0][0] if cands else "Subclass")

    # features = each level-gated block, named by the nearest heading above it
    features: list[NamedText] = []
    for gi in gated:
        fname = ""
        j = gi
        while j >= 0 and gi - j <= 4:
            if _looks_like_name(flat[j][0], body):
                fname = " ".join(flat[j][0].text.split())
                break
            j -= 1
        features.append(NamedText(name=fname or "Feature", text=_clean(flat[gi][0].text)))

    pages = sorted({flat[i][1].page for i in gated})
    prov = "ocr_derived" if any(flat[i][1].provenance == "ocr_derived" for i in gated) else "digital"
    ent = Entity(id=_entity_id(source_pdf, "subclass", name, pages[0] if pages else 0),
                 name=name, kind="subclass", source_pdf=source_pdf, pages=pages,
                 bbox=name_bbox, provenance=prov, parent_class=parent,
                 needs_review=True,  # subclass grouping is approximate (see README)
                 raw_span="\n".join(f"{f.name}. {f.text}" for f in features)[:4000])
    ent.extra = {"features": [f.model_dump() for f in features]}
    ent.body_text = f"{name} ({parent or ''}). " + " ".join(f.name for f in features)
    return [ent]


def segment_document(result: ParseResult, source_pdf: str, cfg=None) -> list[Entity]:
    """Entry point: returns all entities found in a parsed document. Each kind's
    segmenter is additive and file-appropriate (a bestiary yields creatures, a spell
    book yields spells, a feat book yields feats, a class supplement yields subclasses,
    a roll-table book yields tables)."""
    from src.ingest.tables import segment_tables, synthesize_catalogue_tables

    creatures = segment_creatures(result, source_pdf)
    spells = segment_spells(result, source_pdf)
    items = segment_items(result, source_pdf)
    # claim (normalized name, first page) so feats/subclasses don't re-capture a
    # spell/item/creature region that merely contains benefit-verb prose.
    claimed = {(normalize_name(e.name), e.pages[0] if e.pages else -1)
               for e in creatures + spells + items}
    feats = [e for e in segment_feats(result, source_pdf)
             if (normalize_name(e.name), e.pages[0] if e.pages else -1) not in claimed]
    subclasses = segment_subclasses(result, source_pdf)
    # ids final before the catalogue is built, so its rows link to the right entities
    base = _unique_ids(creatures + spells + items + feats + subclasses)

    # roll tables: a numbered "100 X" item/spell book links to its own entities; otherwise
    # detect real (roll-key -> result) tables (embedded ones flagged needs_review).
    catalogue = synthesize_catalogue_tables(source_pdf, base, cfg)
    claimed_pages = {p for e in creatures + spells + items for p in e.pages}
    tables = segment_tables(result, source_pdf, claimed_pages, cfg)
    if catalogue:  # don't also emit a text table that merely re-reads the catalogue's pages
        item_pages = {p for e in items for p in e.pages}
        tables = [t for t in tables if not (set(t.pages) and set(t.pages) <= item_pages)]
    return base + _unique_ids(catalogue + tables)
