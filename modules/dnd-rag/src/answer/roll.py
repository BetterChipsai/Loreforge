"""Grounded 'roll it': roll on a roll table from the user's library, or look up a result the
user rolled themselves, and return the table's VERBATIM row with its page citation.

Fully deterministic — no LLM, no embeddings — so nothing can be invented:
  - Routing (`roll_intent`): 'roll it', 'reroll', 'roll on the forest table', 'give me a random
    result' roll; 'I rolled a 17 on that table' looks the user's value up. A table named as a
    noun ('a table I can roll on'), a dice expression ('roll 2d6'), a dice-mechanic question
    ('I got a 15 on my stealth check, does that beat it?', 'roll with advantage — how?') and a
    count ('we got 4 players, is that enough?') are not roll requests.
  - Target (`resolve_target`), from the conversation first: an ordinal ('the second one') indexes
    the last list shown; words of a shown table's name pick it; 'again' / 'reroll' reuse the
    last rolled table; 'it' and a bare 'roll it' take the only table shown and ask which one
    when several were. Otherwise the table is found by name, an exact name first; a name shared
    by several tables asks which one. A non-table is refused ('X is a creature, not a roll
    table').
  - What is rolled (`build_plan`): duplicate extractions of one table collapse to the most
    complete one, and a table continued in another entity (next column, next page) is rolled
    over the union of their rows. The die is the stored one; a die the page declares in the
    table's header only CHECKS it — a disagreement means the rows may mix tables, so the table
    is shown instead of rolled. A table too incomplete for its die is shown, not rolled.
  - Outcomes (`roll_plan`): a hit is the stored row verbatim, with its range and page; a value
    with no row says so (never the nearest row, never split text; an over-long row just below is
    shown unsplit as the likely merge); rows extracted split at line breaks are never presented
    as the result — the user is pointed at the row on its page.
  - 'Which one?' lists (`_screen`) count only roll tables: an extraction no row can be rolled
    from (plan 'unrollable') is left out and named as not counted — or, when the words name it
    as closely as any roll table under another name, kept selectable and marked; one flagged
    for review at extraction stays selectable, marked, after the others. A looser-named table
    is never rolled in place of a closer-named one that can't be. A question back with nothing
    to choose from ('which table should I roll on?') is a 'clarify' outcome, not a failure.
  - A suggestion turn that asks for a random result ('give me a random tavern rumour') also
    rolls the top card when it is a table that rolls cleanly (`roll_after_suggest`), saying
    which file it rolled when another card has the same name (another part of the same
    continued table is said to be part of the roll); a flagged, fragmented or unrollable top
    table is not rolled, and the reply says why. A request for a table ('a table for random
    loot') rolls nothing.
"""
from __future__ import annotations

import re
import secrets
import statistics
from collections import Counter
from dataclasses import dataclass, field

from src.config import Config
from src.ingest.entities import Entity, TableRow
from src.logging_setup import get_logger

log = get_logger(__name__)

STD_FACES = (4, 6, 8, 10, 12, 20, 100)
MIN_COVER = 0.5          # fewer die results than this recovered -> show the table, don't roll
MERGE_RATIO = 1.5        # a row this many times the median length may hold the missing row
FRAG_MIN_LEN = 40        # a line-split pair: an unterminated row at least this long ...
FRAG_MIN_PAIRS = 2       # ... and a table is 'fragmented' with this many such pairs ...
FRAG_MIN_SHARE = 0.2     # ... making up at least this share of its row pairs
SIBLING_OVERLAP = 0.5    # same-name tables on one page sharing this share of row texts = one
HEADER_WINDOW = 60       # characters after the table's name searched for a declared die
MAX_PARTS = 12           # most entities one continued table is assembled from
MAX_OPTIONS = 8          # tables listed when asking which one
MAX_CONFIRM = 4          # full plans built to confirm candidates of a 'which one?' list
MAX_EXCLUDED = 3         # tables named as 'not counted' under such a list
AUTO_ROLL = ("ok", "gaps", "overlaps")   # plan statuses a suggestion turn rolls on its own

# --- routing --------------------------------------------------------------------------
_IMPERATIVE = re.compile(
    r"^\s*(?:(?:ok(?:ay)?|now|then|please|go ahead and|can you|could you|let'?s)[\s,]+)*"
    r"(?:re-?roll|roll)\b(?!\s*-?\s*tables?\b)(?!\s+(?:a|\d*)\s*d\d)", re.IGNORECASE)
_ANAPHORA = re.compile(
    r"\b(?:re-?roll|roll)\s+(?:it|that|this|again|one|on\s+(?:it|that|this))\b|\breroll\b",
    re.IGNORECASE)
_RANDOM_PICK = re.compile(
    r"\b(?:random (?:result|entry|row|outcome)|(?:pick|choose) one at random)\b", re.IGNORECASE)
# 'a table to roll on', 'one I can roll': the table is the thing asked for, not rolled
_NOUN_USE = re.compile(r"\b(?:tables?|ones?)\s+(?:to|i can|we can|you can|i could)\s+roll\b",
                       re.IGNORECASE)
# a die result: 'rolled a 17', 'got a natural 20', 'rolled 00'. A number followed by a noun is a
# count ('got 3 new players', 'rolled 3 sixes'), not a result
_ROLLED = re.compile(
    r"\b(rolled|got)\s+(?:an?\s+)?(?:nat(?:ural)?\s+)?(\d{1,3})\b"
    r"(?!\s+(?!(?:on|for|from|in|at|with|using|off|and|so|but|then|or|which|what|how|now|"
    r"again|too|total|exactly|is|was)\b)[a-z])", re.IGNORECASE)
# ... rolled on a table: 'on it', 'on that', 'on table #2', 'on the forest table', 'on the 2nd one'
_ON_TABLE = re.compile(
    r"[\s,]*(?:on|for|from|in)\s+(?:it|that|this|one|#\s*\d+|tables?\b"
    r"|(?:the|a|an|that|this)\b[^.?!;]*?\b(?:tables?|one)\b)", re.IGNORECASE)
_TABLE_REF = re.compile(r"\btable|\bit\b|\bthat\b", re.IGNORECASE)
_TABLE_WORD = re.compile(r"\btables?\b", re.IGNORECASE)
# a roll of the game's own dice mechanics ('roll for initiative', 'roll with advantage', 'my
# persuasion roll') is a rules matter, not a roll table — unless a table is named
_MECHANIC = re.compile(
    r"\b(?:checks?|saves?|saving throws?|attacks?|attack rolls?|initiative|damage|ac|dc|"
    r"hit points?|hp|(?:dis)?advantage)\b", re.IGNORECASE)
_OWN_ROLL = re.compile(r"\b(?:my|your|his|her|their|our)\s+(?:[\w-]+\s+){0,2}"
                       r"(?:rolls?|checks?|saves?|throws?)\b", re.IGNORECASE)
# 'roll on <name>': an explicit table target, whatever words its name holds ('Damage Type')
_ROLL_ON = re.compile(
    r"\b(?:re-?roll|roll)\s+on\s+(?!(?:my|your|his|her|their|our|it|that|this)\b)\w",
    re.IGNORECASE)
_AGAIN = re.compile(r"\b(?:again|re-?roll(?:ed|s)?)\b", re.IGNORECASE)
# 'roll again on the desert table': a table named after 'on' is the target, not the last one
_ON_NAME = re.compile(r"\bon\s+(?!(?:it|that|this|them|one)\b)\w", re.IGNORECASE)


def roll_intent(message: str) -> str | None:
    """'lookup' (the user rolled: 'I got a 42 on it'), 'roll' ('roll it', 'roll on the forest
    table', 'give me a random result'), or None when the message is no roll request."""
    m = message.strip()
    if ((_MECHANIC.search(m) or _OWN_ROLL.search(m))
            and not _TABLE_WORD.search(m) and not _ROLL_ON.search(m)):
        return None
    if _is_lookup(m):
        return "lookup"
    if _NOUN_USE.search(m):
        return None
    if _IMPERATIVE.search(m) or _ANAPHORA.search(m) or _RANDOM_PICK.search(m):
        return "roll"
    return None


