"""Answer layer: turn a natural-language query into a grounded, cited answer.

Routes to one of: verbatim statblock (entity request), specific-field probe,
faceted/filtered list, disambiguation pick-list, or an explicit refusal. This
path performs NO generation — it returns extracted spans. `answer_query` still
accepts `llm` (the CLI's --llm flag); it has no effect.
"""
from __future__ import annotations

import re
import sqlite3
from dataclasses import dataclass, field

import numpy as np
import pyarrow as pa

from src.answer.render import field_lookup, render_statblock
from src.config import Config
from src.index import db
from src.ingest.entities import Entity
from src.logging_setup import get_logger
from src.retrieve.cascade import Resolution, Resolver
from src.retrieve.search import Index

log = get_logger(__name__)

_CR_RANGE = re.compile(r"\bcr\s*(\d+(?:/\d+)?)\s*(?:-|–|to)\s*(\d+(?:/\d+)?)", re.IGNORECASE)
_CR_ONE = re.compile(r"\bcr\s*(\d+(?:/\d+)?)\b", re.IGNORECASE)
# Query-side creature-type vocabulary: canonical 5e type <- the noun and adjective forms a
# request uses ('fiendish', 'draconic', 'faerie'). Generic SRD taxonomy, nothing book-specific.
_TYPE_WORDS = {
    "aberration": r"aberrations?|aberrant",
    "beast": r"beasts?|bestial",
    "celestial": r"celestials?",
    "construct": r"constructs?",
    "dragon": r"dragons?|draconic",
    "elemental": r"elementals?",
    "fey": r"fey|faeries?|fae",
    "fiend": r"fiends?|fiendish",
    "giant": r"giants?",
    "humanoid": r"humanoids?",
    "monstrosity": r"monstrosit(?:y|ies)|monstrous",
    "ooze": r"oozes?",
    "plant": r"plants?",
    "undead": r"undead",
    "swarm": r"swarms?",
}
_TYPE_WORD_RE = [(t, re.compile(rf"\b(?:{p})\b", re.IGNORECASE)) for t, p in _TYPE_WORDS.items()]
# Noun forms that also work as a noun adjunct in a creature name ('Giant Spider', 'Dragon
# Turtle'); adjective forms (fey, undead, celestial, fiendish, ...) always stay a type facet.
_NOUN_FORM = re.compile(r"(?:dragons?|giants?|beasts?|fiends?|constructs?|oozes?|plants?|"
                        r"swarms?|humanoids?|aberrations?|monstrosit(?:y|ies))", re.IGNORECASE)
# Request / filler words that never form a creature name with the type word before them.
_FILLER_WORDS = frozenset("""
a an the and or of for to in on with at by from my our your their his her its some any me us
we i you it this that these those one ones something someone suggest recommend give need want
looking look find show get please party players player group table campaign session game games
encounter encounters boss bosses fight fights battle enemy enemies foe foes creature creatures
monster monsters npc npcs thing things idea ideas option options good cool interesting nice
great fun new random roll rolled rolling another other others different more else instead
could would should can will be is are was like kind type sort
cr challenge level lvl tier""".split())
# Type words listed as alternatives ('dragons and giants', 'undead or fiends') — unless the
# request stacks them on one creature first ('both fey and draconic', 'a dragon that is undead').
_COORDINATOR = re.compile(r"[,&/+]|\b(?:and|or|nor|plus|vs|versus)\b", re.IGNORECASE)
_ALL_OF_CUE = re.compile(r"\b(?:both|also|that|which|who|whose|is|are|that's|who's)\b",
                         re.IGNORECASE)
_FIELD_PROBE = re.compile(
    r"(swim|fly|climb|burrow|walk)\s+speed|"
    r"\b(armou?r class|hit points|challenge|speed)\b", re.IGNORECASE)


def _cr_val(s: str) -> float:
    num, *den = s.split("/")
    return float(num) / float(den[0]) if den else float(num)


@dataclass
class Answer:
    kind: str                       # statblock | field | faceted | disambiguation | not_found
    text: str
    stage: str = ""
    entity: Entity | None = None
    citation: str | None = None
    resolved_from: str | None = None
    candidates: list = field(default_factory=list)
    data: dict = field(default_factory=dict)


_LIST_INTENT = re.compile(
    r"\b(creatures?|monsters?|npcs?|list|all|every|which|any|show me all)\b|with (a|an) ",
    re.IGNORECASE)


def _is_faceted(query: str, facet: dict) -> bool:
    # a CR range is a strong filter signal; otherwise require explicit list intent
    if facet.get("cr_min") is not None and facet.get("cr_max") is not None \
            and facet["cr_min"] != facet["cr_max"]:
        return True
    if (facet.get("cr_min") is not None or facet.get("type")) and _LIST_INTENT.search(query):
        return True
    return False


