"""Grounded suggestion chatbot (multi-turn, corpus-constrained).

The user asks something thematic — "a fairy-like dragon", "magic items for a rogue",
"something tougher" — and gets back WHICH entries in their own library fit, each cited.

Zero-hallucination guarantee (the whole point): the LLM is NEVER allowed to name an
entity. Each turn we retrieve a CLOSED candidate pool from the corpus (hybrid recall plus,
for creature-type requests, every creature of a requested type → facet filter → cosine
relevance floor). The LLM only (a) rewrites a follow-up into a standalone search query, and
(b) PICKS indices from that numbered pool with a one-line reason. Picks are validated to be
in the pool (invented ones dropped); name/stats/citation are rendered from our Entity, never
from LLM text; each reason must pass `drop_unverified` (no number/name absent from that
entry's source), be lexically supported by the entry's own text, and name a creature type the
request asks about, or one stacked on another type word ('a giant ghost'), only where the
creature's own statblock evidences it (not lore), else the entry's deterministic evidence line
replaces it. Entries whose own text evidences every
requested creature type are added deterministically if the LLM skips them, with that evidence
as the reason. Deterministic additions never bring in an entry flagged needs_review, a table
the roll planner can't roll faithfully, or an entry with no evidence for the request; a picked
entry of that sort carries a visible note, and when only such entries evidence the request they
are listed under a header that says they are flagged. An empty pool refuses outright and the
LLM is never called. With no LLM reachable it degrades to retrieval-only (the closest matches
that evidence the request, each with its evidence line).
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field, replace
from functools import lru_cache

import numpy as np

from src.answer import llm
from src.answer.answer import (
    _CR_ONE,
    _CR_RANGE,
    _FILLER_WORDS,
    _parse_facets,
    creature_rows,
    stored_body_vectors,
    type_mentions,
    vector_text,
)
from src.answer.llm import _STOP as _STOPWORDS
from src.answer.llm import _SUPPORT_MIN, drop_unverified
from src.answer.roll import build_plan, collapse_siblings, plan_rows, roll_intent
from src.config import Config
from src.index import db
from src.ingest.entities import Entity
from src.logging_setup import get_logger
from src.retrieve.search import Index

log = get_logger(__name__)

# --- intent detection (local backstop; also the whole story when the LLM is off) ----
_KIND_PATTERNS: list[tuple[re.Pattern, str]] = [
    (re.compile(r"\b(roll ?tables?|rolltables?|random tables?|loot tables?|d100|"
                r"encounters? tables?|rumou?rs?)\b|\btables?\b", re.IGNORECASE), "table"),
    (re.compile(r"\b(spells?|cantrips?)\b", re.IGNORECASE), "spell"),
    (re.compile(r"\b(magic\s+items?|items?|weapons?|armou?rs?|wands?|rods?|staffs?|staves|"
                r"rings?|amulets?|potions?|scrolls?|artifacts?|wondrous|treasures?|loot|gear)\b",
                re.IGNORECASE), "item"),
    (re.compile(r"\bfeats?\b", re.IGNORECASE), "feat"),
    (re.compile(r"\b(subclass(?:es)?|archetypes?)\b", re.IGNORECASE), "subclass"),
    (re.compile(r"\b(creatures?|monsters?|npcs?|beasts?|bosss?|boss|encounters?|"
                r"enemy|enemies|foes?)\b", re.IGNORECASE), "creature"),
]
# Kind words that name more than one kind of entry: an encounter is a creature OR a random
# encounter table; loot / treasure / a reward / a hoard is an item OR a loot table. Unless the
# user says 'table', either kind may serve the request.
_AMBIGUOUS_KINDS: list[tuple[re.Pattern, frozenset[str]]] = [
    (re.compile(r"\bencounters?\b", re.IGNORECASE), frozenset({"creature", "table"})),
    (re.compile(r"\b(loot|treasures?|rewards?|hoards?)\b", re.IGNORECASE),
     frozenset({"item", "table"})),
]
_TABLE_WORD = re.compile(r"\btables?\b", re.IGNORECASE)
_PURPOSE = re.compile(r"\bfor\b", re.IGNORECASE)
_CREATURE_WORDS = next(pat for pat, k in _KIND_PATTERNS if k == "creature")
_WANTS_OTHERS = re.compile(
    r"\b(other|others|another|different|more|else|instead|besides|new ones?)\b", re.IGNORECASE)

# --- unified-chat intent routing: recommend an entity vs answer a question ----------
_SUGGEST_VERB = re.compile(
    r"\b(suggest|recommend|give me|i want|i need|need an?|looking for|ideas?|options?|"
    r"encounter for)\b", re.IGNORECASE)
_SUGGEST_NOUN = re.compile(
    r"\b(boss|encounter|monster|villain|enemy|fight|dungeon|loot|treasure|reward)\b", re.IGNORECASE)
_QUESTION = re.compile(
    r"\b(how|what|what's|whats|why|when|where|who|which|does|do|can|could|should|is|are|"
    r"explain|tell me|rules? for|difference|meaning of)\b", re.IGNORECASE)
_STAT_Q = re.compile(
    r"\b(ac|hp|armou?r class|hit points?|stats?|stat ?block|cr|challenge|speed|saves?|"
    r"abilit(y|ies)|backstory|background|lore|rule)\b", re.IGNORECASE)


def route_intent(message: str) -> str:
    """Route a chat message: 'roll' / 'lookup' (roll on a roll table, or look up the user's own
    roll — roll.py), 'ask' (grounded Q&A over book text) or 'suggest' (entity picks). A roll
    request is checked first ('roll it' is no suggestion). Suggestion verbs win; a themed noun
    ('a scary boss') stays a suggestion; otherwise a question-shaped message is a Q&A and a bare
    phrase defaults to suggestion (prior behavior)."""
    m = message.strip()
    if intent := roll_intent(m):
        return intent
    if _SUGGEST_VERB.search(m):
        return "suggest"
    if _SUGGEST_NOUN.search(m) and not _STAT_Q.search(m):
        return "suggest"
    return "ask" if (m.endswith("?") or _QUESTION.search(m)) else "suggest"

_CONDENSE_SYSTEM = (
    "You rewrite a Dungeon Master's latest chat message into ONE standalone search query "
    "for their D&D homebrew library, using the conversation for context (e.g. 'something "
    "tougher' after 'a fey dragon' -> 'tough powerful fey dragon'). Return ONLY JSON: "
    '{"query": str, "kind": "creature"|"spell"|"item"|"feat"|"subclass"|null, '
    '"cr_min": number|null, "cr_max": number|null, "exclude_shown": bool}. '
    "Never invent creatures, items, or spells — only rephrase the search intent."
)
# {n} = max_suggestions (see _select_system); literal JSON braces are doubled for .format
_SELECT_SYSTEM = (
    "You are a Dungeon Master's assistant. You are given a NUMBERED list of entries from "
    "the user's OWN library. These are the ONLY options — never mention anything not in "
    "the list, and never invent stats. Pick up to {n} entries that fit the request, best "
    "first. Include EVERY entry that fits — do not stop at the single best one. Each entry "
    "may carry a 'Matches:' line saying which parts of the request its own text supports; a "
    "part listed as 'mentioned only in its text' or 'no evidence for' is NOT matched. "
    "When the request combines several features (e.g. two creature types), first pick the "
    "entries whose Matches line covers ALL of them; add entries covering only SOME of them "
    "only if fewer than {n} cover all, and then say in the reason which part they match. "
    "For each pick give ONE short sentence on why it fits, using only what is shown for "
    "that entry; never state a number or proper name that is not shown for that entry. "
    'Return ONLY JSON: {{"picks": [{{"i": <the entry number>, "reason": <one sentence>}}, '
    '...]}}. If none fit, return {{"picks": []}}.'
)

# --- creature-type evidence (multi-type requests) ----------------------------------
# Entity-side words that evidence a creature type in a name, feature name or body: generic
# 5e taxonomy (a golem is a construct, a drake a dragon), nothing book-specific.
_FAMILY = {
    "aberration": r"aberrations?|aberrant",
    "beast": r"beasts?|animals?",
    "celestial": r"celestials?|angels?|angelic|devas?|planetars?",
    "construct": r"constructs?|golems?|automatons?|clockwork",
    "dragon": r"dragons?|drakes?|wyrms?|wyrmlings?|wyverns?|draconic|dracolich",
    "elemental": r"elementals?",
    "fey": r"fey|feywild|faeries?|fairy|fairies|fae|pixies?|sprites?",
    "fiend": r"fiends?|fiendish|demons?|devils?|infernal|abyssal",
    "giant": r"giants?",
    "humanoid": r"humanoids?",
    "monstrosity": r"monstrosit(?:y|ies)",
    "ooze": r"oozes?|slimes?|jell(?:y|ies)|puddings?",
    "plant": r"plants?|treants?|fung(?:us|i|al)|vines?|blights?|myconids?",
    "undead": r"undead|zombies?|skeletons?|skeletal|lich|liches|ghosts?|wraiths?|vampires?|"
              r"ghouls?|spect(?:er|re)s?|revenants?|dracolich|mumm(?:y|ies)|banshees?",
    "swarm": r"swarms?",
}
_FAMILY_RE = {t: re.compile(rf"\b(?:{p})\b", re.IGNORECASE) for t, p in _FAMILY.items()}
_TYPE_FIELD_RE = {t: re.compile(rf"\b{t}", re.IGNORECASE) for t in _FAMILY}
# a family word closing a compound name word: 'Clockdrake', 'Lumidrake', 'Dracofiend'
_COMPOUND = re.compile(r"(?<=[a-z])(?:drakes?|wyrms?|dragons?|fiends?|golems?|giants?)$",
                       re.IGNORECASE)
# name tail that is not the name proper: '(Dragon Form)', 'CR 1/2 (100 XP)', trailing digits
_NAME_TAIL = re.compile(r"\s*(?:\(.*|\bcr\b.*|[^a-z]*)$", re.IGNORECASE)
# feature names that act ON a type rather than show the creature is one ('Turn Undead',
# 'Speak with Beasts and Plants', 'Summon Swarm', 'Fiend Slayer') are not evidence
_ACTS_ON_TYPE = re.compile(
    r"^(turn|speak with|summon|call|detect|ward|protection from|command|control|charm|"
    r"dominate|infuse|smite|repel|banish)\b|\b(slayer|bane|hunter)\b", re.IGNORECASE)
# Adjective forms of a type that say what the creature IS: they may modify a feature's head ('Fey
# Ancestry', 'Undead Fortitude', 'Draconic Senses'). Not the adjectives that mostly say what a
# feature deals or is made of ('Elemental Strike' on a monk, 'Infernal Blast' on a cultist,
# 'Abyssal Trident', 'Fungal Presence' on a dragon). A noun form only counts as the head itself
# ('Swarm'), never as a noun adjunct ('Wild Shape (Dragon Turtle)', 'Giant Strength').
_TYPE_ADJ = re.compile(r"fey|fae|undead|celestial|angelic|fiendish|draconic|aberrant|skeletal",
                       re.IGNORECASE)
_CANON_TYPES = tuple(t for t in _FAMILY if t != "swarm")   # swarm is a form, not a type
# a feature name's main phrase: parentheticals (forms, usage) and anything after a clause
# break or a preposition ('Friend of the Fey', 'Giant Ghosts of the Coast') cut off
_PARENS = re.compile(r"\([^)]*\)?")
_FEATURE_CUT = re.compile(
    r"\s*[,;:.].*$|\s+(?:of|with|from|in|on|against|for|to|and|or|at|into|by|over|under|"
    r"versus|vs)\b.*$", re.IGNORECASE | re.DOTALL)
_FEATURE_MAX_WORDS = 4        # a longer main phrase is a sentence the parser cut, not a name
# a requested type phrase ('fey dragon') predicated of the creature itself: after a copula or
# a demonstrative within the clause ('The Minstyglow Drake is a small, fey dragon', 'These fey
# beasts …'), not 'transform into an ancient elemental dragon' or '… undead animal swarms'
_SELF_PREFIX = r"\b(?:is|are|was|were|this|these)\s+(?:[\w'’-]+,?\s+){0,3}?"
_COPULA = frozenset({"is", "are", "was", "were"})
_NEGATED = re.compile(r"\b(?:not|never|no|nor|neither|hardly)\b|n['’]t\b", re.IGNORECASE)
# a copula's subject that is something the creature has ('Its mount is …', "The hag's familiar")
_POSSESSOR = re.compile(r"^(?:its|his|her|their|our|your|my)$|['’]s$", re.IGNORECASE)

# --- request terms + reason support ---------------------------------------------------
# Words that judge how an entry fits the request rather than describe the entry: a reason's
# lexical support (ground_qa's share, llm._SUPPORT_MIN) is measured without them.
_FIT_WORDS = llm.content_words("fit fits suitable ideal perfect great theme themes request "
                               "requests category categories encounter encounters party "
                               "parties boss bosses")
# Kind words name WHAT is asked for, never its subject ('loot for a goblin' -> goblin).
_KIND_WORDS = frozenset("""table tables rolltable rolltables loot loots treasure treasures
reward rewards hoard hoards item items magic gear spell spells cantrip cantrips feat feats
subclass subclasses archetype archetypes""".split())
_UK_OUR = re.compile(r"(?<=[a-z]{2})our(?=s?\b)")     # 'rumours' ~ 'rumors', 'armour' ~ 'armor'
_POSSESSIVE = re.compile(r"['’]s\b")
_UNROLLABLE = frozenset({"unrollable", "die_conflict", "fragmented"})   # roll.Plan.status
_UNCHECKED = "its rows could not be checked"      # the roll planner failed on the table
_PLANS: tuple | None = None   # (connection, db version, {table id: why it can't be rolled})
_SNIPPET_PLAIN = 220          # untyped request: body head shown to the selector
_SNIPPET_HEAD = 140           # typed request: shorter head ...
_SNIPPET_WINDOW = 70          # ... plus ±70-char windows around evidence the head lacks
_SNIPPET_MAX_WINDOWS = 2


@dataclass
class Turn:
    query: str
    shown_ids: list[str] = field(default_factory=list)


@dataclass
class ChatSession:
    id: str
    turns: list[Turn] = field(default_factory=list)
    last_rolled_id: str | None = None         # the table last rolled on ('roll again')

    def shown(self) -> set[str]:
        s: set[str] = set()
        for t in self.turns:
            s.update(t.shown_ids)
        return s


@dataclass
class Suggestion:
    entity: Entity
    reason: str
    summary: str
    score: float
    tier: int = 0                   # multi-type request: 0/1 evidence for every type, 2-3 less
    relaxed: bool = False           # admitted below min_score (facet_relax): never shown bare
    flagged: bool = False           # listed only because no unflagged entry evidences the request


@dataclass
class SuggestionResult:
    kind: str                       # "suggestion" | "not_found"
    reply: str
    query_used: str
    suggestions: list[Suggestion] = field(default_factory=list)


# --- public entry point -----------------------------------------------------------
def suggest_turn(cfg: Config, index: Index, session: ChatSession, message: str) -> SuggestionResult:
    query, facets, exclude_shown = _plan_query(cfg, index, session, message)
    exclude_ids = session.shown() if exclude_shown else set()

    pool = _retrieve_pool(cfg, index, query, facets, exclude_ids)
    if not pool:
        # No relevant entry in the library — refuse. The LLM is never called here, so
        # there is no path that can fabricate an entity. After a turn's entries were excluded
        # as already shown, the claim covers only the rest of the library.
        session.turns.append(Turn(query=query, shown_ids=[]))
        found = (f"Nothing else in your library matches “{message.strip()}” beyond what was "
                 "already shown" if exclude_ids else
                 f"Nothing in your library matches “{message.strip()}”")
        return SuggestionResult(
            "not_found",
            f"{found}. Try describing it differently — a theme, a creature type, or a CR range.",
            query)

    all_of = not facets.get("any_type")
    suggestions = _select(cfg, pool, message, _types(facets), all_of,
                          phrase=tuple(facets.get("phrase") or ()), terms=_request_terms(query),
                          kind_terms=_kind_terms(query), con=index.con)
    session.turns.append(Turn(query=query, shown_ids=[s.entity.id for s in suggestions]))
    if len(session.turns) > cfg.suggest.history_turns:
        session.turns = session.turns[-cfg.suggest.history_turns:]
    return SuggestionResult(
        "suggestion",
        _reply(suggestions, pool, _all_types(facets), facets, excluded=bool(exclude_ids)),
        query, suggestions)


def _reply(chosen: list[Suggestion], pool: list[Suggestion], types: list[str],
           facets: dict, excluded: bool = False) -> str:
    """Honest header: for a request stacking several types, say how many picks match every
    type — and say so plainly when no close entry does, so partial matches aren't passed off as
    the ask. When entries already shown were excluded, the claim covers only the others. Entries
    listed only because nothing unflagged evidences the request are introduced as flagged."""
    n = len(chosen)
    if len(types) >= 2 and not any(s.tier <= 1 for s in pool):
        text = (f"No {'other ' if excluded else ''}close match in your library is "
                f"{_all_of(types)}{_cr_phrase(facets)}")
        return text + (" — closest partial matches:" if n else ".")
    if not n:
        return "No close fit in your library."
    if all(s.flagged for s in chosen):
        text = (f"Only flagged {'match' if n == 1 else 'matches'} in your library — check "
                f"{'it' if n == 1 else 'each'} against the cited page")
    else:
        text = f"Here {'is' if n == 1 else 'are'} {n} from your library"
    if len(types) >= 2:
        k = sum(1 for s in chosen if s.tier <= 1)
        text += f" ({k} match{'es' if k == 1 else ''} all of: {', '.join(types)})"
    return text + ":"


def _all_of(types: list[str]) -> str:
    if len(types) == 2:
        return f"both {types[0]} and {types[1]}"
    return f"all of {', '.join(types[:-1])} and {types[-1]}"


def _cr_phrase(facets: dict) -> str:
    lo, hi = facets.get("cr_min"), facets.get("cr_max")
    if lo is None and hi is None:
        return ""
    if lo == hi:
        return f" at CR {_fmt_cr(lo)}"
    if hi is None:
        return f" at CR {_fmt_cr(lo)} or higher"
    if lo is None:
        return f" at CR {_fmt_cr(hi)} or lower"
    return f" in CR {_fmt_cr(lo)}–{_fmt_cr(hi)}"


# --- query planning (condense follow-ups; detect facets) --------------------------
_LEAD_FILLER = re.compile(
    r"^\s*(?:(?:please|can you|could you)\s+)?(?:suggest|recommend|give me|show me|find me|"
    r"get me|i want|i need|i'?m looking for|looking for|we need)\b\s*(?:(?:some|me|us)\s+)?",
    re.IGNORECASE)
_TRAIL_FILLER = re.compile(
    r"\s+for (?:my|our|the|a) (?:party|players|group|table|campaign|session|game)\b",
    re.IGNORECASE)
_CR_PHRASE = re.compile(f"{_CR_RANGE.pattern}|{_CR_ONE.pattern}", re.IGNORECASE)


def _retrieval_query(message: str) -> str:
    """Strip request phrasing before embedding ('suggest a fey dragon for my party' -> 'a fey
    dragon'): the filler dilutes the query vector and pushes on-theme entries under the floor."""
    q = _TRAIL_FILLER.sub("", _LEAD_FILLER.sub("", message)).strip(" ?.!")
    return q or message


def _embed_query(query: str) -> str:
    """The search text minus its CR phrase: only the SQL filter can use 'cr 1-4', and in the
    embedded text it lowers every cosine."""
    return re.sub(r"\s{2,}", " ", _CR_PHRASE.sub(" ", query)).strip() or query


def _plan_query(cfg: Config, index: Index, session: ChatSession,
                message: str) -> tuple[str, dict, bool]:
    query = _retrieval_query(message)
    facets: dict = {}
    exclude = bool(_WANTS_OTHERS.search(message))

    # Only condense when there is prior context AND the LLM is reachable; a first turn
    # (or an offline backend) uses the raw message. Condensation only rewrites the SEARCH
    # QUERY + facet hints — it never returns entities.
    if session.turns:
        data = _condense(cfg, session, message)
        if isinstance(data, dict):
            q = data.get("query")
            if isinstance(q, str) and q.strip():
                query = q.strip()
            k = data.get("kind")
            if isinstance(k, str) and k in cfg.suggest.include_kinds:
                facets["kind"] = k
                facets["kinds"] = {k}
            for bound in ("cr_min", "cr_max"):
                v = data.get(bound)
                if isinstance(v, (int, float)):
                    facets[bound] = float(v)
            if data.get("exclude_shown"):
                exclude = True

    local = _local_facets(query if query else message, index.con)
    for key, val in local.items():          # LLM-provided hints win; local fills gaps
        facets.setdefault(key, val)
    return query, facets, exclude


def _condense(cfg: Config, session: ChatSession, message: str):
    history = "\n".join(f"User: {t.query}" for t in session.turns[-cfg.suggest.history_turns:])
    prompt = (f"Conversation so far:\n{history}\n\nLatest user message: {message}\n\n"
              "Standalone search query as JSON:")
    return llm.complete_json(cfg, _CONDENSE_SYSTEM, prompt)


def _local_facets(text: str, con=None) -> dict:
    """CR + creature types (answer.py) + the requested kinds. `kinds` is a set — an
    ambiguous kind word allows several; `kind` mirrors it when there is exactly one. `phrase`
    is the requested types written as one phrase ('a fey dragon' -> [fey, dragon])."""
    facets = _parse_facets(text, con)
    kinds = _requested_kinds(text, con)
    if kinds:
        facets["kinds"] = kinds
        if len(kinds) == 1:
            facets["kind"] = next(iter(kinds))
    if len(facets.get("types") or []) >= 2 and not facets.get("any_type"):
        if phrase := _type_phrase(text, con, facets["types"]):
            facets["phrase"] = phrase
    # creature-type / CR facets don't apply when no creature can be returned -> drop them so
    # a "dragon loot table" isn't filtered out for lacking a creature `type`
    if kinds and "creature" not in kinds:
        for key in ("types", "type", "any_type", "phrase", "cr_min", "cr_max"):
            facets.pop(key, None)
    return facets


def _type_phrase(text: str, con, types: list[str]) -> list[str]:
    """The longest run of requested type words written as one phrase — adjacent, only spaces
    or a hyphen between ('an undead giant', 'a fey-dragon') — in query order; [] if none."""
    hard = [(a, b, t) for a, b, t, role in type_mentions(con, text)
            if role == "hard" and t in types]
    best: list = []
    run = hard[:1]
    for prev, cur in zip(hard, hard[1:], strict=False):
        if re.fullmatch(r"[\s-]+", text[prev[1]:cur[0]]) and cur[2] not in {r[2] for r in run}:
            run.append(cur)
        else:
            best, run = max(best, run, key=len), [cur]
    best = max(best, run, key=len)
    return [t for *_, t in best] if len(best) >= 2 else []


def _requested_kinds(text: str, con=None) -> set[str]:
    """The kinds of entry that can serve the request. An explicit kind word wins ('spells for
    a boss encounter' -> spell). An ambiguous one allows several — an encounter is a creature
    or an encounter table; loot / treasure / a reward / a hoard is an item or a loot table —
    plus creatures when the request's subject, its first cue, is a creature ('a dragon
    guarding its hoard'; 'treasure for a dragon hoard' is about the treasure). With no kind
    word, a creature-type word asks for creatures ('giant rats'; not 'faerie fire', which
    names a spell). An ambiguous word after 'for' is the occasion, not the kind asked for, when
    one precedes it ('loot for a goblin encounter' is loot, not goblins)."""
    cues = [at for at, _, _, role in type_mentions(con, text) if role != "name"]
    ambiguous = [] if _TABLE_WORD.search(text) else [   # 'an encounter / a loot table' -> table
        (at, ks) for at, _, ks in _kind_cues(text)]
    if not ambiguous:
        kind = next((k for pat, k in _KIND_PATTERNS if pat.search(text)), None)
        return {kind} if kind else ({"creature"} if cues else set())
    rest = text
    for pat, _ in _AMBIGUOUS_KINDS:          # blank the ambiguous words, keeping offsets
        rest = pat.sub(lambda m: " " * len(m.group(0)), rest)
    explicit = next((k for pat, k in _KIND_PATTERNS if k != "creature" and pat.search(rest)),
                    None)
    if explicit:
        return {explicit}
    kinds = set().union(*(ks for _, ks in ambiguous))
    if "creature" not in kinds:
        cues += [m.start() for m in _CREATURE_WORDS.finditer(rest)]
        if cues and min(cues) < min(at for at, _ in ambiguous):
            kinds.add("creature")
    return kinds


def _kind_cues(text: str) -> list[tuple[int, str, frozenset[str]]]:
    """(offset, word, kinds) of the request's ambiguous kind words (the first of each sort) that
    say what is asked for: one after 'for' is the occasion, not the kind asked for, when one
    precedes it ('loot for a goblin encounter' asks for loot)."""
    cues = [(m.start(), m.group(0), ks) for pat, ks in _AMBIGUOUS_KINDS if (m := pat.search(text))]
    if (purpose := _PURPOSE.search(text)) and any(at < purpose.start() for at, _, _ in cues):
        cues = [c for c in cues if c[0] < purpose.start()]
    return sorted(cues)


def _kind_terms(text: str) -> list[tuple[str, str]]:
    """(word, stem) of the request's kind words that name a table's content ('loot',
    'encounter'): an entry NAMED for one ('Random Encounters', 'Wretched Loot Table') is on topic
    for what was asked, whatever its subject."""
    return [(w.lower(), stem) for _, w, _ in _kind_cues(text) for stem in _words(w)]


def _kind_set(facets: dict) -> set[str] | None:
    if facets.get("kinds"):
        return set(facets["kinds"])
    return {facets["kind"]} if facets.get("kind") else None


def _types(facets: dict) -> list[str]:
    """Requested creature types — none when the requested kinds can't include creatures."""
    kinds = _kind_set(facets)
    if kinds and "creature" not in kinds:
        return []
    return list(facets.get("types") or ([facets["type"]] if facets.get("type") else []))


def _all_types(facets: dict) -> list[str]:
    """Types one entry should show ALL of: 'a fey dragon' -> [fey, dragon]. None for a single
    type, or for types listed as alternatives ('dragons and giants': their union serves)."""
    types = _types(facets)
    return types if len(types) >= 2 and not facets.get("any_type") else []


# --- retrieval: build the CLOSED candidate pool -----------------------------------
def _retrieve_pool(cfg: Config, index: Index, query: str, facets: dict,
                   exclude_ids: set[str]) -> list[Suggestion]:
    """Candidates = hybrid recall that passes the facets, plus — for a creature-type request —
    every creature with strong evidence for a requested type (type field or name head word),
    so an on-theme entry recall ranked low still competes. Scored against the stored body
    vectors. The query is refused unless its best match clears min_score; an entry needs
    min_score, or min_score - facet_relax when it satisfies every explicit facet (marked
    `relaxed`). A request that stacks several types ranks entries with evidence for every type
    first. One that allows several kinds (loot = item or table, an encounter = creature or
    table) and names no creature type ranks entries whose NAME holds more of its subject words
    first: there the kind word dominates the embedding, so generic loot tables outscore the
    goblin shaman's bag for 'loot for a goblin encounter'. Entries of one kind whose bodies are
    near-identical (the same statblock in two files) share a slot."""
    sc = cfg.suggest
    kinds = _kind_set(facets)
    types, all_types = _types(facets), _all_types(facets)
    phrase = tuple(facets.get("phrase") or ())
    terms = _request_terms(query) if kinds and len(kinds) > 1 and not types else []
    eq = _embed_query(query)

    cands: dict[str, str] = {}               # id -> kind, in recall order
    ents: dict[str, Entity] = {}
    for h in index.hybrid(eq, k=max(sc.pool_k * 3, 30)):
        e = h.entity
        if e.kind in sc.include_kinds and e.id not in exclude_ids and _facet_match(e, facets):
            cands[e.id] = e.kind
            ents[e.id] = e
    if types and "creature" in sc.include_kinds:
        for eid, name, type_, cr in creature_rows(index.con):
            if eid not in cands and eid not in exclude_ids and _cr_ok(cr, facets) \
                    and any(_strong(name, type_, t) for t in types):
                cands[eid] = "creature"
    elif not cands and (kinds or facets.get("cr_min") is not None
                        or facets.get("cr_max") is not None):
        # Recall missed the requested kind entirely (prose matched creatures but the user
        # asked for items): score that kind's whole universe instead.
        for eid, kind in _kind_universe(index.con, kinds, facets):
            if kind in sc.include_kinds and eid not in exclude_ids:
                cands[eid] = kind
    if not cands:
        return []

    ids, vecs = _vectors(index, list(cands), ents)
    if not ids:
        return []
    cos = vecs @ index.emb.encode_one(eq)
    if float(cos.max()) < sc.min_score:
        return []                            # query-level gate: nothing in the library is close
    order = [int(i) for i in np.argsort(-cos, kind="stable")
             if cos[i] >= sc.min_score - sc.facet_relax]
    multi = bool(all_types)
    if multi:                                # tiers need each creature's features + body
        ents.update(_load(index.con, [ids[i] for i in order
                                      if ids[i] not in ents and cands[ids[i]] == "creature"]))
    # facets the user stated (not a bare 'monster'): a type, a CR bound, a non-creature kind
    explicit_kind = bool(kinds) and "creature" not in kinds
    explicit_cr = facets.get("cr_min") is not None or facets.get("cr_max") is not None
    ranked: list[tuple[int, int, bool, int]] = []  # (tier, candidate index, relaxed, name hits)
    for i in order:
        kind = cands[ids[i]]
        tier = 3 if multi else 0             # a table in an encounter request has no type
        if multi and kind == "creature":
            if ids[i] not in ents:
                continue                     # deleted since the library rows were cached
            tier = _tier(ents[ids[i]], all_types, phrase)
        relaxed = bool(cos[i] < sc.min_score)
        if relaxed:
            # below the floor only an entry that satisfies every explicit facet gets in
            full = (tier <= 1 if multi else bool(types) or explicit_cr) \
                if kind == "creature" else explicit_kind
            if not full:
                continue
        e = ents.get(ids[i])
        name = _words(e.name) if e and terms else set()
        ranked.append((tier, i, relaxed, sum(1 for _, stem in terms if stem in name)))
    ranked.sort(key=lambda r: (r[0], -r[3]))  # stable: cosine order within a tier

    pool: list[Suggestion] = []
    kept: list[int] = []
    for tier, i, relaxed, _ in ranked:
        kind = cands[ids[i]]
        if any(cands[ids[j]] == kind and float(vecs[i] @ vecs[j]) >= sc.dedupe_cos
               for j in kept):
            continue                         # same content as an entry already pooled
        e = ents.get(ids[i]) or db.get_entity(index.con, ids[i])
        if e is None:
            continue
        kept.append(i)
        pool.append(Suggestion(entity=e, reason="", summary=_summary(e), score=float(cos[i]),
                               tier=tier, relaxed=relaxed))
        if len(pool) >= sc.pool_k:
            break
    return pool


def _facet_match(e: Entity, facets: dict) -> bool:
    kinds = _kind_set(facets)
    if kinds and e.kind not in kinds:
        return False
    if kinds and e.kind != "creature":
        return True                          # creature type / CR facets constrain creatures only
    types = _types(facets)
    if types and (e.kind != "creature" or not any(_strong(e.name, e.type, t) for t in types)):
        return False
    return _cr_ok(e.cr, facets)


def _cr_ok(cr: float | None, facets: dict) -> bool:
    cr_min, cr_max = facets.get("cr_min"), facets.get("cr_max")
    if cr_min is None and cr_max is None:
        return True
    if cr is None:                           # can't verify a CR bound -> exclude, never guess
        return False
    return (cr_min is None or cr >= cr_min) and (cr_max is None or cr <= cr_max)


def _kind_universe(con, kinds: set[str] | None, facets: dict) -> list[tuple[str, str]]:
    out: list[tuple[str, str]] = []
    for kind in sorted(kinds or {"creature"}):
        if kind == "creature":
            out += [(eid, kind) for eid, _, _, cr in creature_rows(con) if _cr_ok(cr, facets)]
        else:
            out += [(r[0], kind) for r in con.execute(
                "SELECT id FROM entities WHERE kind=?", (kind,))]
    return out


def _vectors(index: Index, ids: list[str],
             ents: dict[str, Entity]) -> tuple[list[str], np.ndarray]:
    """Candidate body vectors in `ids` order: the stored ones; an id the store lacks is
    encoded from its entity (and dropped if that entity no longer exists)."""
    vecs = stored_body_vectors(index, ids)
    missing = [i for i in ids if i not in vecs]
    if missing:
        ents.update(_load(index.con, [i for i in missing if i not in ents]))
        encode = [i for i in missing if i in ents]
        if encode:
            vecs.update(zip(encode, index.emb.encode([vector_text(ents[i]) for i in encode]),
                            strict=True))
    ids = [i for i in ids if i in vecs]
    return ids, (np.stack([vecs[i] for i in ids]) if ids else np.zeros((0, 0), np.float32))


def _load(con, ids: list[str]) -> dict[str, Entity]:
    """Entities by id in batches — one query per 500 instead of one per entity."""
    out: dict[str, Entity] = {}
    for i in range(0, len(ids), 500):
        chunk = ids[i:i + 500]
        marks = ",".join("?" * len(chunk))
        for r in con.execute(f"SELECT json FROM entities WHERE id IN ({marks})", chunk):
            e = Entity.model_validate_json(r[0])
            out[e.id] = e
    return out


# --- creature-type evidence -------------------------------------------------------
@lru_cache(maxsize=1 << 16)     # a typed request asks this of every creature name, each turn
def _name_hit(name: str, t: str) -> str | None:
    """'head' when a family word of `t` is the head (last) word of the name ('Field Giant',
    'Clockdrake'), 'mid' when it only modifies another noun ('Giant Spider', 'Stone Giant
    Skeleton', 'LUMIDRAKE Pup'), None otherwise."""
    words = re.findall(r"[A-Za-z][A-Za-z'-]*", _NAME_TAIL.sub("", name or ""))
    if not words:
        return None
    if _family_word(words[-1], t):
        return "head"
    return "mid" if any(_family_word(w, t) for w in words[:-1]) else None


def _family_word(word: str, t: str) -> bool:
    if _FAMILY_RE[t].fullmatch(word):
        return True
    m = _COMPOUND.search(word)
    return bool(m and _FAMILY_RE[t].fullmatch(m.group(0)))


def _strong(name: str, type_: str | None, t: str) -> bool:
    """Strong evidence for creature type `t`: the statblock's type field, or the name's head
    word. Needs only (name, type), so it also runs over the cached library rows."""
    return bool(type_ and _TYPE_FIELD_RE[t].search(type_)) or _name_hit(name, t) == "head"


def _plural(word: str, t: str) -> bool:
    """`word` is the plural of a family word of `t` ('Ghosts', 'Fairies', 'Liches')."""
    w = word.lower()
    return any(w.endswith(suf) and _FAMILY_RE[t].fullmatch(w[:-len(suf)] + rep)
               for suf, rep in (("ies", "y"), ("es", ""), ("s", "")))


def _other_type(type_: str | None, t: str) -> bool:
    """The statblock's type field names a creature type other than `t` (never for swarm, which
    is a form: a swarm of beasts is a beast)."""
    return bool(type_) and t != "swarm" and any(
        _TYPE_FIELD_RE[u].search(type_) for u in _CANON_TYPES if u != t)


def _feature_hit(fname: str, t: str, other_type: bool) -> bool:
    """A feature name evidences that the creature IS of type `t`: an adjective form modifying
    its head ('Fey Ancestry', 'Undead Fortitude'), or a singular noun form as the head itself
    ('Swarm') when the type field names no other type. Not a noun adjunct ('Wild Shape (Dragon
    Turtle)', 'Giant Strength'), a parenthetical or prepositional object ('Friend of the Fey'), a
    plural ('Giant Ghosts of the Coast' — lore about others), a cut sentence ('Its type becomes
    construct'), or a feature acting on the type ('Turn Undead')."""
    if _ACTS_ON_TYPE.search(fname):
        return False
    main = _FEATURE_CUT.sub("", _PARENS.sub(" ", fname)).strip()
    words = re.findall(r"[A-Za-z][A-Za-z'’-]*", main)
    if not words or len(words) > _FEATURE_MAX_WORDS or \
            any(w.lower() in _STOPWORDS for w in words):
        return False
    *mods, head = words
    if any(_TYPE_ADJ.fullmatch(w) and _family_word(w, t) for w in mods):
        return True
    return _family_word(head, t) and not _plural(head, t) and not other_type


@lru_cache(maxsize=64)
def _phrase_re(phrase: tuple[str, ...]) -> re.Pattern:
    seq = r"[\s-]+".join(f"(?:{_FAMILY[t]})" for t in phrase)
    return re.compile(rf"{_SELF_PREFIX}{seq}\b", re.IGNORECASE)


def _self_phrase(text: str, phrase: tuple[str, ...]) -> re.Match | None:
    """The first place `text` predicates the type phrase of the creature itself: not negated
    ('is not a fey dragon'), not of something it has ('Its mount is a fey dragon', "The hag's
    familiar was …"), and not as a possessor ('… is a fey dragon's companion')."""
    for m in _phrase_re(phrase).finditer(text):
        if _NEGATED.search(m.group(0)) or re.match(r"['’]s\b", text[m.end():]):
            continue
        if m.group(0).split(None, 1)[0].lower() in _COPULA:
            subject = re.split(r"[.!?;:]", text[max(0, m.start() - 80):m.start()])[-1]
            if any(_POSSESSOR.search(w) for w in subject.split()[-3:]):
                continue
        return m
    return None


def _own_text(e: Entity) -> str:
    """Everything the entry itself says: name, type line, verbatim span, body, parsed features,
    table rows."""
    head = " ".join(x for x in (e.size, e.type, e.item_type, e.rarity, e.school) if x)
    feats = " ".join(f"{f.name}. {f.text}"
                     for f in e.traits + e.actions + e.reactions + e.legendary)
    rows = " ".join(r.text for r in e.rows)
    return "\n".join(x for x in (e.name, head, e.raw_span, e.body_text, feats, rows) if x)


def _evidence(e: Entity, t: str, phrase: tuple[str, ...] = ()) -> tuple[str, str] | None:
    """(strength, where) of an entry's own evidence for creature type `t`. strong = the type
    field, the name's head word, or the requested type phrase predicated of the creature in its
    own text ('… is a small, fey dragon' for 'a fey dragon'); medium = a name modifier or a
    feature name naming its nature (`_feature_hit`); weak = any mention in the body (lore
    included — 'its ghost haunts the rocks' never makes a living giant undead)."""
    if e.type and _TYPE_FIELD_RE[t].search(e.type):
        return "strong", "type"
    hit = _name_hit(e.name, t)
    if hit == "head":
        return "strong", "name"
    if t in phrase and (m := _self_phrase(" ".join(_own_text(e).split()), phrase)):
        return "strong", f"text “{m.group(0)}”"
    if hit:
        return "medium", "name"
    other = _other_type(e.type, t)
    for f in e.traits + e.actions + e.reactions + e.legendary:
        fname = f.name.strip()
        if _feature_hit(fname, t, other):
            return "medium", f"trait “{fname[:60]}”"
    if m := _FAMILY_RE[t].search(e.body_text or e.raw_span or ""):
        return "weak", f"text “{m.group(0)}”"
    return None


def _tier(e: Entity, types: list[str], phrase: tuple[str, ...] = ()) -> int:
    """0 = strong evidence for every requested type, 1 = strong or medium for every type,
    2 = some evidence (body text included) for every type, 3 = evidence for only some."""
    found = [_evidence(e, t, phrase) for t in types]
    if any(ev is None for ev in found):
        return 3
    strengths = {ev[0] for ev in found}
    if strengths == {"strong"}:
        return 0
    return 2 if "weak" in strengths else 1


def _matches_line(e: Entity, types: list[str], all_of: bool = True,
                  phrase: tuple[str, ...] = ()) -> str:
    """Deterministic evidence line, e.g. 'Matches: fey (trait “Fey Ancestry”), dragon (type)'.
    A type its text only mentions (weak evidence: lore, a neighbouring statblock) is no match
    and is listed apart — 'Matches: giant (type); mentioned only in its text: undead
    (“Ghosts”)'; when every type is asked for, so are those without evidence. '' when no type
    has any."""
    found, weak, missing = [], [], []
    for t in types:
        ev = _evidence(e, t, phrase)
        if ev is None:
            missing.append(t)
        elif ev[0] == "weak":
            weak.append(f"{t} ({ev[1].removeprefix('text ')})")
        else:
            found.append(f"{t} ({ev[1]})")
    if not (found or weak):
        return ""
    parts = [f"Matches: {', '.join(found)}"] if found else []
    if weak:
        parts.append(f"mentioned only in its text: {', '.join(weak)}")
    if missing and all_of:
        parts.append(f"no evidence for: {', '.join(missing)}")
    line = "; ".join(parts)
    return line[:1].upper() + line[1:]


def _words(text: str) -> set[str]:
    """llm.content_words with possessives dropped and British '-our' folded, so a request's
    'tavern rumor' meets 'TAVERN RUMOURS' and 'the goblin shaman's bag'."""
    return llm.content_words(_UK_OUR.sub("or", _POSSESSIVE.sub("", (text or "").lower())))


def _request_terms(text: str) -> list[tuple[str, str]]:
    """(word, stem) of the request's subject words in order: its content words minus request
    filler, kind words and fit words ('loot for a goblin encounter' -> goblin; 'a random tavern
    rumor' -> tavern, rumor)."""
    out: list[tuple[str, str]] = []
    for w in re.findall(r"[a-z][a-z'’-]{2,}", (text or "").lower()):
        if w in _FILLER_WORDS or w in _KIND_WORDS:
            continue
        for stem in _words(w) - _FIT_WORDS:
            if stem not in {s for _, s in out}:
                out.append((_POSSESSIVE.sub("", w), stem))
    return out


def _term_hits(e: Entity, terms: list[tuple[str, str]],
               kind_terms: list[tuple[str, str]] = ()) -> list[tuple[str, str]]:
    """(word, 'name' | 'text') for each request term the entry's own name or text holds, then
    each of the request's kind terms (_kind_terms) its name holds."""
    name, text = _words(e.name), None
    out = []
    for w, stem in terms:
        if stem in name:
            out.append((w, "name"))
            continue
        text = _words(_own_text(e)) if text is None else text
        if stem in text:
            out.append((w, "text"))
    return out + [(w, "name") for w, stem in kind_terms
                  if stem in name and (w, "name") not in out]


def _evidence_reason(e: Entity, types: list[str], all_of: bool = True,
                     phrase: tuple[str, ...] = (),
                     terms: list[tuple[str, str]] | None = None,
                     kind_terms: list[tuple[str, str]] = ()) -> str:
    """The reason shown for an entry the selector gave none (or an unsupported one): a
    creature's own evidence for the requested creature types; otherwise which of the request's
    subject words its own name / text holds, or kind words its name holds ('Matches: goblin
    (name)', 'Matches: encounter (name)'). '' when it has none."""
    if types and e.kind == "creature":
        return _matches_line(e, types, all_of, phrase)
    hits = _term_hits(e, terms or [], kind_terms)
    return "Matches: " + ", ".join(f"{w} ({where})" for w, where in hits) if hits else ""


def _has_evidence(s: Suggestion, types: list[str], multi: bool,
                  terms: list[tuple[str, str]],
                  kind_terms: list[tuple[str, str]] = ()) -> bool:
    """The entry's own text evidences the request: every requested type (multi-type request),
    the requested type (a typed creature passed the type facet on it), or — otherwise — one of
    the request's subject words in its name or text, or one of its kind words in its name
    (`terms` empty: nothing to check — the kind facet is all it asked for)."""
    if types and s.entity.kind == "creature":
        return s.tier <= 1 if multi else True
    return not terms or bool(_term_hits(s.entity, terms, kind_terms))


def _snippet(e: Entity, types: list[str]) -> str:
    """Body text shown to the selector: the head, plus — for a typed request — keyword-in-
    context windows around evidence for each type the name, type and head don't show, so
    the selector can see why an entry fits ('Fey Ancestry' 400 characters in)."""
    body = " ".join((e.body_text or e.raw_span or "").split())
    if not types:
        return body[:_SNIPPET_PLAIN]
    out = body[:_SNIPPET_HEAD]
    shown = " ".join((e.name, e.type or "", out))
    windows = 0
    for t in types:
        if windows >= _SNIPPET_MAX_WINDOWS:
            break
        if _FAMILY_RE[t].search(shown):
            continue
        if m := _FAMILY_RE[t].search(body, _SNIPPET_HEAD):
            a = max(_SNIPPET_HEAD, m.start() - _SNIPPET_WINDOW)
            b = min(len(body), m.end() + _SNIPPET_WINDOW)
            out += " … " + body[a:b]
            shown += " " + body[a:b]
            windows += 1
    return out


# --- selection: LLM picks from the pool (or retrieval-only fallback) ---------------
def _as_picks(raw) -> list | None:
    """Normalise the model's picks. Ollama's JSON mode favours objects, so accept a bare list,
    a single pick object, or an object wrapping the list ({"picks": [...]}, {"items": [...]})."""
    if isinstance(raw, list):
        return raw
    if isinstance(raw, dict):
        if "i" in raw:
            return [raw]
        return next((v for v in raw.values() if isinstance(v, list)), None)
    return None


def _select_system(n: int) -> str:
    return _SELECT_SYSTEM.format(n=n)


def _select(cfg: Config, pool: list[Suggestion], message: str,
            types: list[str] | None = None, all_of: bool = True, *,
            phrase: tuple[str, ...] = (), terms: list[tuple[str, str]] | None = None,
            kind_terms: list[tuple[str, str]] | None = None, con=None) -> list[Suggestion]:
    """The selector's valid picks, then deterministic additions. `types` are the requested
    creature types; `all_of` is False when they were listed as alternatives; `phrase` is the
    types written as one phrase; `terms` the request's subject words (_request_terms) and
    `kind_terms` its kind words (_kind_terms); `con` lets the roll planner vet tables (without
    it a table's own rows are planned alone). When only flagged entries evidence the request,
    they are listed as such rather than claiming the library has no fit."""
    types, terms, kind_terms = types or [], terms or [], kind_terms or []
    # The subject words are evidence only where the library has entries NAMED for them ('the
    # goblin shaman's bag'). A word met only in passing in some entry's text (a rumour row that
    # mentions a shopkeeper) or in none ('spooky') says nothing about which entries are on
    # topic: then the kind facet and the cosine floor are all the evidence there is.
    stems = {stem for _, stem in terms}
    named = any(not stems.isdisjoint(_words(s.entity.name)) for s in pool)
    gate = terms if named else []
    multi = all_of and len(types) >= 2
    n = cfg.suggest.max_suggestions
    plans = _plan_cache(con)                 # table id -> why it can't be rolled ('' = it can)
    claim = _claim_types(message, types, con)
    picks = _as_picks(llm.complete_json(cfg, _select_system(n),
                                        _select_prompt(pool, message, types, all_of, phrase)))
    chosen = [] if picks is None else _valid_picks(
        picks, pool, n, types, all_of, phrase=phrase, terms=terms, kind_terms=kind_terms,
        claim=claim, con=con, plans=plans)
    held: dict[str, Suggestion] = {}         # would have been added, but flagged

    def addable(s: Suggestion) -> bool:
        """What a deterministic addition may bring in: never an entry flagged needs_review or
        a table the roll planner can't roll faithfully (a pseudo-table of page numbers)."""
        if s.entity.needs_review or _table_problem(con, s.entity, plans):
            held.setdefault(s.entity.id, s)
            return False
        return True

    # Deterministic backfill: an entry whose own text evidences EVERY requested type is never
    # dropped (the selector may stop at one, or spend every slot on partial matches — the
    # lowest-ranked of those give way); its reason is that evidence line.
    if multi:
        picked = {s.entity.id for s in chosen}
        extra = [s for s in pool if s.tier <= 1 and s.entity.id not in picked and addable(s)]
        while len(chosen) + len(extra) > n and any(s.tier > 1 for s in chosen):
            chosen.pop(max(k for k, s in enumerate(chosen) if s.tier > 1))
        chosen += [replace(s, reason=_matches_line(s.entity, types, phrase=phrase))
                   for s in extra[:n - len(chosen)]]

    # Top-up. No LLM / unparseable -> retrieval-only: the top matches. The model picked fewer
    # than 3 (judged little fits, or returned only invalid picks), yet retrieval cleared the
    # floor -> the closest matches that evidence the request. Never a relaxed entry, and each
    # comes with its evidence line. For a multi-type request a creature lacking evidence for
    # some type is left out when the model answered (its judgement stands); with no model it
    # comes with its evidence line, which names what it lacks.
    shown = {s.entity.id for s in chosen}
    want = n if picks is None else min(3, n)
    for s in pool:
        if len(chosen) >= want:
            break
        if s.relaxed or s.entity.id in shown:
            continue
        partial = multi and s.tier > 1 and s.entity.kind == "creature"
        if (multi and s.tier > 1 and picks is not None) or \
                (not partial and not _has_evidence(s, types, multi, gate, kind_terms)) or \
                not addable(s):
            continue
        chosen.append(replace(s, reason=_evidence_reason(s.entity, types, all_of, phrase,
                                                         terms, kind_terms)))
        shown.add(s.entity.id)

    # Nothing unflagged evidences the request, but flagged entries do: list those, each with its
    # note, under a header saying so (_reply) — 'no close fit' would deny what the library holds.
    if not chosen and held:
        order = {s.entity.id: k for k, s in enumerate(pool)}
        chosen = [replace(s, flagged=True, reason=_with_note(
                      _evidence_reason(s.entity, types, all_of, phrase, terms, kind_terms),
                      _caveat(con, s.entity, plans)))
                  for s in sorted(held.values(), key=lambda s: order[s.entity.id])[:want]]
    return chosen


def _with_note(reason: str, note: str) -> str:
    if not (reason and note):
        return reason or note
    return f"{reason}{'' if re.search(r'[.!?]$', reason) else '.'} {note}"


def _claim_types(request: str, types: list[str], con=None) -> frozenset[str]:
    """The creature types a request asks about, which a reason may name only where the creature's
    own statblock evidences them: the type facets, plus any type a family word of the request
    names ('a giant ghost' -> giant, undead) — not one the library uses as a noun adjunct there
    ('giant' in 'a giant spider', `type_mentions` role soft / name)."""
    other = [(a, b) for a, b, _, role in type_mentions(con, request) if role != "hard"]
    out = set(types)
    for t, rx in _FAMILY_RE.items():
        if any(not any(a <= m.start() < b for a, b in other) for m in rx.finditer(request)):
            out.add(t)
    return frozenset(out)


def _valid_picks(picks: list, pool: list[Suggestion], n: int, types: list[str] | None = None,
                 all_of: bool = True, *, phrase: tuple[str, ...] = (),
                 terms: list[tuple[str, str]] | None = None,
                 kind_terms: list[tuple[str, str]] = (), claim: frozenset[str] = frozenset(),
                 con=None, plans: dict[str, str] | None = None) -> list[Suggestion]:
    """Picks that name a pool entry, each once. A reason the checks empty (`_safe_reason`;
    `claim` = _claim_types) falls back to the entry's own evidence line; a relaxed entry (below
    min_score) with no reason left is dropped — it is never shown bare. A pick flagged
    needs_review, or a table the roll planner can't roll faithfully, carries a note saying so."""
    chosen: list[Suggestion] = []
    seen: set[str] = set()
    plans = {} if plans is None else plans
    for item in picks:
        if not isinstance(item, dict):
            continue
        idx = item.get("i")
        if not isinstance(idx, int) or not (1 <= idx <= len(pool)):
            continue                         # out-of-range / invented pick -> dropped
        cand = pool[idx - 1]
        if cand.entity.id in seen:
            continue
        seen.add(cand.entity.id)
        reason = item.get("reason") if isinstance(item.get("reason"), str) else ""
        reason = (_safe_reason(reason, cand.entity, claim, phrase)
                  or _evidence_reason(cand.entity, types or [], all_of, phrase, terms,
                                      kind_terms))
        if not reason and cand.relaxed:
            continue
        chosen.append(replace(cand, reason=_with_note(reason, _caveat(con, cand.entity, plans))))
        if len(chosen) >= n:
            break
    return chosen


def _plan_cache(con) -> dict[str, str]:
    """Roll-plan verdicts by table id (_table_problem), kept for the connection until the
    database changes: planning a table of a big book costs up to ~0.5 s (its continuations, the
    die its page declares), and the same loot tables come back turn after turn."""
    global _PLANS
    if con is None:
        return {}
    version = (con.execute("PRAGMA data_version").fetchone()[0], con.total_changes)
    if _PLANS is None or _PLANS[0] is not con or _PLANS[1] != version:
        _PLANS = (con, version, {})
    return _PLANS[2]


def _table_problem(con, e: Entity, plans: dict[str, str]) -> str:
    """Why the roll planner (roll.py, read-only) can't roll table `e` faithfully — its plan is
    unrollable, die_conflict or fragmented — or '' when it can (or `e` is no table). Planned on
    the most complete duplicate with its continuations, as the roll route does. A planner
    failure gives _UNCHECKED (not remembered: the next turn tries again)."""
    if e.kind != "table":
        return ""
    if e.id not in plans:
        try:
            plan = build_plan(con, collapse_siblings(con, e)) if con is not None \
                else plan_rows([e])
        except Exception as exc:  # noqa: BLE001 — unvetted: never added, noted if picked
            log.warning("roll plan for %s unavailable: %s", e.id, exc)
            return _UNCHECKED
        plans[e.id] = "" if plan.status not in _UNROLLABLE else (
            "its rows were extracted split at line breaks" if plan.status == "fragmented"
            else plan.note or plan.status)
    return plans[e.id]


def _caveat(con, e: Entity, plans: dict[str, str]) -> str:
    """The note a picked entry carries when extraction can't be trusted as shown."""
    if (problem := _table_problem(con, e, plans)) == _UNCHECKED:
        return "Note: this table's rows could not be checked — see the cited page."
    if problem:
        return f"Note: this table can't be rolled faithfully — {problem}; check the cited page."
    if e.needs_review:
        return "Note: flagged for review at extraction — check the cited page."
    return ""


def _select_prompt(pool: list[Suggestion], message: str, types: list[str] | None = None,
                   all_of: bool = True, phrase: tuple[str, ...] = ()) -> str:
    types = types or []
    lines = [f"Request: {message}", "", "Library entries (choose ONLY from these):"]
    for i, s in enumerate(pool, 1):
        e = s.entity
        lines.append(f"[{i}] {e.name} — {e.kind}; {s.summary}; {e.citation()}")
        if all_of and len(types) >= 2 and (line := _evidence_reason(e, types, phrase=phrase)):
            lines.append(f"    {line}")
        snippet = _snippet(e, types)
        if snippet:
            lines.append(f"    {snippet}")
    lines.append('\nReturn JSON {"picks": [{"i": ..., "reason": ...}]}.')
    return "\n".join(lines)


def _safe_reason(reason: str, e: Entity, claim: frozenset[str] = frozenset(),
                 phrase: tuple[str, ...] = ()) -> str:
    """The reason's sentences that this entry's own text supports: no number or name it lacks
    (drop_unverified; a sentence's first word is checked lowercased — 'Includes a …' starts a
    sentence, it isn't a proper noun), its content words found there as ground_qa measures
    support (`_supported`), and every creature type it names evidenced by the creature itself
    (`_types_evidenced`; `claim` = the types the request asks about, _claim_types). 'A giant
    ghost …' for a living giant whose ghost is only lore, or '… fits well in a cave' / 'Perfect
    for a cave.' for an entry that never mentions caves, is cut."""
    if not reason.strip():
        return ""
    context = _own_text(e)
    words = _words(context)
    return " ".join(s for s in llm.sentences(reason)
                    if drop_unverified(s[:1].lower() + s[1:], context) and _supported(s, words)
                    and _types_evidenced(s, e, claim, phrase))


def _supported(sentence: str, words: set[str]) -> bool:
    """ground_qa's lexical support, fit words aside ('fits', 'suitable', 'boss'): at least one of
    the sentence's content words in the entry's own text ('Perfect for a cave.', 'Lurks in caves.'
    have none), and from three words on at least _SUPPORT_MIN of them. A sentence of fit words
    only ('Fits the theme.') claims nothing about the entry."""
    ws = _words(sentence) - _FIT_WORDS
    if not ws:
        return True
    hits = len(ws & words)
    return hits >= 1 and (len(ws) < 3 or hits >= _SUPPORT_MIN * len(ws))


def _types_evidenced(sentence: str, e: Entity, claim: frozenset[str],
                     phrase: tuple[str, ...] = ()) -> bool:
    """Every creature type the sentence names (a family word: 'ghost' names undead) is one the
    creature's own text evidences: by its statblock (type field, name, the requested phrase, a
    feature name — not lore or a neighbouring statblock's text) where the sentence claims it as
    the creature's kind — a type the request asks about, or a type word stacked on another type
    word ('a giant ghost', 'an undead giant') — and at least by a mention otherwise ('commands
    undead minions' needs 'undead' in its text). A lexical share can't see that 'A giant ghost
    that fits the undead category' turns a living giant's lore into its type. Not applied to
    items or tables."""
    if e.kind != "creature":
        return True
    found = [(m.start(), m.end(), t) for t, rx in _FAMILY_RE.items()
             for m in rx.finditer(sentence)]
    evidence = {t: _evidence(e, t, phrase) for *_, t in found}
    for a, b, t in found:
        if evidence[t] is None:
            return False
        if evidence[t][0] == "weak" and (t in claim or any(
                u != t and re.fullmatch(r"[\s-]+", sentence[b:a2] if b <= a2 else sentence[b2:a])
                for a2, b2, u in found)):
            return False
    return True


def _summary(e: Entity) -> str:
    if e.kind == "creature":
        head = " ".join(x for x in (e.size, e.type) if x)
        bits = [head]
        if e.cr is not None:
            bits.append(f"CR {e.cr_text or _fmt_cr(e.cr)}")
        if e.ac is not None:
            bits.append(f"AC {e.ac}")
        if e.hp is not None:
            bits.append(f"HP {e.hp}")
        return " · ".join(b for b in bits if b).strip(" ·")
    if e.kind == "spell":
        lvl = ("cantrip" if e.spell_level == 0
               else f"level {e.spell_level}" if e.spell_level is not None else "")
        return " ".join(x for x in (lvl, e.school) if x).strip() or "spell"
    if e.kind == "item":
        return " · ".join(x for x in (e.item_type, e.rarity) if x).strip(" ·") or "item"
    if e.kind == "table":
        return f"{e.die or 'table'} · {len(e.rows)} results"
    return e.kind


def _fmt_cr(cr: float) -> str:
    return {0.125: "1/8", 0.25: "1/4", 0.5: "1/2"}.get(cr, str(int(cr)) if cr == int(cr) else str(cr))
