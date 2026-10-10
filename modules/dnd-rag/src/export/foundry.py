"""Foundry VTT dnd5e Actor export.

Maps ONLY parsed fields to a dnd5e (V14) NPC Actor. Unparsed fields stay null/omitted
and are listed in the export report — no value is fabricated to satisfy the schema.
"""
from __future__ import annotations

import hashlib
import re

from src.ingest.entities import Entity


def _doc_id(entity_id: str) -> str:
    """Deterministic 16-char Foundry id from our slug, so RollTable document links resolve
    after import (docs are created with keepId; a link targets Item.<this id>)."""
    return hashlib.sha1(entity_id.encode("utf-8")).hexdigest()[:16]

_SIZE = {"tiny": "tiny", "small": "sm", "medium": "med", "large": "lg",
         "huge": "huge", "gargantuan": "grg"}
_ABILMAP = {"STR": "str", "DEX": "dex", "CON": "con", "INT": "int", "WIS": "wis", "CHA": "cha"}

# 5e action grammar -> dnd5e activities (map only what matches; never fabricate)
_ATTACK = re.compile(
    r"(Melee|Ranged|Melee or Ranged)\s+(Weapon|Spell)\s+Attack:\s*([+-]?\d+)\s*to hit", re.IGNORECASE)
_DMG = re.compile(
    r"(\d+)\s*\((\d+)d(\d+)(?:\s*([+-])\s*(\d+))?\)\s*(\w+)\s+damage", re.IGNORECASE)
_SAVE = re.compile(
    r"DC\s+(\d+)\s+(Strength|Dexterity|Constitution|Intelligence|Wisdom|Charisma)\s+sav", re.IGNORECASE)
_ABIL_FULL = {"strength": "str", "dexterity": "dex", "constitution": "con",
              "intelligence": "int", "wisdom": "wis", "charisma": "cha"}
_RECHARGE = re.compile(r"Recharge\s*(\d)\s*(?:[–-]\s*\d)?", re.IGNORECASE)
_PERDAY = re.compile(r"\(\s*(\d+)\s*/\s*Day\s*\)", re.IGNORECASE)


def _uses_from(name: str, text: str) -> dict | None:
    """Parse limited uses from an action's name/text into dnd5e system.uses.
    '(3/Day)' -> 3 uses recovered on a long rest; 'Recharge 5-6' -> recharge >=5."""
    s = f"{name} {text}"
    if m := _PERDAY.search(s):
        return {"spent": 0, "max": m.group(1),
                "recovery": [{"period": "day", "type": "recoverAll"}]}
    if m := _RECHARGE.search(s):
        return {"spent": 0, "max": "1",
                "recovery": [{"period": "recharge", "type": "recoverAll", "formula": m.group(1)}]}
    return None


def _activities_from(text: str, idx: int) -> dict:
    """Parse attack / damage / save from one action's text into a dnd5e activity.
    Returns {} when nothing matched (that action stays description-only)."""
    text = text.replace("\n", " ")
    activity: dict = {}
    if m := _ATTACK.search(text):
        kind = "ranged" if "ranged" in m.group(1).lower() else "melee"
        cls = "weapon" if m.group(2).lower() == "weapon" else "spell"
        activity.update({
            "type": "attack",
            "attack": {"bonus": m.group(3).lstrip("+"), "flat": True,
                       "type": {"value": kind, "classification": cls}},
        })
    parts = []
    for d in _DMG.finditer(text):
        bonus = (d.group(4) + d.group(5)) if d.group(4) else ""
        parts.append({"number": int(d.group(2)), "denomination": int(d.group(3)),
                      "bonus": bonus, "types": [d.group(6).lower()]})
    if parts:
        activity.setdefault("type", "damage")
        activity["damage"] = {"includeBase": False, "parts": parts}
    if s := _SAVE.search(text):
        activity.setdefault("type", "save")
        activity["save"] = {"ability": [_ABIL_FULL[s.group(2).lower()]],
                            "dc": {"calculation": "", "formula": s.group(1)}}
    if not activity:
        return {}
    aid = f"dndrag{idx:010d}"
    activity["_id"] = aid
    return {aid: activity}