def _is_lookup(message: str) -> bool:
    """A die result tied to a table: 'got/rolled N on it / on the … table'. 'Rolled' names a
    die roll by itself, so 'I rolled 17, what does that say?' also counts; 'got' is any
    number ('we got 4 players, is that enough?') unless rolled ON something."""
    m = _ROLLED.search(message)
    if not m:
        return False
    if _ON_TABLE.match(message, m.end()):
        return True
    return m.group(1).lower() == "rolled" and bool(_TABLE_REF.search(message))


def rolled_value(message: str) -> int | None:
    """The value of 'I rolled a 17 …' (None when the message states none). '00' is 0 here;
    `roll_plan` reads it as 100 on a d100."""
    m = _ROLLED.search(message)
    return int(m.group(2)) if m else None


# a suggestion request that also asks for a result drawn at random: 'a random tavern rumour',
# 'a rumour — roll me one', 'surprise me'. ('roll me a rumour', 'pick one at random' and 'roll
# one for me' never get here: `roll_intent` routes them to the roll route, which finds the table
# by name — see test_the_task_phrasings_route_as_documented)
_WANTS_RESULT = re.compile(r"\b(?:random(?:ly)?|roll\s+(?:me|us)|surprise\s+me)\b",
                           re.IGNORECASE)
# ... unless a table is what is asked for: 'a random encounter table', 'a table for random loot',
# 'a list of random names'. A table the result is drawn from is no such request: 'a random rumour
# from the tavern table', 'one off the loot list'
_TABLE_NOUN = re.compile(r"\b(?:(?:roll)?tables?|lists?|charts?|generators?)\b", re.IGNORECASE)
_SOURCE_TABLE = re.compile(r"\b(?:from|on|off|in|using)\s+(?:[\w'-]+\s+){0,4}?"
                           r"(?:(?:roll)?tables?|lists?|charts?|generators?)\b", re.IGNORECASE)


def wants_result(message: str) -> bool:
    """A suggestion request that also asks for a result rolled at random ('give me a random
    tavern rumour', 'a rumour — roll me one'). Asking for a table ('a random encounter table',
    'a table for random loot', 'random tables', 'a table to roll on') asks for the table, not a
    result: a table word counts unless it names where the result comes from ('a random rumour
    from the tavern table')."""
    m = _SOURCE_TABLE.sub(" ", message)
    return (bool(_WANTS_RESULT.search(m)) and not _TABLE_NOUN.search(m)
            and not _NOUN_USE.search(m))


# --- target resolution ------------------------------------------------------------------
_ORDINAL_WORDS = {"first": 1, "second": 2, "third": 3, "fourth": 4, "fifth": 5, "sixth": 6,
                  "seventh": 7, "eighth": 8, "ninth": 9, "tenth": 10, "last": -1}
_NTH = re.compile(r"^(\d{1,2})(?:st|nd|rd|th)$")
_LIST_INDEX = re.compile(r"(?:#\s*|\bnumber\s+|\bno\.\s*|\boption\s+)(\d{1,2})\b", re.IGNORECASE)
_WORD = re.compile(r"[^\W_]+")
_DICE_WORD = re.compile(r"^\d*d\d+$|^\d+$")
_STATED_DIE = re.compile(r"(?<![\w+\-])(\d{0,2})\s*d\s*(\d{1,3}|%)(?![\w+])", re.IGNORECASE)
_STATED_PAGE = re.compile(r"\b(?:p|pp|pg|page)\.?\s*(\d{1,4})\b", re.IGNORECASE)
# roll-request phrasing, pronouns and filler: what is left names the table
_STOP = frozenset("""
a an the it its that this these those one ones on of for to from in at with by and or but so me
us my our your i we you he she they them please ok okay now then go ahead can could would will
let lets just do does did is are was be am been were has have had if as up how why when where
which who there here about into out off over than too very all any each more most other such
only not his her their also like want need should may might must roll rolls rolled rolling
reroll rerolled re again random result results entry entries row rows outcome outcomes pick
choose chose table tables give get got what whats happens happen happened mean means say says
tell show see list number no option party players player group session campaign game gm dm
time times some another page pages pg pp pdf
""".split())


@dataclass
class Target:
    table: Entity | None = None
    options: list[Entity] = field(default_factory=list)   # several fit: ask which one
    message: str = ""                                      # why there is no table
    via: str = ""                                          # how the table was found
    question: bool = False             # no table yet: a question back ('which table?'), no failure
    # options not counted as roll tables, by id: ('flagged' | 'unrollable', why)
    marks: dict[str, tuple[str, str]] = field(default_factory=dict)
    # tables left out of the options (or passed over for `table`): no row can be rolled from them
    dropped: list[tuple[Entity, str]] = field(default_factory=list)


def resolve_target(con, session, message: str) -> Target:
    """The table a roll message means. Never a guess: when several tables fit it returns them
    as options. In order:
      1. a list index alone ('the second one', '#3') picks from the last list shown;
      2. 'again' / 'reroll' rerolls the last rolled table when the words name nothing else;
      3. words of a shown table's name pick it;
      4. 'reroll the encounter' (no 'on <name>'): the last rolled table — the words describe
         the result; 'I rolled 17 on the 2nd one, what's the effect?': the list index;
      5. 'it' / 'that' (no name): the table of the conversation;
      6. the library's table names — an exact name first; a stated book, page or die narrows.
    An ordinal word inside a name ('Second Level Down', '3rd level spells') is a name word, not
    a list index; one that names nothing ('the first forest one') is dropped last."""
    latest = _latest_shown(session)
    last_id = getattr(session, "last_rolled_id", None)
    words = content_words(message)
    n = _list_index(message)
    if n == -1 and _AGAIN.search(message):
        n = None                             # 'roll the last one again': the last ROLLED table
    if n is not None and not words:
        return _pick(con, latest, n)

    again = _entities(con, [last_id]) if last_id and _AGAIN.search(message) else []
    if again and (not words or covers(again[0].name, words)):
        return Target(table=again[0], via="again")
    # a message naming nothing ('roll it') is settled by `_bare_reference` below
    shown_all = _shown_entities(con, session, last_id) if words else []
    shown = [e for e in shown_all if e.kind == "table"]
    if words and (named := _named(shown, words, message)):
        return _one_or_options(con, named, "shown", words)
    if again and not _ON_NAME.search(message):
        return Target(table=again[0], via="again")
    if n is not None and latest:
        return _pick(con, latest, n)
    if not words or _pronoun(message):
        found = _bare_reference(con, latest, last_id)
        if found.table or found.options or not words:
            return found
    if named := _library_named(con, words, message):
        return _one_or_options(con, named, "name", words)
    plain = [w for w in words if _ordinal_of(w) is None]
    if plain and plain != words:             # an ordinal word that is part of no name
        if named := _named(shown, plain, message):
            return _one_or_options(con, named, "shown", plain)
        if named := _library_named(con, plain, message):
            return _one_or_options(con, named, "name", plain)
    others = [e for e in shown_all if e.kind != "table" and covers(e.name, words)]
    if others:
        return _table_or_refusal(others[0], "shown")
    partial = _partial_matches(con, words)
    if partial:
        return _one_or_options(con, partial, "partial", words)
    return Target(message=f"No roll table in your library matches “{' '.join(words)}”.")


def _pick(con, latest: list[str], n: int) -> Target:
    """Entry `n` (1-based; -1 = the last) of the last list shown."""
    if not latest:
        return Target(question=True, message=(
            "There is no list to pick from yet — ask for a table first (e.g. “a random "
            "encounter table for a forest”) or name it."))
    if not (1 <= n <= len(latest) or n == -1):
        return Target(message=f"The last list had {len(latest)} entr"
                              f"{'y' if len(latest) == 1 else 'ies'} — there is no #{n}.")
    e = _entities(con, [latest[n - 1 if n > 0 else -1]])
    if not e:
        return Target(message="That entry is no longer in your library.")
    return _table_or_refusal(e[0], "ordinal")


