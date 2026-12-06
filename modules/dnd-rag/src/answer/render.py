"""Verbatim statblock renderer.

No generation: an entity is shown as its extracted text (raw_span) under a header with its
name, citation and provenance flags. `field_lookup` answers a specific-field probe (swim / fly
speed) and says so explicitly when the statblock lists none.
"""
from __future__ import annotations

from src.ingest.entities import Entity


def render_statblock(ent: Entity) -> str:
    header = f"{ent.name}  {ent.citation()}"
    flags = []
    if ent.provenance == "ocr_derived":
        flags.append("ocr_derived — provenance weaker, verify against source")
    if ent.needs_review:
        flags.append("needs_review — some fields unparsed")
    banner = ("  [" + "; ".join(flags) + "]") if flags else ""
    return f"{header}{banner}\n\n{ent.raw_span}"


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