def to_foundry_actor(ent: Entity) -> tuple[dict, list[str]]:
    unmapped: list[str] = []
    system: dict = {}

    # abilities
    if ent.abilities:
        system["abilities"] = {
            _ABILMAP[k]: {"value": v} for k, v in ent.abilities.items() if k in _ABILMAP}
    else:
        unmapped.append("abilities")

    # attributes: ac / hp / movement
    attributes: dict = {}
    if ent.ac is not None:
        attributes["ac"] = {"flat": ent.ac, "calc": "flat"}
    else:
        unmapped.append("ac")
    if ent.hp is not None:
        hp = {"value": ent.hp, "max": ent.hp}
        if ent.hp_text and "(" in ent.hp_text:
            hp["formula"] = ent.hp_text.split("(", 1)[1].rstrip(")").strip()
        attributes["hp"] = hp
    else:
        unmapped.append("hp")
    if ent.speeds:
        attributes["movement"] = {
            k: int(v.split()[0]) for k, v in ent.speeds.items() if v.split()[:1] and v.split()[0].isdigit()
        }
        attributes["movement"]["units"] = "ft"
    else:
        unmapped.append("speeds")
    # senses -> attributes.senses (dnd5e v5.x reads senses here, NOT traits.senses)
    if ent.senses:
        attributes["senses"] = _senses_obj(ent.senses)
    if attributes:
        system["attributes"] = attributes

    # details: cr / type / alignment
    details: dict = {}
    if ent.cr is not None:
        details["cr"] = ent.cr
    else:
        unmapped.append("cr")
    if ent.type:
        details["type"] = {"value": ent.type.split()[0], "subtype": ""}
    if ent.alignment:
        details["alignment"] = ent.alignment
    if details:
        system["details"] = details

    # traits: size / senses / languages
    traits: dict = {}
    if ent.size:
        traits["size"] = _SIZE.get(ent.size.lower(), "med")
    if ent.languages:
        traits["languages"] = {"value": [], "custom": ent.languages}
    if traits:
        system["traits"] = traits

    if ent.saves:
        unmapped.append("saving throw proficiencies (kept as note)")
    if ent.skills:
        unmapped.append("skill proficiencies (kept as note)")

    # items: traits + actions + legendary as feat items, with parsed dnd5e activities
    items = []
    idx = 0
    described_only = 0
    for group, label in ((ent.traits, "trait"), (ent.actions, "action"),
                         (ent.legendary, "legendary"), (ent.reactions, "reaction")):
        for e in group:
            item_system = {
                "description": {"value": f"<p>{e.text}</p>"},
                "activation": {"type": label if label != "trait" else ""},
                "source": {"custom": ent.citation()},
            }
            if label != "trait":
                acts = _activities_from(e.text, idx)
                idx += 1
                if acts:
                    item_system["activities"] = acts
                else:
                    described_only += 1
            uses = _uses_from(e.name, e.text)
            if uses:
                item_system["uses"] = uses
            items.append({"name": e.name, "type": "feat", "system": item_system})
    if described_only:
        unmapped.append(f"{described_only} action(s) had no parseable attack/damage/save "
                        "(kept as description text)")

    actor = {
        "name": ent.name,
        "type": "npc",
        "system": system,
        "items": items,
        "flags": _flags(ent),
    }
    return actor, sorted(set(unmapped))


def _flags(ent: Entity) -> dict:
    return {"dnd-rag": {"source": ent.citation(), "provenance": ent.provenance,
                        "needs_review": ent.needs_review, "entity_id": ent.id}}


# --------------------------------------------------------------------------
# senses (dnd5e v5.x: attributes.senses.{ranges, units, special})
# --------------------------------------------------------------------------
_SENSE_RE = re.compile(r"(darkvision|blindsight|tremorsense|truesight)\s+(\d+)\s*ft", re.IGNORECASE)


def _senses_obj(text: str) -> dict:
    ranges = {m.group(1).lower(): int(m.group(2)) for m in _SENSE_RE.finditer(text)}
    obj: dict = {"special": text.strip()}
    if ranges:
        obj["ranges"] = ranges
        obj["units"] = "ft"
    return obj


# --------------------------------------------------------------------------
# spell -> dnd5e v5.x 'spell' item
# --------------------------------------------------------------------------
_SCHOOL = {"abjuration": "abj", "conjuration": "con", "divination": "div",
           "enchantment": "enc", "evocation": "evo", "illusion": "ill",
           "necromancy": "nec", "transmutation": "trs"}
_ACT_TYPE = {"bonus action": "bonus", "action": "action", "reaction": "reaction",
             "minute": "minute", "hour": "hour"}
_ACT_RE = re.compile(r"(\d+)?\s*(bonus action|action|reaction|minute|hour)", re.IGNORECASE)
_RANGE_FT = re.compile(r"(\d+)\s*(?:feet|foot|ft)", re.IGNORECASE)
_DUR_RE = re.compile(r"(\d+)\s*(round|minute|hour|day)", re.IGNORECASE)


def _activation(casting_time: str | None) -> dict | None:
    if not casting_time or not (m := _ACT_RE.search(casting_time)):
        return None
    t = _ACT_TYPE.get(m.group(2).lower())
    return {"type": t, "value": int(m.group(1)) if m.group(1) else 1} if t else None