def _bare_reference(con, latest: list[str], last_id: str | None) -> Target:
    """'roll it' with no name: the table just rolled from the last list, the only table in that
    list, or — when it showed several — a question. A list of non-tables is refused."""
    ents = _entities(con, latest)
    tables = [e for e in ents if e.kind == "table"]
    last = _entities(con, [last_id]) if last_id else []
    if last and any(e.id == last[0].id or same_table(e, last[0]) for e in tables):
        return Target(table=last[0], via="latest")   # rolled from this list: 'it' is that one
    if tables:
        return _one_or_options(con, tables, "latest")
    if len(ents) == 1:
        return _table_or_refusal(ents[0], "latest")
    if last:
        if not ents:
            return Target(table=last[0], via="again")
        return Target(question=True, message=(
            "None of the entries I last showed is a roll table — say “roll again” to roll "
            f"“{last[0].name}” again, or name a table."))
    if ents:
        return Target(question=True, message=(
            "None of the entries I last showed is a roll table. Ask for one (e.g. “a random "
            "encounter table for a forest”) or name it."))
    return Target(question=True, message=(
        "Which table should I roll on? Ask for one first (e.g. “a random encounter table for a "
        "forest”) or name it (“roll on the …”)."))


def _table_or_refusal(e: Entity, via: str) -> Target:
    if e.kind == "table":
        return Target(table=e, via=via)
    return Target(message=f"{e.name} is {_article(e.kind)} {e.kind}, not a roll table "
                          f"{e.citation()}.")


def _article(word: str) -> str:
    return "an" if word[:1].lower() in "aeiou" else "a"


def _one_or_options(con, tables: list[Entity], via: str,
                    words: list[str] | None = None) -> Target:
    """One table, or the 'which one?' options among `tables` (best first). Only roll tables
    are counted (`_screen`). When every candidate was examined and exactly one is a roll table
    (none flagged), it is the target and the others are named as not counted — on the list just
    shown ('latest') whatever they are; found by name ('name', 'shown') only when no table left
    out is a rival: one the words name at least as closely under another name (`_extra_words`).
    So a looser-named table is never rolled in place of a closer-named one that can't be
    ('Necromancer's Catalyst …' for 'Catalysts List', 'Obstacle' for 'OBSTACLES'), while the
    exact 'DROW' still is, past 'dreadshot of the drowned'. A rival stays on offer, marked, to be
    shown as extracted; the others left out are named under the list. A did-you-mean
    ('partial') only offers; a table flagged for review at extraction is offered, never picked.
    When none can give a row, all are offered, each marked. Every entry of the list just shown
    is examined, so each one left out is named."""
    if len(tables) == 1 and via != "partial":
        return Target(table=tables[0], via=via)
    sc = _screen(con, tables, len(tables) if via == "latest" else MAX_CONFIRM)
    usable = sc.clean + sc.flagged
    marks = {e.id: ("flagged", "flagged for review at extraction") for e in sc.flagged}
    words = words or []

    def rival(e: Entity, d: Entity) -> bool:     # `d`, left out, named as closely as `e`
        return (via in ("name", "shown") and _name_key(d) != _name_key(e)
                and _extra_words(d, words) <= _extra_words(e, words))
    if (len(sc.clean) == 1 and not sc.flagged and via != "partial" and sc.complete
            and not any(rival(sc.clean[0], d) for d, _ in sc.dropped)):
        return Target(table=sc.clean[0], via=via, dropped=sc.dropped)
    phrase = " ".join(words)
    if not usable:
        marks = {e.id: ("unrollable", why) for e, why in sc.dropped}
        none = "none" if sc.complete else f"none of the {len(sc.dropped)} closest"
        lead = {"latest": f"None of the {len(tables)} tables on the last list can be rolled "
                          "faithfully",
                "name": f"{len(tables)} tables in your library match “{phrase}”, but {none} "
                        "can be rolled faithfully",
                "partial": f"No roll table in your library is named “{phrase}”, and none of "
                           "the closest can be rolled faithfully"}.get(
            via, f"Several tables fit, but {none} can be rolled faithfully")
        return Target(options=[e for e, _ in sc.dropped][:MAX_OPTIONS], via=via, marks=marks,
                      message=lead + " — which one should I show as extracted?")
    # a rival of every table offered: the words name it as closely, so it stays selectable
    kept = [(d, why) for d, why in sc.dropped
            if all(rival(e, d) for e in usable)][:max(0, MAX_OPTIONS - len(usable))]
    dropped = [(d, why) for d, why in sc.dropped if d.id not in {k.id for k, _ in kept}]
    marks.update({e.id: ("unrollable", why) for e, why in kept})
    options = usable + [e for e, _ in kept]
    counted = _counted(len(sc.clean), len(sc.flagged), len(kept))
    ask = "roll it?" if len(options) == 1 and sc.complete else "which one?"
    lead = ""
    if via == "latest":
        lead = f"The last list has {counted} — {ask}"
    elif via == "partial":
        lead = f"No roll table in your library is named “{phrase}”. Did you mean one of these?"
    elif via == "name":
        many = f"{len(tables)} tables" if not sc.complete else counted
        verb = "matches" if len(options) == 1 and sc.complete else "match"
        lead = f"{many} in your library {verb} “{phrase}” — {ask}"
        if not sc.complete:
            here = ("Here is the closest roll table" if len(usable) == 1
                    else f"Here are the {len(usable)} closest roll tables")
            lead += (f" {here}; add the book's name, the page (“p.45”) or the die (“d20”) to "
                     "narrow it.")
    else:
        verb = "fits" if len(options) == 1 else "fit"
        lead = f"{counted[:1].upper()}{counted[1:]} {verb} — {ask}"
    return Target(options=options, via=via, marks=marks, dropped=dropped, message=lead)


def _counted(clean: int, flagged: int, unrollable: int = 0) -> str:
    """'2 roll tables', '1 roll table and 1 table flagged for review at extraction', '1 roll
    table and 1 table that can't be rolled faithfully': only a clean table is counted as a roll
    table; the others are listed, marked."""
    def n(k: int, what: str) -> str:
        return f"{k} {what}{'' if k == 1 else 's'}"
    parts = [n(clean, "roll table")] if clean else []
    if flagged:
        parts.append(n(flagged, "table") + " flagged for review at extraction")
    if unrollable:
        parts.append(n(unrollable, "table") + " that can't be rolled faithfully")
    if len(parts) <= 1:
        return parts[0] if parts else n(0, "roll table")
    return ", ".join(parts[:-1]) + " and " + parts[-1]


@dataclass
class _Screened:
    clean: list[Entity]                   # roll tables
    flagged: list[Entity]                 # a row can be rolled, but extraction flagged them
    dropped: list[tuple[Entity, str]]     # no row can be rolled from these: (table, why)
    complete: bool                        # every candidate was examined


def _screen(con, tables: list[Entity], max_confirm: int = MAX_CONFIRM) -> _Screened:
    """Sort the candidates of a 'which one?' list, in order, until MAX_OPTIONS can give a row:
    roll tables, tables flagged for review at extraction, and tables no row can be rolled from
    (`unrollable_note`). A candidate its own rows fail costs a full plan (~0.1 s in a big book):
    after `max_confirm` of those, such candidates are passed over unexamined — neither offered
    nor named — and the list is not `complete`."""
    sc = _Screened([], [], [], complete=True)
    confirmed = 0
    for e in tables:
        if len(sc.clean) + len(sc.flagged) >= MAX_OPTIONS:
            sc.complete = False
            break
        why = ""
        if plan_rows([e]).status == "unrollable":
            if confirmed >= max_confirm:
                sc.complete = False
                continue
            confirmed += 1
            why = unrollable_note(con, e)
        if why:
            sc.dropped.append((e, why))
        elif e.needs_review:
            sc.flagged.append(e)
        else:
            sc.clean.append(e)
    return sc


def unrollable_note(con, table: Entity) -> str:
    """Why no row can be rolled from `table` — its plan, as it would be rolled (duplicates
    collapsed, continuations joined), is 'unrollable' — or '' when one can. The table's own rows
    screen first; only a table they fail pays for the full plan (a continuation can rescue a
    part cut short)."""
    if plan_rows([table]).status != "unrollable":
        return ""
    plan = build_plan(con, collapse_siblings(con, table))
    return plan.note if plan.status == "unrollable" else ""


def content_words(message: str) -> list[str]:
    """The words of a roll message that can name a table (request phrasing, pronouns, dice and
    numbers removed), lowercased, in order, without repeats. An ordinal stays when a name word
    follows it ('3rd level', 'second level down'); as a list index ('the 2nd one') it goes."""
    toks = _WORD.findall(message.lower())
    out: list[str] = []
    for i, w in enumerate(toks):
        keep = (_ordinal_role(toks, i) == "name" if _ordinal_of(w) is not None
                else _is_name_word(w))
        if keep and w not in out:
            out.append(w)
    return out