def answer_query(cfg: Config, index: Index, resolver: Resolver, query: str,
                 llm: bool = False, pick: int | None = None) -> Answer:
    # specific-field probe? ("swim speed of X", "what is X's swim speed") — check first
    probe = _parse_field_probe(query)
    if probe and probe["entity_query"]:
        return _field_answer(resolver, probe, pick)

    # faceted query? (CR range, or list-intent + type) — must not swallow entity names
    facet = _parse_facets(query, index.con)
    if _is_faceted(query, facet):
        return _faceted(cfg, index, query, facet)

    # entity request -> cascade
    res = resolver.resolve(query)
    if pick is not None and res.candidates and 1 <= pick <= len(res.candidates):
        chosen = res.candidates[pick - 1].entity
        return _statblock_answer(chosen, res.stage, resolved_from=res.core)
    return _from_resolution(res)


def _from_resolution(res: Resolution) -> Answer:
    if res.decision == "answer" and res.top:
        return _statblock_answer(res.top.entity, res.stage, res.resolved_from)
    if res.decision == "disambiguate":
        lines = [res.message, ""]
        for i, c in enumerate(res.candidates, 1):
            lines.append(f"  {i}. {c.entity.name}  {c.entity.citation()}  "
                         f"(CR {c.entity.cr if c.entity.cr is not None else '—'})")
        lines.append("\nPick a number (--pick N) to see its statblock.")
        return Answer("disambiguation", "\n".join(lines), stage=res.stage,
                      candidates=res.candidates,
                      data={"candidates": [c.entity.name for c in res.candidates]})
    return Answer("not_found", res.message, stage="not_found",
                  candidates=res.candidates,
                  data={"nearest": [c.entity.name for c in res.candidates]})


def _statblock_answer(ent: Entity, stage: str, resolved_from: str | None) -> Answer:
    header = ""
    if resolved_from and resolved_from.lower() != ent.name.lower():
        header = f"(Resolved '{resolved_from}' → {ent.name} via {stage}.)\n\n"
    text = header + render_statblock(ent)
    return Answer("statblock", text, stage=stage, entity=ent, citation=ent.citation(),
                  resolved_from=resolved_from,
                  data={"name": ent.name, "citation": ent.citation(),
                        "provenance": ent.provenance, "needs_review": ent.needs_review})


# --- field probe ----------------------------------------------------------
def _parse_field_probe(query: str):
    m = _FIELD_PROBE.search(query)
    if not m:
        return None
    field_str = m.group(0)
    # entity = query with the field phrase and filler removed
    ent_q = re.sub(_FIELD_PROBE, "", query)
    ent_q = re.sub(r"\b(what\s+is|what's|the|of|for|'s|is|does|have|a|an|list[s]?)\b",
                   " ", ent_q, flags=re.IGNORECASE)
    ent_q = re.sub(r"[^\w\s'-]", " ", ent_q).strip()
    return {"field": field_str.lower(), "entity_query": ent_q}


def _field_answer(resolver, probe, pick) -> Answer:
    res = resolver.resolve(probe["entity_query"])
    ent = None
    if res.decision == "answer" and res.top:
        ent = res.top.entity
    elif pick is not None and res.candidates and 1 <= pick <= len(res.candidates):
        ent = res.candidates[pick - 1].entity
    if ent is None:
        return _from_resolution(res)
    val = field_lookup(ent, probe["field"])
    if val is None:
        val = f"The statblock does not list '{probe['field']}'."
    return Answer("field", f"{ent.name} {probe['field']}: {val}  {ent.citation()}",
                  stage=res.stage, entity=ent, citation=ent.citation(),
                  data={"entity": ent.name, "field": probe["field"], "value": val,
                        "citation": ent.citation()})


# --- faceted --------------------------------------------------------------
def _parse_facets(query: str, con: sqlite3.Connection | None = None) -> dict:
    """CR range/one + creature types. `types` lists every requested type in query order;
    `type` (the first) is kept for single-type callers; `any_type` marks types listed as
    alternatives ('dragons and giants') rather than stacked on one creature ('a fey dragon').
    `con` enables the library-derived rules of type_mentions; without it every type word is
    a facet."""
    facet: dict = {}
    if m := _CR_RANGE.search(query):
        facet["cr_min"] = _cr_val(m.group(1))
        facet["cr_max"] = _cr_val(m.group(2))
    elif m := _CR_ONE.search(query):
        facet["cr_min"] = facet["cr_max"] = _cr_val(m.group(1))
    mentions = type_mentions(con, query)
    if types := _facet_types(mentions):
        facet["types"] = types
        facet["type"] = types[0]
        hard = [(a, b) for a, b, t, role in mentions if role == "hard" and t in types]
        if len(types) >= 2 and _either_or(query, hard):
            facet["any_type"] = True
    return facet