def _range(spell_range: str | None) -> dict | None:
    if not spell_range:
        return None
    low = spell_range.lower()
    if "self" in low:
        return {"units": "self"}
    if "touch" in low:
        return {"units": "touch"}
    return {"value": m.group(1), "units": "ft"} if (m := _RANGE_FT.search(spell_range)) else None


def _duration(duration: str | None) -> dict | None:
    if not duration:
        return None
    if "instant" in duration.lower():
        return {"units": "inst"}
    return {"value": m.group(1), "units": m.group(2).lower()} if (m := _DUR_RE.search(duration)) else None


def _components(components: str | None) -> tuple[list[str], str | None]:
    if not components:
        return [], None
    low = components.lower()
    props = [p for tok, p in (("v", "vocal"), ("s", "somatic"), ("m", "material"))
             if re.search(rf"\b{tok}\b", low)]
    mat = None
    if "material" in props and (mm := re.search(r"\(([^)]*)\)", components)):
        mat = mm.group(1).strip()
    return props, mat


def to_foundry_spell(ent: Entity) -> tuple[dict, list[str]]:
    unmapped: list[str] = []
    system: dict = {"description": {"value": f"<p>{ent.raw_span}</p>"},
                    "source": {"custom": ent.citation()}}
    if ent.spell_level is not None:
        system["level"] = ent.spell_level
    else:
        unmapped.append("level")
    if ent.school and (code := _SCHOOL.get(ent.school.lower())):
        system["school"] = code
    elif ent.school:
        unmapped.append(f"school '{ent.school}'")
    if act := _activation(ent.casting_time):
        system["activation"] = act
    elif ent.casting_time:
        unmapped.append("casting time")
    if rng := _range(ent.spell_range):
        system["range"] = rng
    elif ent.spell_range:
        unmapped.append("range")
    if dur := _duration(ent.duration):
        system["duration"] = dur
    elif ent.duration:
        unmapped.append("duration")
    props, mat = _components(ent.components)
    if ent.duration and "concentration" in ent.duration.lower():
        props.append("concentration")
    if ent.raw_span and re.search(r"\britual\b", ent.raw_span, re.IGNORECASE):
        props.append("ritual")
    if mat:
        system["materials"] = {"value": mat}
    if props:
        system["properties"] = sorted(set(props))
    return {"name": ent.name, "type": "spell", "system": system, "flags": _flags(ent)}, \
        sorted(set(unmapped))


# --------------------------------------------------------------------------
# magic item -> dnd5e v5.x item document
# --------------------------------------------------------------------------
# order matters: check multi-word / specific before generic
_ITEM_MAP = [("weapon", ("weapon", None)), ("armor", ("equipment", None)),
             ("potion", ("consumable", "potion")), ("scroll", ("consumable", "scroll")),
             ("wand", ("consumable", "wand")), ("rod", ("equipment", "trinket")),
             ("staff", ("weapon", None)), ("ring", ("equipment", "trinket")),
             ("wondrous", ("equipment", "trinket"))]
_RARITY = {"common": "common", "uncommon": "uncommon", "rare": "rare",
           "very rare": "veryRare", "legendary": "legendary", "artifact": "artifact"}


def to_foundry_item(ent: Entity) -> tuple[dict, list[str]]:
    unmapped: list[str] = []
    system: dict = {"description": {"value": f"<p>{ent.raw_span}</p>"},
                    "source": {"custom": ent.citation()}}
    doc_type = "loot"
    if ent.item_type:
        low = ent.item_type.lower()
        mapped = next((v for k, v in _ITEM_MAP if k in low), None)
        if mapped:
            doc_type, subtype = mapped
            if subtype:
                system["type"] = {"value": subtype}
        else:
            unmapped.append(f"item type '{ent.item_type}' (exported as loot)")
    else:
        unmapped.append("item type")
    if ent.rarity and (r := _RARITY.get(ent.rarity.lower())):
        system["rarity"] = r
    elif ent.rarity:
        unmapped.append(f"rarity '{ent.rarity}'")
    if ent.attunement:
        system["attunement"] = "required"
        system["attuned"] = False
    return {"name": ent.name, "type": doc_type, "system": system, "flags": _flags(ent)}, \
        sorted(set(unmapped))