def _is_name_word(w: str) -> bool:
    return len(w) >= 2 and w not in _STOP and not _DICE_WORD.match(w) and _ordinal_of(w) is None


def _ordinal_of(w: str) -> int | None:
    if w in _ORDINAL_WORDS:
        return _ORDINAL_WORDS[w]
    m = _NTH.match(w)
    return int(m.group(1)) if m else None


def _ordinal_role(toks: list[str], i: int) -> str:
    """How the ordinal toks[i] is used: 'name' before a name word ('Second Level Down'), '' in
    'for the first time', else 'index' ('the second one', 'the 3rd', 'the last')."""
    nxt = toks[i + 1] if i + 1 < len(toks) else ""
    if nxt in ("time", "times"):
        return ""
    return "name" if _is_name_word(nxt) else "index"


def _list_index(message: str) -> int | None:
    """The list entry a message points at: '#2', 'option 3', 'the second one', 'the last'."""
    m = _LIST_INDEX.search(message)
    if m:
        return int(m.group(1))
    toks = _WORD.findall(message.lower())
    for i, w in enumerate(toks):
        n = _ordinal_of(w)
        if n is not None and _ordinal_role(toks, i) == "index":
            return n
    return None


def _pronoun(message: str) -> bool:
    """'it' / 'that' / 'this' standing for the conversation's table ('roll it for the villain',
    'I got 12 on that') — not 'that' before a name ('roll on that swamp table')."""
    toks = _WORD.findall(message.lower())
    return any(w == "it" or (w in ("that", "this")
                             and not (i + 1 < len(toks) and _is_name_word(toks[i + 1])))
               for i, w in enumerate(toks))


def _stem(w: str) -> str:
    w = w.lower()
    if len(w) > 4 and w.endswith("ies"):
        return w[:-3] + "y"
    if len(w) > 3 and w.endswith("s") and not w.endswith("ss"):
        return w[:-1]
    return w


def covers(name: str, words: list[str]) -> bool:
    """Every word names part of `name`: equal up to a plural, or a prefix of a name word
    ('magic' ~ 'Magical', 'encounter' ~ 'Encounters')."""
    toks = [_stem(t) for t in _WORD.findall(name.lower())]
    return bool(words) and all(_word_in(_stem(w), toks) for w in words)


def _word_in(w: str, toks: list[str]) -> bool:
    return any(t == w or (len(w) >= 4 and t.startswith(w)) for t in toks)


def named_tables(con, words: list[str], all_words: bool = True, limit: int = 200,
                 books: list[str] | None = None) -> list[Entity]:
    """Tables whose NAME holds the words (every word, or any), best FTS rank first; only those
    of the files `books` when given."""
    terms = [f'"{_stem(w)}"*' for w in words if _WORD.fullmatch(w)]
    if not terms:
        return []
    expr = "name : (" + (" AND " if all_words else " OR ").join(terms) + ")"
    in_books = f" AND e.source_pdf IN ({','.join('?' * len(books))})" if books else ""
    try:
        rows = con.execute(
            "SELECT e.json FROM entities_fts f JOIN entities e ON e.id = f.entity_id "
            f"WHERE entities_fts MATCH ? AND e.kind = 'table'{in_books} ORDER BY f.rank LIMIT ?",
            (expr, *(books or []), limit)).fetchall()
    except Exception as exc:  # noqa: BLE001 — a malformed FTS query is a no-match, not a 500
        log.debug("table name search failed for %r: %s", expr, exc)
        return []
    return [Entity.model_validate_json(r[0]) for r in rows]


def _named(tables: list[Entity], words: list[str], message: str) -> list[Entity]:
    """The `tables` whose name holds every word, narrowed and ranked (`_narrow`, `_rank`)."""
    return _rank(_narrow(_distinct([e for e in tables if covers(e.name, words)]), message), words)


def _library_named(con, words: list[str], message: str) -> list[Entity]:
    """Library tables named by `words`: every word in the table's name — or, failing that, the
    words its name lacks in its book's file name ('the traits table from floral dragons')."""
    hits = [e for e in named_tables(con, words) if covers(e.name, words)]
    if not hits and len(words) > 1:
        hits = _book_named(con, words)
    return _rank(_narrow(_distinct(hits), message), words)


def _book_named(con, words: list[str]) -> list[Entity]:
    """Tables of the book(s) whose file name holds the most of the words: every word is in the
    table's name or the book's file name, and at least one is in the table's name."""
    groups: dict[tuple[str, ...], list[str]] = {}      # the words a file name holds -> files
    # every file (the source_pdf index answers this; a file without tables matches no name)
    for (pdf,) in con.execute("SELECT DISTINCT source_pdf FROM entities"):
        toks = [_stem(t) for t in _WORD.findall(pdf.lower())]
        in_book = tuple(w for w in words if _word_in(_stem(w), toks))
        if in_book:
            groups.setdefault(in_book, []).append(pdf)
    best: list[Entity] = []
    most = 0
    for in_book in sorted(groups, key=len, reverse=True):
        if len(in_book) < most:
            break
        rest = [w for w in words if w not in in_book]
        # every other word in the name; or, all words in the file name, any of them in the name
        hits = [e for e in named_tables(con, rest or list(in_book), all_words=bool(rest),
                                        books=groups[in_book])
                if covers(e.name, rest) or not rest]
        if hits:
            best += hits
            most = len(in_book)
    return best


def _narrow(tables: list[Entity], message: str) -> list[Entity]:
    """Keep the tables with the die ('the d20 one') or on the page ('p.45') the message states,
    when any are."""
    m = _STATED_DIE.search(message)
    if m:
        die = (int(m.group(1) or 1), 100 if m.group(2) == "%" else int(m.group(2)))
        tables = [e for e in tables if parse_die(e.die) == die] or tables
    m = _STATED_PAGE.search(message)
    if m:
        tables = [e for e in tables if int(m.group(1)) in e.pages] or tables
    return tables


def _rank(tables: list[Entity], words: list[str]) -> list[Entity]:
    """The exact name first, then the names with the fewest words beyond the request (the
    input's FTS order breaks ties): 'Traits' before 'Personality Traits of the …'."""
    return sorted(tables, key=lambda e: _extra_words(e, words))


def _extra_words(e: Entity, words: list[str]) -> int:
    """How many name words of `e` the request's `words` don't name: 0 for the exact name."""
    stems = [_stem(w) for w in words]
    return sum(1 for t in content_words(_DIE_SUFFIX.sub("", e.name))
               if not any(_word_in(s, [_stem(t)]) for s in stems))


def _partial_matches(con, words: list[str]) -> list[Entity]:
    """Tables naming the most of the words (when no table names them all)."""
    if len(words) < 2:
        return []
    stems = [_stem(w) for w in words]
    scored = []
    for e in named_tables(con, words, all_words=False):
        toks = [_stem(t) for t in _WORD.findall(e.name.lower())]
        scored.append((sum(_word_in(w, toks) for w in stems), e))
    best = max((s for s, _ in scored), default=0)
    return _distinct([e for s, e in scored if s == best and s > 0])[:MAX_OPTIONS] if best else []


def _distinct(tables: list[Entity]) -> list[Entity]:
    """One entry per table, in input order: a duplicate extraction of a table already listed
    (`same_table`) is dropped. Same-name tables with different rows both stay — two cards on one
    page can share a heading, and only their rows tell them apart."""
    out: list[Entity] = []
    kept: dict[tuple, list[Entity]] = {}       # by `_sibling_key`: only those can be the same
    for e in tables:
        group = kept.setdefault(_sibling_key(e), [])
        if not any(same_table(e, o) for o in group):
            out.append(e)
            group.append(e)
    return out


def _latest_shown(session) -> list[str]:
    """Ids of the most recent list shown in the conversation."""
    for t in reversed(getattr(session, "turns", None) or []):
        if t.shown_ids:
            return list(t.shown_ids)
    return []


def _shown_entities(con, session, last_id: str | None) -> list[Entity]:
    """Every entry shown in the conversation, most recent first, plus the last rolled table."""
    ids: list[str] = []
    for t in reversed(getattr(session, "turns", None) or []):
        ids += [i for i in t.shown_ids if i not in ids]
    if last_id and last_id not in ids:
        ids.append(last_id)
    return _entities(con, ids)


