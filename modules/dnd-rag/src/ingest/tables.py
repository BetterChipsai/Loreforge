"""Roll-table extraction.

A roll table is a list of (roll-key -> result) rows: a die is rolled and the matching
range gives an outcome. Whole categories of the library are pure roll-table books
(D100 Events / Rumors / Intrigue / Curses) that the statblock segmenters drop entirely.

Reconstruction is geometric, not reading-order based. Plain page text scrambles the
number column against the result text, but the parser keeps per-span bboxes
(`Block.spans`). We cluster spans into y-rows, find the left-hand number column(s) via an
x-histogram, and read (roll-key -> result) down each column — the same information a human
sees. A row's cell is bounded by the vertical gaps between cells, not by its key's own line,
so keys vertically centred on multi-line cells keep their whole cell. Every result string is
verbatim; the die and ranges are structural inference, never invented content.

Two producers:
  * `segment_tables`   — detect real tables anywhere on a page (dedicated books AND tables
                         embedded in prose/statblock books; the latter flagged needs_review).
  * `synthesize_catalogue_tables` — turn a numbered "100 X" item/spell catalogue (already
                         ingested as entities) into a d100 RollTable whose rows LINK to them.
"""
from __future__ import annotations

import collections
import re

from slugify import slugify

from src.ingest.blocks import ParseResult
from src.ingest.entities import Entity, TableRow
from src.ingest.ids import file_slug

# --- geometry / detection constants ---------------------------------------
_ROW_H = 4.0          # y quantization: spans within this many points share a row
_BAND_GAP = 40.0      # x gap that separates two number columns
_BAND_TOL = 24.0      # a lead this close to a band centre counts as "in the number column"
_ANCHOR_GAP = 8.0     # key x0s this close form one cluster when anchoring a column's key band
_ANCHOR_KEYS = 3      # an anchor cluster needs this many keys (and half the largest cluster)
_RESTART_DX = 6.0     # a '1' this close to the column's median key x (or to the next key's x)
                      # is a real table restart
_CONT_DY = 30.0       # a wrapped result line must be within this many points of the entry above
_MAX_GAP = 12         # roll-key jump larger than this starts a new table
_CELL_GAP = 1.4       # (x line pitch) a vertical gap this wide separates two cells
_CELL_REACH = 1.25    # (x pitch) a centred cell's upper lines end at most this far above its key
_CELL_SLACK = 0.75    # (x pitch) ...and reach above the key at most this much more than below it
_TAIL_MARGIN = 0.5    # (x pitch) a table ends at a cell gap this much wider than its in-cell gaps
_HDR_DY = 40.0        # a 'd<n>' die header sits at most this far above the table's first key
_HDR_DX = 30.0        # ...and at most this far (x) from the key column
_HEAD_PAD = 15.0      # a heading may start this far left of the key column and still be its own
_MIN_ROWS_DEFAULT = 8
_STD_DICE = (4, 6, 8, 10, 12, 20, 100)

_GLYPHS = {"−": "-", "–": "-", "—": "-", "‐": "-", "’": "'", "‘": "'",
           " ": " ", "ﬁ": "fi", "ﬂ": "fl"}
_KEY = re.compile(r"^(\d{1,3})(?:\s*-\s*(\d{1,3}))?\b")
_LEAD_STRIP = re.compile(r"^[\s.):–\"'\-]+")
_HAS_ALPHA = re.compile(r"[A-Za-z]{3,}")
_NUM_PREFIX = re.compile(r"^\s*(\d{1,3})\s*[.\-)]")   # leading "12." / "12-" / "12)" in a name
_DIE_HDR = re.compile(r"^d(\d{1,3})\b", re.IGNORECASE)  # a table's own die header: 'd6', 'D6 Bonds'
_COUNT_LEAD = re.compile(r"^(\d{1,3})\s+(?=[A-Za-z])")  # '100 TAVERN RUMOURS'
_LEGAL = re.compile(r"open game license|open game content|product identity|copyright notice",
                    re.IGNORECASE)


def _norm(s: str) -> str:
    for a, b in _GLYPHS.items():
        s = s.replace(a, b)
    return re.sub(r"[ \t]+", " ", s).strip()