def parse_creature_types(con: sqlite3.Connection | None, query: str) -> list[str]:
    """Every creature type the query asks for, in query order, adjective forms included ('a
    fiendish construct' -> [fiend, construct]); see type_mentions for the words left out."""
    return _facet_types(type_mentions(con, query))


def type_mentions(con: sqlite3.Connection | None,
                  query: str) -> list[tuple[int, int, str, str]]:
    """(start, end, type, role) of every creature-type word in the query, in query order.
    role 'hard' = a type facet. A type word directly followed by a content word w is decided
    by the LIBRARY's names (no per-book word lists):
    - 'soft' — a noun-form type word some library creature named '<t> … <w>' is NOT of
      ('giant spider': Giant Spider is a beast; 'dragon turtle': Baby Dragon Turtle is a
      beast). Left to semantic ranking, but still a request for creatures.
    - 'name' — the pair is in entry names and none of them is a creature ('faerie fire',
      'fiendish resilience', 'giant strength'): a request for that entry, not for creatures.
    Otherwise it stays hard ('a fey dragon ally', 'a construct guardian'). Without `con`
    every mention is hard."""
    out: list[tuple[int, int, str, str]] = []
    for t, rx in _TYPE_WORD_RE:
        for m in rx.finditer(query):
            out.append((m.start(), m.end(), t, _role(con, t, query, m)))
    return sorted(out)


def _facet_types(mentions: list[tuple[int, int, str, str]]) -> list[str]:
    """Types with a hard mention and no soft one, in order of first mention."""
    soft = {t for *_, t, role in mentions if role == "soft"}
    out: list[str] = []
    for *_, t, role in mentions:
        if role == "hard" and t not in soft and t not in out:
            out.append(t)
    return out


def _either_or(query: str, spans: list[tuple[int, int]]) -> bool:
    """Two consecutive type words joined by a coordinator, with no all-of cue before the last
    of them ('both fey and draconic', 'a dragon that is undead'). Erring towards alternatives
    is the safe side: the pool is then their union and nothing is claimed to be all of them."""
    if _ALL_OF_CUE.search(query[:spans[-1][0]]):
        return False
    return any(_COORDINATOR.search(query[a_end:b_start])
               for (_, a_end), (b_start, _) in zip(spans, spans[1:], strict=False))


def _role(con: sqlite3.Connection | None, t: str, query: str, m: re.Match) -> str:
    if con is None:
        return "hard"
    nxt = re.match(r"\s+([a-z][a-z'-]*)", query[m.end():], re.IGNORECASE)
    if not nxt:
        return "hard"
    word = nxt.group(1).lower()
    if word in _FILLER_WORDS or any(rx.fullmatch(word) for _, rx in _TYPE_WORD_RE):
        return "hard"
    stem = re.sub(r"(?<!s)s$", "", re.sub(r"ies$", "y", word))
    if _NOUN_FORM.fullmatch(m.group(0)) and _names_other_type(con, t, stem):
        return "soft"
    if _names_only_non_creatures(con, m.group(0).lower(), stem):
        return "name"
    return "hard"


def _names_other_type(con: sqlite3.Connection, t: str, stem: str) -> bool:
    """Some library creature named '<t> … <stem>' is not of type `t` (the type word is used
    like a size adjective / compound-name part)."""
    pair = re.compile(rf"{t}.*\s{re.escape(stem)}", re.IGNORECASE | re.DOTALL)
    named = [type_ for _, name, type_, _ in creature_rows(con) if pair.search(name)]
    return any(not (type_ and t in type_.lower()) for type_ in named)


def _names_only_non_creatures(con: sqlite3.Connection, word: str, stem: str) -> bool:
    """Entry names hold the phrase '<word> <stem…>' and none of those entries is a creature
    (FTS phrase match on the name column — an index lookup, not a scan)."""
    try:
        kinds = {r[0] for r in con.execute(
            "SELECT e.kind FROM entities_fts f JOIN entities e ON e.id = f.entity_id "
            "WHERE entities_fts MATCH ?", (f'name : "{word} {stem}"*',))}
    except sqlite3.Error as exc:            # a query FTS can't parse: keep the type facet
        log.debug("name phrase lookup failed for %r: %s", f"{word} {stem}", exc)
        return False
    return bool(kinds) and "creature" not in kinds


_CREATURE_ROWS: tuple | None = None   # (connection, db version, rows) — one cached scan