def _entities(con, ids: list[str]) -> list[Entity]:
    """Entities by id, in `ids` order (missing ids dropped)."""
    if not ids:
        return []
    found: dict[str, Entity] = {}
    for i in range(0, len(ids), 500):
        chunk = ids[i:i + 500]
        marks = ",".join("?" * len(chunk))
        for r in con.execute(f"SELECT json FROM entities WHERE id IN ({marks})", chunk):
            e = Entity.model_validate_json(r[0])
            found[e.id] = e
    return [found[i] for i in ids if i in found]


# --- the plan: which rows, which die, can it be rolled -----------------------------------
_DIE = re.compile(r"^\s*(\d*)\s*d\s*(\d+)\s*$", re.IGNORECASE)
_HEADER_DIE = re.compile(
    r"(?<![\w+\-])(\d?)\s*d\s*(4|6|8|10|12|20|100|%)(?![\w+]|\s*\+|\s*\d)", re.IGNORECASE)
_DIE_SUFFIX = re.compile(r"\s*\(\d*d\d+\)\s*$", re.IGNORECASE)   # synthesized '… (1d20)'
_TERMINAL = re.compile(r"[.!?)\]\"'”’:;]\s*$")
_GLYPHS = str.maketrans({"–": "-", "—": "-", "−": "-", "‐": "-", "’": "'", "‘": "'",
                         "“": '"', "”": '"'})


@dataclass
class Plan:
    """How a table is rolled. `rows` are (part index, row) in table order; `n`d`faces` is the
    die; `status` is ok | gaps | overlaps | fragmented | die_conflict | unrollable."""
    parts: list[Entity]
    rows: list[tuple[int, TableRow]]
    n: int
    faces: int
    status: str
    dice_source: str = "stored"           # 'header': the page declares this die
    declared: tuple[int, int] | None = None
    declared_page: int | None = None
    cover: float = 0.0
    gaps: list[int] = field(default_factory=list)
    overlaps: list[int] = field(default_factory=list)
    split_pairs: set[int] = field(default_factory=set)   # i: rows i -> i+1 split at a line
    note: str = ""
    target: Entity | None = None          # the table asked for (a part of `parts`)

    @property
    def dice(self) -> str:
        return f"{self.n}d{self.faces}" if self.faces else ""

    @property
    def table(self) -> Entity:
        return self.target or self.parts[0]


def parse_die(die: str | None) -> tuple[int, int] | None:
    m = _DIE.match(die or "")
    return (int(m.group(1) or 1), int(m.group(2))) if m else None


def row_values(row: TableRow, faces: int) -> list[int]:
    """The die results a row covers. On a d100 '00' is 100: '96-00' covers 96..100, and a table
    numbered 00-99 has its '00' row on 100. A reversed range trusts only its first key."""
    lo, hi = row.lo, row.hi
    if faces == 100 and hi == 0 and lo > 0:
        hi = 100
    hi = max(hi, lo)
    return [100 if faces == 100 and v == 0 else v for v in range(lo, hi + 1)]


def row_key(row: TableRow, faces: int) -> str:
    """The row's roll range as the book prints it ('00' kept on a d100)."""
    def fmt(v: int) -> str:
        return "00" if faces == 100 and v == 0 else str(v)
    return fmt(row.lo) if row.lo == row.hi else f"{fmt(row.lo)}–{fmt(row.hi)}"


def split_pairs(rows: list[TableRow]) -> set[int]:
    """Indices i where rows i and i+1 look like one entry split at a line break: row i is
    prose-length and unterminated, row i+1 starts lowercase."""
    out: set[int] = set()
    for i, (a, b) in enumerate(zip(rows, rows[1:], strict=False)):
        at, bt = (a.text or "").strip(), (b.text or "").strip()
        if len(at) >= FRAG_MIN_LEN and not _TERMINAL.search(at) and re.match(r"[a-z]", bt):
            out.add(i)
    return out


def _span(values: list[int]) -> str:
    return f"{min(values)}–{max(values)}" if values else "none"


def plan_rows(parts: list[Entity], declared: tuple[int, int] | None = None,
              declared_page: int | None = None) -> Plan:
    """Decide how (and whether) to roll the rows of `parts` (one table, possibly continued over
    several entities). `declared` is the die the page states in the table's header, if any:
    it checks the stored die, it never replaces it — except a declared NdF (N > 1) whose range
    N..N*F is exactly the rows' span ('2d6' over rows 2-12). Statuses, first match wins:
    unrollable (non-standard die, or under MIN_COVER of the results recovered), die_conflict,
    fragmented, gaps, overlaps, ok."""
    rows = [(k, r) for k, p in enumerate(parts) for r in p.rows]
    dice = [d for p in parts if (d := parse_die(p.die))]
    if not rows or not dice:
        return Plan(parts, rows, 1, 0, "unrollable", note="no die or rows were extracted")
    n = dice[0][0]
    faces = max(f for _, f in dice)           # a continued table's later part has its full die
    flat = [r for _, r in rows]
    values = sorted({v for r in flat for v in row_values(r, faces)})
    plan = Plan(parts, rows, n, faces, "ok", declared=declared, declared_page=declared_page,
                split_pairs=split_pairs(flat))
    if declared and declared[0] > 1 and (values[0], values[-1]) == (declared[0],
                                                                    declared[0] * declared[1]):
        plan.n, plan.faces = declared
        values = sorted({v for r in flat for v in row_values(r, plan.faces)})
        plan.dice_source = "header"
    elif declared == (n, faces):
        plan.dice_source = "header"
    lo_d, hi_d = plan.n, plan.n * plan.faces
    tally = Counter(v for r in flat for v in set(row_values(r, plan.faces)))
    die_range = range(lo_d, hi_d + 1)
    plan.gaps = [v for v in die_range if not tally[v]]
    plan.overlaps = [v for v in die_range if tally[v] > 1]
    plan.cover = sum(1 for v in die_range if tally[v]) / len(die_range)
    tiled = values == list(range(1, plan.faces + 1)) and not plan.overlaps
    if plan.faces not in STD_FACES and not (plan.n == 1 and plan.faces <= 100 and tiled):
        # a d3 / d30 whose rows run exactly 1..N is that die; anything else (rows 1-123, a
        # 1d101) is an extraction artefact, not a die anyone rolls
        plan.status = "unrollable"
        plan.note = f"its rows run {_span(values)}, which no standard die covers"
    elif plan.cover < MIN_COVER:
        plan.status = "unrollable"
        plan.note = (f"only {plan.cover:.0%} of the {plan.dice} results were recovered "
                     f"(rows {_span(values)})")
    elif declared and plan.dice_source != "header":
        plan.status = "die_conflict"
        plan.note = (f"p.{declared_page} declares {_die_text(declared)}, but extraction found "
                     f"rows {_span(values)}")
    elif (len(plan.split_pairs) >= FRAG_MIN_PAIRS
          and len(plan.split_pairs) / max(1, len(flat) - 1) >= FRAG_MIN_SHARE):
        plan.status = "fragmented"
    elif plan.gaps:
        plan.status = "gaps"
    elif plan.overlaps:
        plan.status = "overlaps"
    return plan


def _die_text(d: tuple[int, int]) -> str:
    return f"d{d[1]}" if d[0] == 1 else f"{d[0]}d{d[1]}"


def build_plan(con, table: Entity) -> Plan:
    """The plan for rolling `table` as the library holds it (pass it through `collapse_siblings`
    first): joined with the entities it continues into or from, and checked against the die the
    first part's page declares."""
    parts = continuation(con, table)
    found = declared_die(con, parts[0])
    plan = plan_rows(parts, found[:2], found[2]) if found else plan_rows(parts)
    plan.target = table
    return plan


def _fold(text: str) -> str:
    return re.sub(r"\s+", " ", (text or "").translate(_GLYPHS)).strip().lower()


def _page_text(con, source_pdf: str, page: int) -> str:
    return " ".join(r[0] for r in con.execute(
        "SELECT text FROM passages WHERE source_pdf=? AND page=? ORDER BY rowid",
        (source_pdf, page)))


