"""Entity schema — one row per creature / spell / item / subclass / feat.

Design rules (constraints 3 + metadata section of the plan):
  - Unparseable field -> None, never a default value.
  - `raw_span` is the verbatim extracted text; it is the ONLY source for rendering.
  - `provenance` (digital|ocr_derived) + `needs_review` travel with every entity.
Faceted fields (kind, cr, type, size, spell_level, school, rarity) are first-class so
they can be filtered in SQL; everything else parsed lives in the same row.
"""
from __future__ import annotations

from pydantic import BaseModel, Field

KINDS = ("creature", "spell", "item", "subclass", "feat", "table", "unknown")

BBox = tuple[float, float, float, float]


class NamedText(BaseModel):
    name: str
    text: str


class TableRow(BaseModel):
    """One roll-table entry: verbatim result text for the roll range [lo, hi].
    `link` is the id of another Entity when a catalogue row points at a real item/creature."""
    lo: int
    hi: int
    text: str
    link: str | None = None


class Entity(BaseModel):
    id: str                       # stable slug: {file}-{kind}-{nameslug}-p{page}
    name: str
    kind: str = "unknown"
    source_pdf: str = ""
    pages: list[int] = Field(default_factory=list)
    bbox: BBox | None = None      # region on the first page (for --show-source)
    provenance: str = "digital"   # digital | ocr_derived
    needs_review: bool = False

    raw_span: str = ""            # verbatim text — source of truth for rendering
    body_text: str = ""          # descriptive text for semantic search
    aliases: list[str] = Field(default_factory=list)

    # --- creature statblock (None when unparsed) ---
    size: str | None = None
    type: str | None = None       # creature type: dragon, fey, undead, ...
    alignment: str | None = None
    ac: int | None = None
    ac_text: str | None = None
    hp: int | None = None
    hp_text: str | None = None
    speeds: dict[str, str] | None = None
    abilities: dict[str, int] | None = None  # STR DEX CON INT WIS CHA
    saves: str | None = None
    skills: str | None = None
    senses: str | None = None
    languages: str | None = None
    cr: float | None = None       # numeric for faceting (1/8 -> 0.125)
    cr_text: str | None = None
    traits: list[NamedText] = Field(default_factory=list)
    actions: list[NamedText] = Field(default_factory=list)
    legendary: list[NamedText] = Field(default_factory=list)
    reactions: list[NamedText] = Field(default_factory=list)

    # --- spell ---
    spell_level: int | None = None    # 0 = cantrip
    school: str | None = None
    casting_time: str | None = None
    spell_range: str | None = None
    components: str | None = None
    duration: str | None = None

    # --- item ---
    item_type: str | None = None
    rarity: str | None = None
    attunement: bool | None = None

    # --- feat / subclass ---
    prerequisite: str | None = None
    parent_class: str | None = None

    # --- roll table ---
    die: str | None = None                            # inferred roll formula, e.g. "1d100"
    rows: list[TableRow] = Field(default_factory=list)  # verbatim (roll-range -> result) entries

    extra: dict = Field(default_factory=dict)

    def citation(self) -> str:
        pg = self.pages[0] if self.pages else "?"
        return f"[{self.source_pdf} p.{pg}]"