def creature_rows(con: sqlite3.Connection) -> list[tuple[str, str, str | None, float | None]]:
    """(id, name, type, cr) of every creature: the library scan behind the soft-type rule and
    the suggestion pool's typed candidates. A scan costs ~0.5 s on a bind-mounted index, so it
    is cached for the connection and reloaded only when the database has changed since."""
    global _CREATURE_ROWS
    version = (con.execute("PRAGMA data_version").fetchone()[0], con.total_changes)
    cached = _CREATURE_ROWS
    if cached is not None and cached[0] is con and cached[1] == version:
        return cached[2]
    rows = [(r[0], r[1], r[2], r[3]) for r in con.execute(
        "SELECT id, name, type, cr FROM entities WHERE kind='creature'")]
    _CREATURE_ROWS = (con, version, rows)
    return rows


def vector_text(e: Entity) -> str:
    """The text ingest embedded as an entity's body vector."""
    return e.body_text or e.raw_span[:2000] or e.name


def stored_body_vectors(index: Index, ids: list[str]) -> dict[str, np.ndarray]:
    """Body vectors the index already holds for `ids` (vector table `body`). Ingest embedded
    vector_text — what a re-encode would use — so these score exactly, without a CPU encode
    of every candidate. Ids the store lacks (or a store that can't be read) are left out."""
    table = getattr(getattr(index, "vs", None), "tables", {}).get("body")
    out: dict[str, np.ndarray] = {}
    if table is None:
        return out
    for i in range(0, len(ids), 500):
        chunk = ids[i:i + 500]
        where = ",".join("'" + x.replace("'", "''") + "'" for x in chunk)
        try:
            rows = (table.search().where(f"entity_id IN ({where})")
                    .select(["entity_id", "vector"]).limit(2 * len(chunk)).to_arrow())
        except Exception as exc:  # noqa: BLE001 — the caller encodes what is missing
            log.warning("stored body vectors unavailable (%s); encoding instead", exc)
            return out
        if not rows.num_rows:
            continue
        col = rows.column("vector").combine_chunks()
        flat = col.flatten() if pa.types.is_fixed_size_list(col.type) else None
        if flat is None or col.null_count or flat.null_count:
            # a store this code didn't write (null or ragged vectors): row by row
            for r in rows.to_pylist():
                out[r["entity_id"]] = np.asarray(r["vector"], dtype=np.float32)
        else:                                # one block per chunk, not a Python list per row
            out.update(zip(rows.column("entity_id").to_pylist(),
                           flat.to_numpy().reshape(rows.num_rows, -1).astype(np.float32),
                           strict=True))
    return out


def body_vectors(index: Index, ents: list[Entity]) -> np.ndarray:
    """Body vectors for `ents` in order: stored ones, encoding only what the store lacks."""
    vecs = stored_body_vectors(index, [e.id for e in ents])
    missing = [e for e in ents if e.id not in vecs]
    if missing:
        vecs.update(zip((e.id for e in missing),
                        index.emb.encode([vector_text(e) for e in missing]), strict=True))
    return np.stack([vecs[e.id] for e in ents])


def _faceted(cfg, index, query, facet) -> Answer:
    con = index.con
    types = facet.get("types") or [facet.get("type")]
    cands: dict[str, Entity] = {}
    for t in types:                          # any of the requested types (None = no type)
        for c in db.entities_filtered(con, kind="creature", cr_min=facet.get("cr_min"),
                                      cr_max=facet.get("cr_max"), type_=t):
            cands.setdefault(c.id, c)
    ranked = list(cands.values())
    if ranked:
        # entries whose type covers more of the requested types first, then by semantic
        # similarity to the full query
        qv = index.emb.encode_one(query)
        sims = body_vectors(index, ranked) @ qv
        covered = [sum(1 for t in types if t and c.type and t in c.type.lower()) for c in ranked]
        order = sorted(range(len(ranked)), key=lambda i: (-covered[i], -float(sims[i])))
        ranked = [ranked[i] for i in order]
    ranked = ranked[: cfg.retrieve.final_k]
    if not ranked:
        crmn, crmx = facet.get("cr_min"), facet.get("cr_max")
        return Answer("faceted",
                      f"No {' or '.join(t for t in types if t)} creatures"
                      + (f" in CR {crmn}-{crmx}" if crmn is not None else "")
                      + " in your library.",
                      data={"filter": facet, "results": []})
    lines = [f"Matches ({facet}):", ""]
    for i, c in enumerate(ranked, 1):
        lines.append(f"  {i}. {c.name}  CR {c.cr if c.cr is not None else '—'}  "
                     f"{c.type or ''}  {c.citation()}")
    return Answer("faceted", "\n".join(lines),
                  data={"filter": facet,
                        "results": [{"name": c.name, "cr": c.cr, "type": c.type,
                                     "citation": c.citation()} for c in ranked]})