def declared_die(con, table: Entity) -> tuple[int, int, int] | None:
    """(n, faces, page) of a die the page declares in the table's header — a 'd20' / '2d6' /
    'd%' within HEADER_WINDOW characters after the table's name and before its first row key —
    or None when the name isn't on the page or no die follows it."""
    if not table.pages or not table.rows:
        return None
    name = _fold(_DIE_SUFFIX.sub("", table.name))
    if len(name) < 4:
        return None
    page = table.pages[0]
    text = _fold(_page_text(con, table.source_pdf, page))
    i = text.find(name)
    if i < 0:
        return None
    window = text[i + len(name): i + len(name) + HEADER_WINDOW]
    first_key = re.search(rf"(?<![\w.])0*{table.rows[0].lo}(?!\w)", window)
    if first_key:
        window = window[:first_key.start()]
    m = _HEADER_DIE.search(window)
    if not m:
        return None
    return int(m.group(1) or 1), 100 if m.group(2) == "%" else int(m.group(2)), page


def _sibling_key(e: Entity) -> tuple:
    """(file, first page, alphanumeric casefolded name): one table's duplicate extractions."""
    return (e.source_pdf, e.pages[0] if e.pages else None,
            re.sub(r"[\W_]", "", e.name.casefold()))


def _texts(e: Entity) -> set[str]:
    return {re.sub(r"\s+", " ", r.text).strip().casefold() for r in e.rows if r.text.strip()}


def same_table(a: Entity, b: Entity) -> bool:
    """Two extractions of ONE table: same file, first page and name, and at least
    SIBLING_OVERLAP of the smaller one's row texts shared. A shared name alone is not enough —
    a page of two creature cards can give both loot tables the same heading."""
    if _sibling_key(a) != _sibling_key(b):
        return False
    ta, tb = _texts(a), _texts(b)
    return bool(ta and tb) and len(ta & tb) >= SIBLING_OVERLAP * min(len(ta), len(tb))


def collapse_siblings(con, table: Entity) -> Entity:
    """The most complete of a table's duplicate extractions (`same_table`); same-name tables
    whose rows differ are different tables and stay apart. Ties keep `table`."""
    if not table.pages:
        return table
    sibs = [table]
    for r in con.execute("SELECT json FROM entities WHERE kind='table' AND source_pdf=? "
                         "AND first_page=? AND id<>?",
                         (table.source_pdf, table.pages[0], table.id)):
        e = Entity.model_validate_json(r[0])
        if same_table(table, e):
            sibs.append(e)
    if len(sibs) == 1:
        return table
    best = max(sibs, key=lambda e: (_completeness(e), e.id == table.id))
    if best is not table:
        log.debug("roll: %s collapsed onto its duplicate %s", table.id, best.id)
    return best


def _completeness(e: Entity) -> tuple[float, int]:
    p = plan_rows([e])
    return p.cover, -len(p.overlaps)


def _extent(e: Entity) -> tuple[int, int, int, int] | None:
    """(n, faces, lowest, highest result) an entity's rows cover under its own stored die."""
    d = parse_die(e.die)
    if not d or not e.rows or not e.pages:
        return None
    vals = [v for r in e.rows for v in row_values(r, d[1])]
    return d[0], d[1], min(vals), max(vals)


def continuation(con, table: Entity) -> list[Entity]:
    """`table` plus the entities it continues into or from: a table whose rows stop short of
    its die continues in a table entity of the same file on the same or next page whose rows
    start at the next key (one missing key allowed), with the same dice count and a die at
    least as large (a cut-off part's die was sized from its own last row). Followed both ways,
    so whichever part was picked, the same table is rolled. A cut-off part's die is no evidence
    against the larger one: a part numbered on from its last key (tables restart at 1) is the
    same table, and the joined plan reports how much of the larger die it covers (a 'd20' sized
    from rows 1-16 can head a four-page d100 table that its prose, not its header, declares)."""
    own = _extent(table)
    if own is None:
        return [table]
    n, f, lo, hi = own
    if hi >= n * f and lo <= n:                # complete on its own: neither loop would join
        return [table]                         # a part, so the file's tables are not loaded
    pool = [e for r in con.execute("SELECT json FROM entities WHERE kind='table' AND source_pdf=?",
                                   (table.source_pdf,))
            if (e := Entity.model_validate_json(r[0])).id != table.id]
    ext = {e.id: x for e in pool if (x := _extent(e))}
    parts = [table]
    exts = {table.id: own}
    used = {table.id}
    while len(parts) < MAX_PARTS:              # forward: the rows after the last part's
        n, f, _, hi = exts[parts[-1].id]
        if hi >= n * f:
            break
        last_page = parts[-1].pages[-1]
        cands = [e for e in pool if e.id not in used and e.id in ext
                 and e.pages[0] in (last_page, last_page + 1)
                 and ext[e.id][0] == n and ext[e.id][1] >= f
                 and ext[e.id][2] in (hi + 1, hi + 2)]
        if not cands:
            break
        nxt = min(cands, key=lambda e: (e.pages[0] - last_page, ext[e.id][2] - hi,
                                        -len(e.rows), e.id))
        parts.append(nxt)
        exts[nxt.id] = ext[nxt.id]
        used.add(nxt.id)
    while len(parts) < MAX_PARTS:              # backward: the rows before the first part's
        n, f, lo, _ = exts[parts[0].id]
        if lo <= n:
            break
        first_page = parts[0].pages[0]
        cands = [e for e in pool if e.id not in used and e.id in ext
                 and first_page in (e.pages[-1], e.pages[-1] + 1)
                 and ext[e.id][0] == n and ext[e.id][1] <= f
                 and ext[e.id][3] < ext[e.id][0] * ext[e.id][1]
                 and ext[e.id][3] in (lo - 1, lo - 2)]
        if not cands:
            break
        prv = min(cands, key=lambda e: (first_page - e.pages[-1], lo - ext[e.id][3],
                                        -len(e.rows), e.id))
        parts.insert(0, prv)
        exts[prv.id] = ext[prv.id]
        used.add(prv.id)
    return parts


# --- rolling ------------------------------------------------------------------------------
@dataclass
class RolledRow:
    lo: int
    hi: int
    key: str                      # the range as printed ('96–00')
    text: str                     # verbatim stored row text
    page: int | None              # the page the row is on (None: somewhere in the table's span)
    match: bool = False           # a whole-table listing: this row covers the user's value


@dataclass
class RollResult:
    """outcome: hit | unreliable_text | missing | ambiguous | refused (a roll or lookup),
    clarify (a question back: several tables fit — `options` — or none is known yet: 'which
    table?'), not_found (no such table), or not_rolled (a suggestion turn's top table that is not
    rolled on its own: `message` says why)."""
    outcome: str
    message: str
    table: Entity | None = None
    citation: str = ""
    dice: str = ""
    dice_source: str = "stored"
    value: int | None = None
    value_source: str = "rng"     # 'user': looked up the user's own roll
    rows: list[RolledRow] = field(default_factory=list)
    status: str = ""              # the plan's status
    caveat: str = ""
    # where the result is printed: {"entity_id", "page"} (see _source), None if nowhere
    source: dict | None = None
    options: list[Entity] = field(default_factory=list)
    lead: str = ""                # shown before the result: which table, what was not counted
    marks: dict[str, tuple[str, str]] = field(default_factory=dict)   # option id -> (kind, why)
    excluded: list[tuple[Entity, str]] = field(default_factory=list)  # not counted: (table, why)
    alternatives: list[tuple[int, Entity]] = field(default_factory=list)  # (card no., table)

    def to_dict(self) -> dict:
        t = self.table
        return {
            "mode": "roll", "outcome": self.outcome, "message": self.message, "lead": self.lead,
            "table": {"id": t.id, "name": t.name, "citation": self.citation} if t else None,
            "dice": self.dice, "dice_source": self.dice_source, "value": self.value,
            "value_source": self.value_source, "status": self.status, "caveat": self.caveat,
            "rows": [{"lo": r.lo, "hi": r.hi, "key": r.key, "text": r.text, "page": r.page,
                      "match": r.match} for r in self.rows],
            "source": self.source,
            "options": [{"id": e.id, "name": e.name, "citation": e.citation(),
                         "die": e.die, "preview": preview(e),
                         "rollable": self.marks.get(e.id, ("",))[0] != "unrollable",
                         "note": self.marks.get(e.id, ("", ""))[1]} for e in self.options],
            "excluded": [{"id": e.id, "name": e.name, "citation": e.citation(), "why": why}
                         for e, why in self.excluded],
            "alternatives": [{"card": k, "id": e.id, "name": e.name, "citation": e.citation(),
                              "say": f"roll the {_nth(k)} one"} for k, e in self.alternatives],
        }


