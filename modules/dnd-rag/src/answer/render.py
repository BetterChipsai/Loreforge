"""Verbatim statblock renderer.

The default answer path performs NO generation: it returns the extracted text
verbatim (raw_span) with provenance + citation. A structured view is offered for
convenience but the raw span is always the source of truth. Phase 4 adds the
missing-field logic and the optional guarded LLM.
"""
from __future__ import annotations

from src.ingest.entities import Entity

_ABIL_ORDER = ("STR", "DEX", "CON", "INT", "WIS", "CHA")


def render_statblock(ent: Entity, structured: bool = False) -> str:
    header = f"{ent.name}  {ent.citation()}"
    flags = []
    if ent.provenance == "ocr_derived":
        flags.append("ocr_derived — provenance weaker, verify against source")
    if ent.needs_review:
        flags.append("needs_review — some fields unparsed")
    banner = ("  [" + "; ".join(flags) + "]") if flags else ""
    if not structured:
        return f"{header}{banner}\n\n{ent.raw_span}"

    if ent.kind == "table":
        lines = [header + banner, ""]
        if ent.die:
            lines.append(f"Roll {ent.die}")
        for r in ent.rows:
            key = f"{r.lo}" if r.lo == r.hi else f"{r.lo}-{r.hi}"
            lines.append(f"  {key}  {r.text}")
        return "\n".join(lines)

    lines = [header + banner, ""]
    if ent.type:
        lines.append(f"{ent.size or ''} {ent.type}, {ent.alignment or ''}".strip())
    if ent.ac_text:
        lines.append(f"Armor Class {ent.ac_text}")
    if ent.hp_text:
        lines.append(f"Hit Points {ent.hp_text}")
    if ent.speeds:
        lines.append("Speed " + ", ".join(f"{v}" if k == "walk" else f"{k} {v}"
                                           for k, v in ent.speeds.items()))
    if ent.abilities:
        lines.append(" ".join(f"{a} {ent.abilities.get(a, '—')}" for a in _ABIL_ORDER))
    for label, val in (("Saving Throws", ent.saves), ("Skills", ent.skills),
                       ("Senses", ent.senses), ("Languages", ent.languages),
                       ("Challenge", ent.cr_text)):
        if val:
            lines.append(f"{label} {val}")
    for title, group in (("Traits", ent.traits), ("Actions", ent.actions),
                         ("Legendary Actions", ent.legendary), ("Reactions", ent.reactions)):
        if group:
            lines.append(f"\n{title}")
            for e in group:
                lines.append(f"  {e.name}. {e.text}")
    return "\n".join(lines)


def field_lookup(ent: Entity, field_query: str) -> str | None:
    """Answer a specific-field probe (e.g. 'swim speed'); None if the field is absent.
    Returns the explicit 'not listed' phrasing so the answer layer never fabricates."""
    q = field_query.lower()
    if "swim" in q and "speed" in q:
        if ent.speeds and "swim" in ent.speeds:
            return f"swim {ent.speeds['swim']}"
        return "The statblock lists no swim speed."
    if "fly" in q and "speed" in q:
        if ent.speeds and "fly" in ent.speeds:
            return f"fly {ent.speeds['fly']}"
        return "The statblock lists no fly speed."
    return None