# --- token / row primitives -----------------------------------------------
def _tokens(page) -> list[tuple]:
    """(text, x0, y0, x1, y1, raw text) for every span on the page (fallback: whole block).
    `text` is in normal form (`_norm`), once for all its readers below. The raw text is read by
    nobody: it keeps two tokens equal only when their source texts are."""
    out = []
    for b in page.blocks:
        spans = getattr(b, "spans", None) or []
        if spans:
            for s in spans:
                t = (s.text or "").strip()
                if t:
                    x0, y0, x1, y1 = s.bbox
                    out.append((_norm(t), x0, y0, x1, y1, t))
        else:
            t = (b.text or "").strip()
            if t:
                x0, y0, x1, y1 = b.bbox
                out.append((_norm(t), x0, y0, x1, y1, t))
    return out


def _cy(tok: tuple) -> float:
    return (tok[2] + tok[4]) / 2


def _same_line(a: tuple, b: tuple) -> bool:
    """Two spans sit on one visual line: vertical centres within half the smaller glyph height,
    capped at _ROW_H (some fonts have bboxes several lines tall)."""
    h = min(max(a[4] - a[2], 1.0), max(b[4] - b[2], 1.0))
    return abs(_cy(a) - _cy(b)) <= min(0.5 * h, _ROW_H)


def _yrows(tokens: list[tuple]) -> list[list[tuple]]:
    """Spans bucketed into y-rows on a fixed _ROW_H grid of y0, plus one repair: a roll key whose
    y0 falls one bucket below its own result text (key y0 70.0 -> bucket 18, text y0 69.2 ->
    bucket 17) takes back the spans right of it on its visual line from the row above. Without
    it that text reads as the previous entry's wrapped line and the key is left empty. Each span
    moves at most once."""
    buckets: dict[int, list[tuple]] = {}
    for tok in tokens:
        buckets.setdefault(round(tok[2] / _ROW_H), []).append(tok)
    rows = [sorted(buckets[k], key=lambda t: t[1]) for k in sorted(buckets)]
    moved: set[int] = set()
    for i in range(1, len(rows)):
        lead = rows[i][0]
        if not _KEY.match(lead[0]):
            continue
        take = [t for t in rows[i - 1] if id(t) not in moved and t[1] >= lead[3] - 1.0
                and _same_line(t, lead)]
        if take:
            ids = {id(t) for t in take}
            moved |= ids
            rows[i] = sorted(rows[i] + take, key=lambda t: t[1])
            rows[i - 1] = [t for t in rows[i - 1] if id(t) not in ids]
    return [r for r in rows if r]


def _number_bands(tokens: list[tuple]) -> list[float]:
    """Cluster the x0 of every number-leading span into column bands (their centres). Uses all
    such spans, not just each row's leftmost, so a side-by-side two-column table is detected."""
    lead_x = sorted(t[1] for t in tokens if _KEY.match(t[0]))
    if not lead_x:
        return []
    bands, cur = [], [lead_x[0]]
    for x in lead_x[1:]:
        if x - cur[-1] <= _BAND_GAP:
            cur.append(x)
        else:
            bands.append(sum(cur) / len(cur))
            cur = [x]
    bands.append(sum(cur) / len(cur))
    return bands


def _column_bounds(bands: list[float]) -> list[tuple[float, float]]:
    """x-range of each band's column: split at the midpoints between band centres."""
    if len(bands) <= 1:
        return [(-1e9, 1e9)]
    return [(-1e9 if i == 0 else (bands[i - 1] + bands[i]) / 2,
             1e9 if i == len(bands) - 1 else (bands[i] + bands[i + 1]) / 2)
            for i in range(len(bands))]


def _columns(tokens: list[tuple], bands: list[float]) -> list[list[tuple]]:
    if len(bands) <= 1:
        return [tokens]
    return [[t for t in tokens if lo <= t[1] < hi] for lo, hi in _column_bounds(bands)]


def _reclaim_overflow(cols: list[list[tuple]], anchors: list[float | None]) -> None:
    """Hand a column's run-on spans back to it where they hide a key. Columns split at the
    midpoint between key bands, so a long result line ends with spans ('(3d6 gp)') that fall
    into the next column's x-range. On a line holding that column's roll key they lead the
    y-row, which then reads as no key row at all and the key's result is lost. A span left of
    such a key, ending before it, that continues a line of the column before — starting where a
    span of it ends (a span moved just before counts), at most a word space after — belongs to
    the column before, up to the key ('or' 'violet)' both go back: the second reaches into the
    key band but not past the key). A span that continues nothing (a gutter away) stays where
    it was read, and so does every span on a line without a key. Mutates `cols`."""
    for j in range(1, len(cols)):
        if anchors[j] is None:
            continue
        keys = [t for t in cols[j] if abs(t[1] - anchors[j]) <= _BAND_TOL
                and _KEY.match(t[0])]
        for k in keys:
            lead = sorted((t for t in cols[j] if t is not k and t[1] < k[1] and _same_line(k, t)),
                          key=lambda t: t[1])
            for t in lead:
                space = min(0.5 * max(t[4] - t[2], 1.0), _ROW_H)
                if t[3] <= k[1] + 1.0 and any(_same_line(u, t) and -1.0 <= t[1] - u[3] <= space
                                              for u in cols[j - 1]):
                    cols[j].remove(t)
                    cols[j - 1].append(t)