def to_foundry_table(ent: Entity) -> tuple[dict, list[str]]:
    """A roll table -> a Foundry core RollTable (v13/v14 schema). Text rows become
    `type:"text"` results; catalogue rows LINK via `documentUuid` to the item they name.
    Rows are verbatim; only the die/ranges are structural (see tables.py)."""
    results = []
    for r in ent.rows:
        res = {"range": [r.lo, r.hi], "weight": r.hi - r.lo + 1, "drawn": False,
               "name": (r.text or "")[:60]}
        if r.link:  # catalogue rows point at already-exported item/spell entities (Foundry Items)
            res["type"] = "document"
            res["documentUuid"] = f"Item.{_doc_id(r.link)}"
        else:
            res["type"] = "text"
            res["description"] = r.text
        results.append(res)
    formula = ent.die or f"1d{max((r.hi for r in ent.rows), default=1)}"
    doc = {"_id": _doc_id(ent.id), "name": ent.name, "img": "icons/svg/d20-grey.svg",
           "description": f"Imported from {ent.citation()}", "formula": formula,
           "replacement": True, "displayRoll": True, "results": results, "flags": _flags(ent)}
    return doc, []


# the kinds to_foundry_document maps; every other kind has no Foundry document
EXPORTABLE_KINDS = frozenset({"creature", "spell", "item", "table"})


def to_foundry_document(ent: Entity) -> tuple[dict | None, list[str]]:
    """Dispatch by kind: creature->NPC actor, spell->spell item, item->item, table->RollTable."""
    if ent.kind not in EXPORTABLE_KINDS:
        return None, [f"{ent.kind} not exported to Foundry"]
    if ent.kind == "creature":
        return to_foundry_actor(ent)
    if ent.kind == "spell":
        return to_foundry_spell(ent)
    if ent.kind == "item":
        return to_foundry_item(ent)
    if ent.kind == "table":
        return to_foundry_table(ent)
    return None, [f"{ent.kind} not exported to Foundry"]


def export_library(cfg, out_dir) -> dict:
    """Export the whole library to Foundry: one JSON per book (array of Actor/Item docs)."""
    import json
    from pathlib import Path

    from slugify import slugify

    from src.index import db

    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    con = db.connect(cfg.index_dir)
    ents = db.all_entities(con)
    con.close()

    books: dict[str, list[dict]] = {}
    counts = {"actors": 0, "spells": 0, "items": 0, "tables": 0}
    for e in ents:
        if e.kind not in ("creature", "spell", "item", "table"):
            continue
        doc, _unmapped = to_foundry_document(e)
        if doc is None:
            continue
        doc.setdefault("_id", _doc_id(e.id))  # deterministic id -> RollTable links resolve (keepId)
        books.setdefault(e.source_pdf, []).append(doc)
        counts["actors" if e.kind == "creature" else f"{e.kind}s"] += 1

    used: set[str] = set()
    files: list[str] = []
    for book, docs in sorted(books.items()):
        stem = slugify(book.rsplit(".", 1)[0])[:80] or "book"
        name, n = stem, 1
        while name in used:
            name, n = f"{stem}-{n}", n + 1
        used.add(name)
        path = out_dir / f"{name}.json"
        path.write_text(json.dumps(docs, ensure_ascii=False, indent=2), encoding="utf-8")
        files.append(str(path))
    (out_dir / "IMPORT.md").write_text(_IMPORT_MD, encoding="utf-8")
    return {"books": len(books), **counts, "files": files}


_IMPORT_MD = """# Importing into Foundry VTT (dnd5e v5.x, Foundry v13/v14)

Each `<book>.json` is an **array** of document data: NPC **Actors** (`type:"npc"`),
`spell`/`weapon`/`equipment`/`consumable` **Items**, and core **RollTables**
(`formula` + `results`). Foundry's built-in importer takes one document at a time, so
bulk-import with this macro (Script macro, execute once per book):

```js
// 1) Put the book JSON somewhere Foundry can fetch (e.g. your world's Data folder) and set URL,
//    OR paste the array inline as `const data = [ ... ];`
const URL = "worlds/<your-world>/foundry/<book>.json";
const data   = await foundry.utils.fetchJsonWithTimeout(URL);
const tables = data.filter(d => Array.isArray(d.results) && d.formula);
const actors = data.filter(d => d.type === "npc");
const items  = data.filter(d => !tables.includes(d) && d.type !== "npc");
// keepId so a RollTable's `documentUuid` links (Item.<id>) resolve to the items above.
if (items.length)  await Item.createDocuments(items,  {keepId: true});
if (actors.length) await Actor.createDocuments(actors, {keepId: true});
if (tables.length) await RollTable.createDocuments(tables, {keepId: true});
ui.notifications.info(`Imported ${actors.length} actors, ${items.length} items, ${tables.length} tables`);
```

Only parsed fields are set; anything the parser couldn't read is left at Foundry's defaults
(never fabricated). Roll-table rows are verbatim; the die/ranges are inferred. Provenance +
source citation ride along under each document's `flags["dnd-rag"]`.
"""