def preview(e: Entity, width: int = 60) -> str:
    """The table's first row, verbatim, cut to `width` characters — what tells apart two tables
    the extraction gave the same name."""
    text = re.sub(r"\s+", " ", e.rows[0].text).strip() if e.rows else ""
    return text if len(text) <= width else text[:width].rstrip() + "…"


def roll_plan(con, plan: Plan, value: int | None = None, rng=None) -> RollResult:
    """Roll `plan` (or, with `value`, look up the user's own roll) and report the outcome. The
    row text is the stored text verbatim; nothing is joined, split, or chosen 'nearest'."""
    t = plan.table
    user = value is not None
    said = str(value)
    if user and value == 0 and plan.n == 1 and plan.faces in (10, 100):
        value = plan.faces                 # percentile dice read '00' (a d10 reads '0') as the top
        said = f"{'00' if plan.faces == 100 else '0'} (= {value})"
    pages = sorted({p for part in plan.parts for p in part.pages})
    base = RollResult("refused", "", table=t, citation=cite(t.source_pdf, pages),
                      dice=plan.dice, dice_source=plan.dice_source, value=value,
                      value_source="user" if user else "rng", status=plan.status,
                      source=_source(t, t.pages[0] if t.pages else None))
    name = f"“{t.name}”"
    if plan.status in ("unrollable", "die_conflict"):
        verb = f"look up {value} on" if user else "roll"
        base.message = (f"I can't {verb} {name} faithfully: {plan.note}. Here is the table as "
                        f"extracted {base.citation}.")
        base.rows = [_rolled(con, plan, k, r, locate=False, value=value) for k, r in plan.rows]
        return base
    lo_d, hi_d = plan.n, plan.n * plan.faces
    if user and not (lo_d <= value <= hi_d):
        base.message = (f"{value} isn't a possible {plan.dice} result ({lo_d}–{hi_d}) for "
                        f"{name} {base.citation} — here is the table as extracted.")
        base.rows = [_rolled(con, plan, k, r, locate=False, value=value) for k, r in plan.rows]
        return base
    if not user:
        rng = rng or secrets.SystemRandom()
        value = sum(rng.randint(1, plan.faces) for _ in range(plan.n))
        base.value = value
    declared = (f"die declared on p.{plan.declared_page}" if plan.dice_source == "header"
                else "")
    if user:
        head = f"You rolled {said} on {name} ({plan.dice}{', ' + declared if declared else ''})"
    else:
        head = f"🎲 {plan.dice} → {value} on {name}" + (f" ({declared})" if declared else "")
    hits = [(i, k, r) for i, (k, r) in enumerate(plan.rows)
            if value in row_values(r, plan.faces)]

    if plan.status == "fragmented":
        base.outcome = "unreliable_text"
        base.rows = [_rolled(con, plan, k, r) for _, k, r in hits]
        where = _where(base.rows, plan)
        base.message = (f"{head}. This table's rows were extracted split at line breaks, so row "
                        f"{value}'s text can't be shown reliably — read row {value} on {where}.")
        base.source = _source(*_hit_part(plan, hits, base.rows))
        return base
    if len(hits) == 1:
        i, k, r = hits[0]
        row = _rolled(con, plan, k, r)
        base.outcome, base.rows = "hit", [row]
        base.citation = cite(plan.parts[k].source_pdf,
                             [row.page] if row.page else plan.parts[k].pages)
        base.source = _source(plan.parts[k], row.page)
        base.caveat = _caveat(plan, i, k, row)
        base.message = f"{head} {base.citation}\n{row.key}: {row.text}"
        if base.caveat:
            base.message += f"\nNote: {base.caveat}"
        return base
    if hits:
        base.outcome = "ambiguous"
        base.rows = [_rolled(con, plan, k, r) for _, k, r in hits]
        base.source = _source(*_hit_part(plan, hits, base.rows))
        base.caveat = (f"the extracted table has {len(hits)} rows covering {value} (an "
                       "extraction error) — all are shown verbatim; check the source page.")
        base.message = (f"{head} {base.citation}: {base.caveat}\n"
                        + "\n".join(f"{x.key}: {x.text}" for x in base.rows))
        return base
    base.outcome = "missing"
    n_results = hi_d - lo_d + 1
    base.message = (f"{head} {base.citation}: row {value} is missing from the extracted table "
                    f"({len(plan.gaps)} of {n_results} results weren't recovered).")
    suspect = _merged_suspect(plan, value)
    if suspect is not None:
        k, r = suspect
        row = _rolled(con, plan, k, r)
        base.rows = [row]
        base.message += (f" Row {row.key} is unusually long and may contain row {value} merged "
                         f"into it during extraction — shown unsplit: «{row.text}».")
    base.message += " Check the source page" + ("." if user else ", or roll again.")
    return base


def _merged_suspect(plan: Plan, value: int) -> tuple[int, TableRow] | None:
    """The row just below a missing value when it is MERGE_RATIO times the median row length:
    the missing row was probably glued onto it by extraction."""
    below = [(k, r) for k, r in plan.rows if max(row_values(r, plan.faces)) == value - 1]
    if not below:
        return None
    median = statistics.median(len(r.text) for _, r in plan.rows)
    k, r = below[0]
    return (k, r) if len(r.text) >= MERGE_RATIO * median else None


def _caveat(plan: Plan, i: int, k: int, row: RolledRow) -> str:
    where = f"p.{row.page}" if row.page else "the source page"
    notes = []
    if i in plan.split_pairs or i - 1 in plan.split_pairs:
        notes.append(f"this row's text may be cut at a line break by extraction — check {where}")
    if plan.parts[k].needs_review:
        notes.append(f"this table was flagged for review at extraction — check {where}")
    return "; ".join(notes) + ("." if notes else "")


def _hit_part(plan: Plan, hits: list, rows: list[RolledRow]) -> tuple[Entity, int | None]:
    if hits:
        return plan.parts[hits[0][1]], rows[0].page
    return plan.table, None


def _where(rows: list[RolledRow], plan: Plan) -> str:
    if rows and rows[0].page:
        return f"p.{rows[0].page}"
    return cite(plan.table.source_pdf, sorted({p for x in plan.parts for p in x.pages}))


def _rolled(con, plan: Plan, k: int, r: TableRow, locate: bool = True,
            value: int | None = None) -> RolledRow:
    """A row as reported. `locate` searches a multi-page part's pages for the row (skipped
    when listing a whole table: its citation already spans the pages); `value` marks the row
    as covering the user's roll."""
    return RolledRow(lo=r.lo, hi=r.hi, key=row_key(r, plan.faces), text=r.text,
                     page=row_page(con if locate else None, plan.parts[k], r),
                     match=value is not None and value in row_values(r, plan.faces))


def row_page(con, part: Entity, row: TableRow) -> int | None:
    """The page a row is printed on: the part's page, or — for a part spanning pages — the
    first of its pages whose text holds the row's opening; None when that can't be told."""
    if len(part.pages) <= 1:
        return part.pages[0] if part.pages else None
    probe = re.sub(r"\W|_", "", row.text.casefold())[:30]
    if len(probe) < 12 or con is None:
        return None
    for p in part.pages:
        if probe in re.sub(r"\W|_", "", _page_text(con, part.source_pdf, p).casefold()):
            return p
    return None


def cite(source_pdf: str, pages: list[int]) -> str:
    """'[file p.3]', '[file p.3–4]', '[file p.3–5, 9]'."""
    pages = sorted(set(pages))
    if not pages:
        return f"[{source_pdf} p.?]"
    runs: list[list[int]] = []
    for p in pages:
        if runs and p == runs[-1][1] + 1:
            runs[-1][1] = p
        else:
            runs.append([p, p])
    return f"[{source_pdf} p." + ", ".join(
        str(a) if a == b else f"{a}–{b}" for a, b in runs) + "]"


def _source(part: Entity, page: int | None) -> dict | None:
    """Where a result is printed: the part's id and the page its row is on — the part's first
    page when the row's page can't be told — or None when the part has no pages. The client
    builds its own link from it (the service's `GET /api/entities/{id}/source[?page=N]`: the
    region crop without `page`, the whole page with it)."""
    if not part.pages:
        return None
    return {"entity_id": part.id, "page": page if page in part.pages else part.pages[0]}