def _band_anchor(col_tokens: list[tuple]) -> float | None:
    """x of a column's roll-key band: the left edge of the LEFTMOST cluster of key-like x0s that
    holds at least max(_ANCHOR_KEYS, half the largest cluster). The plain min() is hijacked by a
    single stray number up to _BAND_GAP left of the keys (a folio, a line starting '16 (+3)'),
    which puts every real key out of band; the densest cluster alone is hijacked by a run of
    result texts that start with numbers. None when the column has no key-like token."""
    xs = sorted(t[1] for t in col_tokens if _KEY.match(t[0]))
    if not xs:
        return None
    clusters, cur = [], [xs[0]]
    for x in xs[1:]:
        if x - cur[-1] <= _ANCHOR_GAP:
            cur.append(x)
        else:
            clusters.append(cur)
            cur = [x]
    clusters.append(cur)
    need = max(_ANCHOR_KEYS, 0.5 * max(len(c) for c in clusters))
    return next((c[0] for c in clusters if len(c) >= need), xs[0])


def _line_pitch(rows: list[list[tuple]]) -> float | None:
    """A column's in-paragraph line pitch: the 25th percentile of the gaps between consecutive
    y-row centres (gaps under _ROW_H or beyond _CONT_DY are not line steps)."""
    cys = [sum(_cy(t) for t in r) / len(r) for r in rows]
    ds = sorted(b - a for a, b in zip(cys, cys[1:], strict=False) if _ROW_H <= b - a <= _CONT_DY)
    return ds[len(ds) // 4] if ds else None


# --- table assembly -------------------------------------------------------
class _Cell:
    """One row's lines while its column is walked, kept with their vertical centres so the cell
    boundaries can be re-decided once the whole table is known (`_assign_cells`)."""
    __slots__ = ("key_cy", "own", "cont", "pre", "head", "skip")

    def __init__(self, key_cy: float, own: str, pre: list[tuple[float, str]]):
        self.key_cy = key_cy
        self.own = own                              # text on the key's own line
        self.cont: list[tuple[float, str]] = []     # (centre y, text) of wrapped lines below it
        self.pre = pre                              # first row only: unattached lines above it
        self.head: list[str] = []                   # lines moved down from above (centred key)
        self.skip: list[float] = []                 # centre y of worded lines passed unattached


class _Raw:
    __slots__ = ("rows", "pages", "y_top", "last_y", "band_x", "x_range", "dice", "cells")

    def __init__(self, band_x: float):
        self.rows: list[TableRow] = []
        self.pages: set[int] = set()
        self.y_top: float = 1e9
        self.last_y: float = -1e9
        self.band_x = band_x
        self.x_range: tuple[float, float] | None = None   # the key column's x-range (headings)
        self.dice: set[int] = set()    # n of each 'd<n>' die header just above the first key
        self.cells: list[_Cell] = []

    @property
    def lo(self) -> int:
        return self.rows[0].lo if self.rows else 0

    @property
    def hi(self) -> int:
        return self.rows[-1].hi if self.rows else 0


def _key_of(row: list[tuple], band_x: float) -> tuple[int, int] | None:
    """(lo, hi) when the row starts with a roll key inside the column's key band."""
    m = _KEY.match(row[0][0])
    if not m or abs(row[0][1] - band_x) > _BAND_TOL:
        return None
    lo = int(m.group(1))
    return lo, int(m.group(2)) if m.group(2) else lo


def _walk_column(col_tokens: list[tuple], band_x: float, page: int) -> list[_Raw]:
    """Read (key -> result) rows down one column, splitting when the sequence resets."""
    yrows = _yrows(col_tokens)
    keys = [_key_of(row, band_x) for row in yrows]
    kx = sorted(row[0][1] for row, k in zip(yrows, keys, strict=True) if k)
    med_x = kx[len(kx) // 2] if kx else band_x
    nxt: list[int | None] = [None] * len(yrows)   # index of the next key row below row i
    for i in range(len(yrows) - 2, -1, -1):
        nxt[i] = i + 1 if keys[i + 1] else nxt[i + 1]

    def restart(i: int, j: int) -> bool:
        # a '1' in the key column (its median x, or the x of the key right below it: one column
        # can hold tables keyed at different indents) restarts a table
        x = yrows[i][0][1]
        return min(abs(x - med_x), abs(x - yrows[j][0][1])) <= _RESTART_DX

    tables: list[_Raw] = []
    cur: _Raw | None = None
    loose: list[tuple[float, str]] = []   # worded lines since the last key row, not attached
    for i, row in enumerate(yrows):
        norm = row[0][0]
        ly = row[0][2]
        line = (sum(_cy(t) for t in row) / len(row), " ".join(t[0] for t in row))
        if keys[i]:
            lo, hi = keys[i]
            j = nxt[i]
            if (cur is not None and lo != cur.hi + 1 and j is not None
                    and keys[j][0] == cur.hi + 1 and not (lo == 1 and restart(i, j))):
                # a number starting a wrapped result line ('30 feet ...'): the sequence resumes
                # right after it, so it is text of the current row, not a new key
                if 0 <= ly - cur.last_y <= _CONT_DY:
                    cur.cells[-1].cont.append(line)
                    cur.last_y = ly
                continue
            rest = _LEAD_STRIP.sub("", norm[_KEY.match(norm).end():])
            own = " ".join([rest] + [t[0] for t in row[1:]]).strip()
            new = cur is None or lo <= cur.hi or lo > cur.hi + _MAX_GAP
            if new:
                cur = _Raw(band_x)
                tables.append(cur)
            cur.cells.append(_Cell(_cy(row[0]), own, loose if new else []))
            cur.rows.append(TableRow(lo=lo, hi=hi, text=own))
            cur.pages.add(page)
            cur.y_top = min(cur.y_top, ly)
            cur.last_y = ly
            loose = []
        elif (cur and cur.rows and _HAS_ALPHA.search(norm)
              and 0 <= ly - cur.last_y <= _CONT_DY):
            # wrapped result line (possibly left-aligned) -> append to the entry above, but only
            # if it is vertically close (don't swallow distant prose between table entries)
            cur.cells[-1].cont.append(line)
            cur.last_y = ly
        elif _HAS_ALPHA.search(norm):
            loose.append(line)
        elif cur and cur.rows and _HAS_ALPHA.search(line[1]) and 0 <= ly - cur.last_y <= _CONT_DY:
            # a worded line whose first span is not a word ('“', 'a'): not attached, but it is
            # no vertical gap either (see _trim_tail)
            cur.cells[-1].skip.append(line[0])

    pitch = _line_pitch(yrows)
    for raw in tables:
        _assign_cells(raw, pitch)
        raw.dice = {int(m.group(1)) for t in col_tokens if (m := _DIE_HDR.match(t[0]))
                    and 0 < raw.y_top - t[2] <= _HDR_DY and abs(t[1] - band_x) <= _HDR_DX}
    return tables


def _centred_block(cells: list[_Cell], j: int, pitch: float) -> int:
    """How many trailing lines above key j belong to key j's own cell when keys are vertically
    centred on their cells: the lines after the last cell gap (>= _CELL_GAP pitches) in the
    previous row's wrapped lines (or, for a first row, the unattached lines above it). The block
    must end at the key's line and reach no further above the key than the cell reaches below
    it. 0 = no such block."""
    cell = cells[j]
    src = cells[j - 1].cont if j else cell.pre
    if not src:
        return 0
    seq = ([cells[j - 1].key_cy] if j else []) + [cy for cy, _ in src]
    cut = next((g for g in range(len(seq) - 1, 0, -1)
                if seq[g] - seq[g - 1] >= _CELL_GAP * pitch), None)
    if cut is None:
        return 0
    k = len(seq) - cut
    block = src[-k:]
    if not -0.5 * pitch <= cell.key_cy - block[-1][0] <= _CELL_REACH * pitch:
        return 0
    above = cell.key_cy - block[0][0]
    below = cell.cont[-1][0] - cell.key_cy if cell.cont else 0.0
    return k if 0 < above <= below + _CELL_SLACK * pitch else 0


def _assign_cells(raw: _Raw, pitch: float | None) -> None:
    """Settle each row's text. A key vertically centred on a multi-line cell has the cell's
    upper lines above it, where the walk reads them as the previous row's wrapped text (every
    row = tail of its own cell + head of the next). When at least 2 rows, and at least half of
    the table's multi-line rows, show that geometry, those blocks move down to their own key.
    Top-aligned tables never qualify and are left as read. The last row then ends where the
    table does (`_trim_tail`)."""
    cells = raw.cells
    if pitch:
        moves = {j: k for j in range(len(cells)) if (k := _centred_block(cells, j, pitch))}
        multi = sum(1 for j, c in enumerate(cells)
                    if c.cont or (cells[j - 1].cont if j else c.pre))
        if len(moves) >= 2 and len(moves) >= 0.5 * max(multi, 1):
            for j, k in moves.items():
                src = cells[j - 1].cont if j else cells[j].pre
                cells[j].head = [t for _, t in src[-k:]]
                del src[-k:]
        _trim_tail(cells, pitch)
    for cell, row in zip(cells, raw.rows, strict=True):
        row.text = " ".join(x for x in (*cell.head, cell.own, *(t for _, t in cell.cont)) if x)
    raw.cells = []


def _gaps(cell: _Cell) -> list[tuple[float, float]]:
    """(vertical step, centre y of the line below it) between consecutive lines of a cell, from
    its key's line down. Worded lines the walk passed over unattached count as lines."""
    ys = sorted([cell.key_cy, *(cy for cy, _ in cell.cont), *cell.skip])
    return [(b - a, b) for a, b in zip(ys, ys[1:], strict=False)]


def _trim_tail(cells: list[_Cell], pitch: float) -> None:
    """End the last row where the table ends. The walk chains every worded line within _CONT_DY
    onto the last key, so the heading and prose that follow a table run on into its final
    result. Those lines start at the first vertical gap of at least _CELL_GAP pitches that is
    also clearly wider than every gap inside the other rows (cells with paragraph breaks keep
    them). A key with no text on its line keeps the gap down to its first line."""
    last = cells[-1]
    inner = max((g for c in cells[:-1] for g, _ in _gaps(c)), default=0.0)
    limit = max(_CELL_GAP * pitch, inner + _TAIL_MARGIN * pitch)
    steps = _gaps(last)[0 if last.own or last.head else 1:]
    end = next((y for g, y in steps if g >= limit), None)
    if end is not None:
        last.cont = [c for c in last.cont if c[0] < end]


def _worded(raw: _Raw) -> bool:
    return any(_HAS_ALPHA.search(r.text) for r in raw.rows)


def _complete(raw: _Raw) -> bool:
    """The table already reaches the die of its own header ('d6' above key 1 and hi == 6)."""
    return raw.hi in raw.dice


def _look_back(out: list[_Raw], r: _Raw) -> int | None:
    """Index of an earlier table that `r` continues at EXACTLY hi + 1 on the same or the next
    page, looking back only over raws that cannot be a table (no worded row: a price column; or
    <= 2 rows: a folio, a stray key) and never past a real one."""
    for j in range(len(out) - 1, -1, -1):
        o = out[j]
        dist = min(r.pages) - max(o.pages)
        if r.lo == o.hi + 1 and dist <= 1 and _worded(o) and not _complete(o):
            return j
        if (_worded(o) and len(o.rows) > 2) or dist > 2:
            return None
    return None


def _stitch(raws: list[_Raw]) -> list[_Raw]:
    """Merge tables whose sequence continues across a column/page break (d100 split 1-50 / 51-100).
    A raw continues the one before it when its keys resume within _MAX_GAP; otherwise it may
    continue an earlier table past intervening fragments (`_look_back`). A table its own die
    header declares complete is never extended: what follows is a stray number (folio, stat
    line) or the next table, and merging it would also void the small-table certification."""
    out: list[_Raw] = []
    for r in raws:
        if not r.rows:
            continue
        if out and out[-1].hi < r.lo <= out[-1].hi + _MAX_GAP and not _complete(out[-1]):
            out[-1].rows.extend(r.rows)
            out[-1].pages |= r.pages
            continue
        j = _look_back(out, r) if _worded(r) else None
        if j is None:
            out.append(r)
            continue
        out[j].rows.extend(r.rows)
        out[j].pages |= r.pages
        out.append(out.pop(j))       # the extended table is the active one again
    return out


def _snap_die(hi: int) -> str:
    for d in _STD_DICE:
        if hi <= d:
            return f"1d{d}"
    return f"1d{hi}"


def _die_of(raw: _Raw) -> str:
    """The table's die: '1d<n>' when its rows run contiguously 1..n under its own 'd<n>' header
    (a d3, a d60 — snapping would roll faces with no result), else the smallest standard die
    covering the highest key."""
    rows = raw.rows
    if (rows[0].lo == 1 and _complete(raw)
            and all(b.lo == a.hi + 1 for a, b in zip(rows, rows[1:], strict=False))):
        return f"1d{raw.hi}"
    return _snap_die(max(r.hi for r in rows))


def _clean_result(text: str) -> str:
    return _norm(text).strip(" .-")


def _monotonic_ratio(rows: list[TableRow]) -> float:
    if len(rows) < 2:
        return 1.0
    inc = sum(1 for a, b in zip(rows, rows[1:], strict=False) if b.lo > a.lo)
    return inc / (len(rows) - 1)


def _certified_small(raw: _Raw, min_rows: int) -> bool:
    """A table under min_rows rows (a d4 / d6 list) is still real when it carries its own die
    header: single keys exactly 1..n, every row worded, and 'd<n>' just above key 1."""
    n = len(raw.rows)
    return (2 <= n < min_rows and n in raw.dice
            and all(r.lo == r.hi == i for i, r in enumerate(raw.rows, 1))
            and all(_HAS_ALPHA.search(r.text) for r in raw.rows))


def _looks_like_table(raw: _Raw, min_rows: int, small: bool = True) -> bool:
    if small and _certified_small(raw, min_rows):
        return True
    rows = [r for r in raw.rows if _HAS_ALPHA.search(r.text)]  # results must be words, not stat ints
    if len(rows) < min_rows:
        return False
    raw.rows = rows
    return _monotonic_ratio(rows) >= 0.6


def _is_pseudo_table(raw: _Raw) -> bool:
    """Numbered sequences that are not roll tables: a running header/footer read with its folio
    (>= 3 pages, < 2 rows per page, and the keys are the page numbers); a list where >= half of
    >= 4 rows repeat one text; the numbered clauses of the Open Game License boilerplate."""
    rows, pages = raw.rows, sorted(raw.pages)
    if not rows:
        return True
    if (len(pages) >= 3 and len(rows) / len(pages) < 2 and rows[0].lo >= 2
            and abs(rows[0].lo - pages[0]) <= 10):
        return True
    top = collections.Counter(r.text.strip().lower() for r in rows).most_common(1)[0][1]
    if len(rows) >= 4 and top >= 0.5 * len(rows):
        return True
    return sum(bool(_LEGAL.search(r.text)) for r in rows) >= 2


# --- headings / names -----------------------------------------------------
def _doc_body_size(result: ParseResult) -> float:
    sizes = sorted(b.max_size for pg in result.pages for b in pg.blocks if b.max_size > 0)
    return sizes[len(sizes) // 2] if sizes else 0.0


def _heading_text(t: str, counts: set[int]) -> str | None:
    """A block's text as a heading candidate. One that starts with a number is a table row or a
    stat line, unless it is a count title ('100 TAVERN RUMOURS') whose count is the table's die
    size or row count: then the count is stripped."""
    if not (t and _HAS_ALPHA.search(t) and len(t.split()) <= 10):
        return None
    if _KEY.match(t):
        m = _COUNT_LEAD.match(t)
        if not m or int(m.group(1)) not in counts:
            return None
        t = t[m.end():]
    return t


def _heading_for(result: ParseResult, page_no: int, y_top: float, body: float,
                 x_range: tuple[float, float] | None = None,
                 counts: set[int] | None = None) -> str | None:
    """The lowest large-font block above the table, preferring one that horizontally overlaps
    the table's own column (`x_range`): a page-wide pick takes the heading of the neighbouring
    column or card. Page-wide only when no qualifying block overlaps the column; then of the
    headings level with the lowest one (two cards' or a spread's titles side by side), one on the
    table's half of the page (`_same_half`)."""
    page = next((pg for pg in result.pages if pg.page == page_no), None)
    if page is None or body <= 0:
        return None
    cands = []
    for b in page.blocks:
        if b.max_size >= body * 1.25 and b.bbox[1] < y_top:
            t = _heading_text(_norm(b.text), counts or set())
            if t:
                cands.append((b.bbox, t))
    if not cands:
        return None
    own = [c for c in cands if x_range and c[0][2] >= x_range[0] and c[0][0] <= x_range[1]]
    best = max(own or cands, key=lambda c: c[0][1])
    if x_range and not own and getattr(page, "width", 0):
        best = _same_half(cands, best, x_range, page.width)
    return best[1]


def _same_half(cands: list[tuple[tuple, str]], near: tuple[tuple, str],
               x_range: tuple[float, float], width: float) -> tuple[tuple, str]:
    """`near`, unless it sits on the other half of the page than the table's key column while a
    heading level with it sits on the table's half: then that one (the nearest, if several). Only
    ever a choice between titles printed side by side; a lower or a lone heading stays."""
    mid = width / 2
    right = x_range[0] >= mid
    same = [c for c in cands if _same_line((c[1], *c[0]), (near[1], *near[0]))
            and ((c[0][0] + c[0][2]) / 2 >= mid) == right]
    if not same or near in same:
        return near
    return min(same, key=lambda c: (max(0.0, c[0][0] - x_range[1], x_range[0] - c[0][2]),
                                    -c[0][1]))


_DIE_PREFIX = re.compile(r"^\s*(?:1?d\d+\b[\s:.\-]*)+", re.IGNORECASE)


def _clean_table_name(s: str | None) -> str | None:
    """Tidy a heading picked as a table name: drop a repeated two-column header, strip a
    leading die token ('d100 Magic Item' -> 'Magic Item'), reject garbled/non-word headings."""
    if not s:
        return None
    s = re.sub(r"\s+", " ", _norm(s)).strip()
    toks = s.split()
    if len(toks) >= 2 and len(toks) % 2 == 0 and toks[:len(toks) // 2] == toks[len(toks) // 2:]:
        s = " ".join(toks[:len(toks) // 2])          # 'd20 Type d20 Type' -> 'd20 Type'
    s = _DIE_PREFIX.sub("", s).strip(" :.-")
    if len(s) > 60 or not re.search(r"[A-Za-z]{2,}", s):
        return None
    if sum(c.isalpha() or c.isspace() for c in s) < 0.6 * len(s):  # mostly symbols/digits -> garbled
        return None
    return s or None


_FILE_NOISE = re.compile(r"\b(v?\d+(?:\.\d+)+|d100|d20|d12|d10|d8|d6|list|table|final|"
                         r"compressed|spread|digital|print|hq|high quality)\b", re.IGNORECASE)


def _name_from_file(source_pdf: str) -> str:
    stem = source_pdf.rsplit("/", 1)[-1].rsplit(".", 1)[0]
    stem = re.sub(r"[_\-]+", " ", stem)
    stem = _FILE_NOISE.sub(" ", stem)
    return re.sub(r"\s+", " ", stem).strip(" -") or "Roll Table"


def _file_table_name(source_pdf: str, die: str) -> str:
    """Name of a table without a heading of its own: '<file title> (1dN)'."""
    return f"{_name_from_file(source_pdf)} ({die})"


def _table_id(source_pdf: str, name: str, page: int) -> str:
    return f"{file_slug(source_pdf)}-table-{slugify(name)[:40]}-p{page}"


def _merged_row(rows: list[TableRow], faces: int) -> bool:
    """Some row holds the key of a row missing after it, followed by text ('Office latrine 63-64
    Pantry', 'seeker 8 An NPC'): that key was read inside the row instead of in the key column,
    so two results share one row and a roll on either returns both."""
    for i, r in enumerate(rows):
        nxt = rows[i + 1].lo if i + 1 < len(rows) else faces + 1
        if r.hi <= 0 or r.hi < r.lo:          # '00' / '99-00' read as 0: nothing follows it
            continue
        for k in range(r.hi + 1, min(nxt, r.hi + 1 + _MAX_GAP)):
            if re.search(rf"(?<![\w.,/+-]){k}(?:\s*-\s*\d{{1,3}})?[\s:.)]+[A-Za-z]", r.text):
                return True
    return False


def _to_entity(raw: _Raw, result: ParseResult, source_pdf: str, body: float,
               needs_review: bool) -> Entity:
    for r in raw.rows:
        r.text = _clean_result(r.text)
    pages = sorted(raw.pages)
    die = _die_of(raw)
    counts = {int(die[2:]), len(raw.rows)}
    heading = _clean_table_name(
        _heading_for(result, pages[0], raw.y_top, body, raw.x_range, counts))
    name = heading or _file_table_name(source_pdf, die)
    gappy = (_monotonic_ratio(raw.rows) < 0.95 or (raw.hi - raw.lo + 1) > len(raw.rows) * 2
             or _merged_row(raw.rows, int(die[2:])))
    raw_span = "\n".join(
        (f"{r.lo}" if r.lo == r.hi else f"{r.lo}-{r.hi}") + f"  {r.text}" for r in raw.rows)
    body_text = f"{name}. " + " ".join(r.text for r in raw.rows)
    return Entity(
        id=_table_id(source_pdf, name, pages[0]), name=name, kind="table",
        source_pdf=source_pdf, pages=pages, die=die, rows=raw.rows,
        raw_span=raw_span, body_text=body_text[:6000],
        needs_review=needs_review or gappy)


# --- public: detect real tables -------------------------------------------
def segment_tables(result: ParseResult, source_pdf: str,
                   claimed_pages: set[int] | None = None, cfg=None) -> list[Entity]:
    tcfg = getattr(cfg, "tables", None)
    min_rows = getattr(tcfg, "min_rows", _MIN_ROWS_DEFAULT)
    emit_embedded = getattr(tcfg, "emit_embedded", True)
    small = getattr(tcfg, "small_with_die_header", True)
    claimed_pages = claimed_pages or set()
    body = _doc_body_size(result)

    raws: list[_Raw] = []
    for page in result.pages:
        toks = _tokens(page)
        bands = _number_bands(toks)
        right = getattr(page, "width", 0) or 612.0
        cols = _columns(toks, bands)
        anchors = [_band_anchor(col) for col in cols]
        _reclaim_overflow(cols, anchors)
        for (_, col_hi), col, band_x in zip(_column_bounds(bands), cols, anchors, strict=True):
            if band_x is None:
                continue
            for raw in _walk_column(col, band_x, page.page):
                raw.x_range = (band_x - _HEAD_PAD, min(col_hi, right))
                raws.append(raw)
    raws = _stitch(raws)

    out: list[Entity] = []
    for raw in raws:
        if not _looks_like_table(raw, min_rows, small) or _is_pseudo_table(raw):
            continue
        embedded = bool(raw.pages & claimed_pages)
        if embedded and not emit_embedded:
            continue
        out.append(_to_entity(raw, result, source_pdf, body, needs_review=embedded))
    if len(out) == 1 and out[0].name != _file_table_name(source_pdf, out[0].die):
        # a single-table file (a D100 list): its file title names the table too ('Camp (1d100)'
        # stays findable once the page heading 'CAMP' names it)
        out[0].aliases = [_file_table_name(source_pdf, out[0].die)]
    return out


# --- public: link a numbered catalogue ------------------------------------
_CATALOGUE_FILE = re.compile(r"(^|/)\s*100\b|deck of|catalogue|catalog|\btable\b|\brandom\b",
                             re.IGNORECASE)


def synthesize_catalogue_tables(source_pdf: str, entities: list[Entity], cfg=None) -> list[Entity]:
    """A '100 X' item/spell book (already ingested as entities) -> one d100 RollTable
    whose results LINK to those entities (roll -> a real item)."""
    if not getattr(getattr(cfg, "tables", None), "catalogue", True):
        return []
    min_rows = getattr(getattr(cfg, "tables", None), "min_rows", _MIN_ROWS_DEFAULT)
    cands = [e for e in entities if e.kind in ("item", "spell")]
    if len(cands) < min_rows:
        return []
    numbered = [e for e in cands if _NUM_PREFIX.match(e.name)]
    signal = bool(_CATALOGUE_FILE.search(source_pdf)) or len(numbered) >= 0.5 * len(cands)
    if not signal:
        return []

    def order_key(e: Entity):
        m = _NUM_PREFIX.match(e.name)
        return (int(m.group(1)) if m else 10_000, e.pages[0] if e.pages else 0, e.name)

    ordered = sorted(cands, key=order_key)
    rows = [TableRow(lo=i, hi=i, text=e.name, link=e.id) for i, e in enumerate(ordered, 1)]
    die = _snap_die(len(rows))
    name = f"{_name_from_file(source_pdf)} (roll table)"
    page = ordered[0].pages[0] if ordered[0].pages else 1
    return [Entity(
        id=_table_id(source_pdf, name, page), name=name, kind="table",
        source_pdf=source_pdf, pages=[page], die=die, rows=rows,
        raw_span="\n".join(f"{r.lo}. {r.text}" for r in rows),
        body_text=f"{name}. " + " ".join(r.text for r in rows)[:6000],
        extra={"catalogue": True})]