# --- public entry point -------------------------------------------------------------------
def roll_turn(cfg: Config, con, session, message: str, rng=None) -> RollResult:
    """One roll / lookup chat turn over the index's SQLite connection `con` (no embeddings, no
    LLM). Resolves the table (or asks which one), rolls it — or looks up the user's own value —
    and remembers it for 'roll again'. `rng` is injectable (anything with randint); the default
    is the OS entropy source."""
    value = rolled_value(message) if roll_intent(message) == "lookup" else None
    source = "user" if value is not None else "rng"
    target = resolve_target(con, session, message)
    if target.options:
        _remember(cfg, session, message, [e.id for e in target.options])
        lead = target.message or "Several roll tables fit — which one?"
        names = Counter(e.name.casefold() for e in target.options)
        lines = [_option_line(i, e, target.marks.get(e.id), names[e.name.casefold()] > 1)
                 for i, e in enumerate(target.options, 1)]
        k = 2 if len(target.options) > 1 else 1
        say = (f"I rolled a {value} on table #{k}" if value is not None
               else f"roll the {_nth(k)} one")
        return RollResult("clarify", "\n".join([lead, *lines, *_excluded_lines(target.dropped),
                                                f"Say e.g. “{say}”."]),
                          value=value, value_source=source, options=target.options,
                          marks=target.marks, excluded=target.dropped)
    if target.table is None:
        return RollResult("clarify" if target.question else "not_found", target.message,
                          value=value, value_source=source)
    table = collapse_siblings(con, target.table)
    plan = build_plan(con, table)
    result = roll_plan(con, plan, value=value, rng=rng)
    result.lead, result.excluded = "\n".join(_excluded_lines(target.dropped)), target.dropped
    session.last_rolled_id = table.id
    if target.via == "name":                 # found by name: now the table in the conversation
        _remember(cfg, session, message, [table.id])
    log.info("roll: %s -> %s (%s, %s %s)", table.id, result.outcome, plan.status,
             result.dice, result.value)
    return result


def _option_line(i: int, e: Entity, mark: tuple[str, str] | None, namesake: bool) -> str:
    """'2. Forest (1d20) [book p.3]', with the first row when another option has the same name,
    and why it is not counted as a roll table when it isn't (no die shown when it can't be
    rolled)."""
    kind, why = mark or ("", "")
    line = f"{i}. {e.name} " + ("" if kind == "unrollable" else f"({e.die or 'no die'}) ")
    line += e.citation() + (f" — “{preview(e)}”" if namesake else "")
    if kind == "unrollable":
        return line + f" — can't be rolled faithfully: {why}"
    return line + (" — flagged for review at extraction, not counted as a roll table"
                   if kind == "flagged" else "")


def _excluded_lines(dropped: list[tuple[Entity, str]]) -> list[str]:
    lines = [f"Not counted as a roll table: {e.name} {e.citation()} — {why}."
             for e, why in dropped[:MAX_EXCLUDED]]
    if len(dropped) > MAX_EXCLUDED:
        lines.append(f"… and {len(dropped) - MAX_EXCLUDED} more not counted.")
    return lines


def _nth(n: int) -> str:
    """'1st', '2nd', '3rd', '11th', '22nd'."""
    suffix = {1: "st", 2: "nd", 3: "rd"}.get(n % 10, "th")
    return f"{n}{'th' if 10 <= n % 100 <= 20 else suffix}"


def _name_key(e: Entity) -> str:
    return re.sub(r"[\W_]", "", _DIE_SUFFIX.sub("", e.name).casefold())


# --- a suggestion turn that asks for a random result ------------------------------------------
def roll_after_suggest(cfg: Config, con, session, message: str, result,
                       rng=None) -> RollResult | None:
    """The roll a suggestion turn adds when its message asks for a random result
    (`wants_result`: 'give me a random tavern rumour') and its top card is a table: that table
    rolled — only when it rolls cleanly (plan status in AUTO_ROLL, nothing flagged for review) —
    its row verbatim and cited; otherwise a 'not_rolled' note saying why, pointing at a card
    that does roll. A later card with the same name is named with its file and citation, so the
    pick between them is never silent — unless it is the rolled table itself: a duplicate
    extraction (not mentioned) or another part of the same continued table (said to be part of
    the roll, never 'a different table'). None when no result was asked for or the top card is no
    table. The cards stay the conversation's last list ('roll the 2nd one'); a roll is
    remembered for 'roll again'. `cfg` is unused: the signature matches `roll_turn`."""
    if getattr(result, "kind", "") != "suggestion" or not wants_result(message):
        return None
    cards = [s.entity for s in getattr(result, "suggestions", None) or []]
    if not cards or cards[0].kind != "table":
        return None
    top = cards[0]
    table = collapse_siblings(con, top)
    plan = build_plan(con, table)
    why = _not_auto_rolled(top, plan)
    if why:
        res = RollResult("not_rolled", f"Not rolled: the top suggestion, “{top.name}” "
                                       f"{top.citation()}, {why}.",
                         table=table, citation=top.citation(), dice=plan.dice,
                         dice_source=plan.dice_source, status=plan.status,
                         source=_source(table, None))
        alt = next(((k, e) for k, e in enumerate(cards[1:], 2)
                    if e.kind == "table" and not _not_auto_rolled(
                        e, build_plan(con, collapse_siblings(con, e)))), None)
        if alt:
            res.alternatives = [alt]
            res.message += (f" Say “roll the {_nth(alt[0])} one” to roll the {_nth(alt[0])} "
                            f"card, “{alt[1].name}” {alt[1].citation()}.")
        elif plan.status not in ("unrollable", "die_conflict"):
            res.message += " Say “roll the 1st one” to roll it anyway."
        log.info("roll after suggest: %s not rolled (%s)", table.id, plan.status)
        return res
    res = roll_plan(con, plan, rng=rng)
    session.last_rolled_id = table.id
    later = [(k, e) for k, e in enumerate(cards[1:], 2) if e.kind == "table"
             and not (e.id in (top.id, table.id) or same_table(e, top) or same_table(e, table))]
    part_ids = {p.id for p in plan.parts}
    joined = [(k, e) for k, e in later if e.id in part_ids]     # the same table, continued
    res.alternatives = [(k, e) for k, e in later if e.id not in part_ids
                        and not any(same_table(e, p) for p in plan.parts)
                        and _name_key(e) == _name_key(top)]
    res.lead = (f"You asked for a random result, so I rolled the top suggestion, “{top.name}” "
                f"{top.citation()}.")
    for k, e in joined:
        res.lead += (f" The {_nth(k)} card, “{e.name}” {e.citation()}, is another part of the "
                     "same table — its rows are part of this roll.")
    for k, e in res.alternatives:
        res.lead += (f" The {_nth(k)} card, “{e.name}” {e.citation()}, has the same name but is "
                     f"a different table — say “roll the {_nth(k)} one” to roll it instead.")
    log.info("roll after suggest: %s -> %s (%s, %s %s)", table.id, res.outcome, plan.status,
             res.dice, res.value)
    return res


def _not_auto_rolled(card: Entity, plan: Plan) -> str:
    """Why a suggestion turn does not roll `card` on its own ('' when it does)."""
    if plan.status in ("unrollable", "die_conflict"):
        return f"can't be rolled faithfully — {plan.note}"
    if plan.status == "fragmented":
        return ("was extracted with its rows split at line breaks, so a rolled row's text "
                "can't be shown reliably")
    if card.needs_review or any(p.needs_review for p in plan.parts):
        return "was flagged for review at extraction, so it isn't rolled automatically"
    if plan.status not in AUTO_ROLL:
        return f"can't be rolled automatically ({plan.status})"
    return ""


def _remember(cfg: Config, session, message: str, ids: list[str]) -> None:
    """Record tables shown by a roll turn as a turn of the conversation, so 'the 2nd one' and a
    bare 'roll it' refer to them next."""
    from src.answer.suggest import Turn

    turns = getattr(session, "turns", None)
    if turns is None:
        return
    turns.append(Turn(query=message, shown_ids=ids))
    keep = cfg.suggest.history_turns
    if len(turns) > keep:
        del turns[:-keep]
