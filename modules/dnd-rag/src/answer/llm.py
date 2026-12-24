"""The local LLM client (Ollama, `models.llm`) and the grounding of what the model writes.

The LLM only ever works on retrieved text:
- Q&A: `answer_from_passages` asks for an answer from numbered sources, every sentence tagged
  [file.pdf p.N]; `ground_qa` then keeps only the sentences a retrieved source supports.
- Suggestions: `complete_json` returns JSON about a closed candidate set (see suggest.py);
  `drop_unverified` drops any sentence whose proper nouns or numbers are not in the context.
- `guarded_answer` is the one-prompt form with that validator. It refuses on an empty context,
  which `rag eval` checks; `rag ask --llm` does not reach it.
With `models.llm.enabled` off, the server unreachable or a call failing, the three calls return
None and their caller falls back to retrieval only.

Backend: Ollama's HTTP API (`/api/tags`, `/api/chat`) at `models.llm.base_url`, on
localhost/LAN only. The service has no model of its own (ADR-161): the caller names one for each
chat turn with `use_model(model, think)`, which Loreforge takes from the model its DM picked for
the Assistant, so both always use the same one. A call outside `use_model` fails like an
unreachable server. `think` is sent as Ollama's `think` (unless it is None): a model that thinks
writes its thinking apart from the answer, and only the answer is read; the thinking takes time
and counts against `num_predict`, which leaves room for it. `/api/chat` honours `think` for every
model; `/api/generate` ignored it for some.

Turn budget: a chat turn may call the LLM more than once (a suggestion turn condenses the
follow-up, then selects). `turn_budget(seconds)` gives every call inside it one shared deadline:
each call's timeout is capped at the time left, and once it is spent a call raises
`BudgetExhausted` — an ordinary exception, so every caller's existing fallback (no LLM ->
retrieval only) applies.
"""
from __future__ import annotations

import contextvars
import difflib
import json
import re
import textwrap
import time
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass

import httpx

from src.config import Config
from src.ingest.fidelity import extract_numbers, extract_proper_nouns
from src.logging_setup import get_logger

log = get_logger(__name__)

_clock = time.monotonic                      # module-level so tests can drive the budget
_deadline: contextvars.ContextVar[float | None] = contextvars.ContextVar(
    "llm_turn_deadline", default=None)


@dataclass(frozen=True)
class Choice:
    """The model a chat turn asks for, and Ollama's `think` for it (None: send nothing)."""
    model: str
    think: bool | str | None


_choice: contextvars.ContextVar[Choice | None] = contextvars.ContextVar("llm_choice", default=None)

# What a caller may name: an Ollama model name with an optional tag (`inkling-2-mini:26b-a5b`,
# `hf.co/someone/model:Q4_K_M`), and a `think` level such as `low`.
MODEL_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:/+-]{0,199}$")
THINK_LEVEL = re.compile(r"^[a-z][a-z-]{0,15}$")


class NoModel(RuntimeError):
    """No model was named for this call; the caller falls back as if no LLM were running."""


@contextmanager
def use_model(model: str, think: bool | str | None) -> Iterator[None]:
    """Ask `model` (with `think`) in every LLM call made inside the block."""
    token = _choice.set(Choice(model, think))
    try:
        yield
    finally:
        _choice.reset(token)


def chosen() -> Choice | None:
    """The model named for the current call, if any."""
    return _choice.get()


def same_model(a: str, b: str) -> bool:
    """Whether two Ollama names mean one model: a name without a tag is `:latest`."""
    def full(name: str) -> str:
        return name if ":" in name.rsplit("/", 1)[-1] else f"{name}:latest"
    return full(a) == full(b)


class BudgetExhausted(RuntimeError):
    """The turn's LLM budget is spent; the caller falls back as if no LLM were running."""


@contextmanager
def turn_budget(seconds: float) -> Iterator[None]:
    """Share one deadline, `seconds` from now, between every LLM call made inside the block
    (in this thread / context). Nested budgets never extend an outer one."""
    deadline = _clock() + seconds
    outer = _deadline.get()
    token = _deadline.set(deadline if outer is None else min(outer, deadline))
    try:
        yield
    finally:
        _deadline.reset(token)


def remaining_budget() -> float | None:
    """Seconds left in the current turn's budget, or None outside a budget."""
    deadline = _deadline.get()
    return None if deadline is None else deadline - _clock()


def _timeout(limit: float) -> float:
    """`limit`, capped at the turn's remaining budget. Raises BudgetExhausted once it is spent.
    httpx applies a timeout per phase (connect / read / …), not in total; Ollama is called with
    stream=False and answers in one piece, so the read phase is nearly the whole wait."""
    left = remaining_budget()
    if left is None:
        return limit
    if left <= 0:
        raise BudgetExhausted("the turn's LLM time budget is spent")
    return min(limit, left)

_SYSTEM = (
    "You are a retrieval assistant for a Dungeons & Dragons homebrew library. "
    "Answer ONLY using the provided context spans. Do NOT use any outside or general "
    "5e knowledge. Every sentence must be supported by the context and must cite its "
    "source as [file.pdf p.N]. If the context does not contain the answer, reply exactly: "
    "'Not found in your library.' Never invent names, numbers, or statistics."
)

_REFUSAL = "Not found in your library."


def is_available(cfg: Config) -> bool:
    """Whether the backend answers within 2 s (less when the turn's budget has less left)."""
    return installed_models(cfg) is not None


def installed_models(cfg: Config) -> list[str] | None:
    """The models the backend has downloaded, or None when it doesn't answer within 2 s (less
    when the turn's budget has less left) or `models.llm.enabled` is off."""
    if not cfg.models.llm.enabled:
        return None
    try:
        r = httpx.get(cfg.models.llm.base_url.rstrip("/") + "/api/tags", timeout=_timeout(2.0))
        if r.status_code != 200:
            return None
        models = r.json().get("models")
    except Exception:
        return None
    if not isinstance(models, list):
        return []
    return [m["name"] for m in models if isinstance(m, dict) and isinstance(m.get("name"), str)]


def guarded_answer(cfg: Config, query: str, spans: list[str]) -> str:
    """Return a grounded, validated answer, or the refusal string. Returns None only
    if the LLM backend is unreachable (caller falls back to the verbatim path)."""
    if not spans or not any(s.strip() for s in spans):
        return _REFUSAL  # empty context -> refuse (hallucination guard)
    if not is_available(cfg):
        return None

    context = "\n\n".join(spans)
    prompt = f"Context spans:\n{context}\n\nQuestion: {query}\n\nGrounded answer with citations:"
    try:
        raw = _call_ollama(cfg, prompt)
    except Exception as exc:  # noqa: BLE001
        log.warning("LLM call failed: %s", exc)
        return None
    validated = drop_unverified(raw, context)
    return validated or _REFUSAL


def _call_ollama(cfg: Config, prompt: str, system: str | None = None,
                 fmt: str | None = None) -> str:
    choice = _choice.get()
    if choice is None:
        raise NoModel("no language model was named for this call")
    url = cfg.models.llm.base_url.rstrip("/") + "/api/chat"
    payload = {
        "model": choice.model,
        "messages": [{"role": "system", "content": system or _SYSTEM},
                     {"role": "user", "content": prompt}],
        "stream": False,
        "keep_alive": cfg.models.llm.keep_alive,
        "options": {"temperature": cfg.models.llm.temperature,
                    "num_ctx": cfg.models.llm.num_ctx,
                    "num_predict": cfg.models.llm.num_predict},
    }
    if choice.think is not None:
        payload["think"] = choice.think
    if fmt:
        payload["format"] = fmt          # e.g. "json" -> Ollama constrains output to JSON
    r = httpx.post(url, json=payload, timeout=_timeout(cfg.models.llm.timeout_s))
    r.raise_for_status()
    data = r.json()
    used = data.get("prompt_eval_count", 0) + data.get("eval_count", 0)
    if used >= cfg.models.llm.num_ctx - 8:   # Ollama silently drops the prompt's start
        log.warning("LLM context full (%d/%d tokens) — sources may have been cut; raise "
                    "models.llm.num_ctx", used, cfg.models.llm.num_ctx)
    if data.get("done_reason") == "length":   # thinking counts against num_predict too
        log.warning("LLM answer cut at num_predict (%d tokens); raise models.llm.num_predict",
                    cfg.models.llm.num_predict)
    message = data.get("message") or {}
    return message.get("content", "") if isinstance(message, dict) else ""


def complete_json(cfg: Config, system: str, prompt: str):
    """Ask the LLM for a JSON value (object or array) with a custom system prompt.

    Returns the parsed value, or None if the backend is unreachable / the reply is
    not parseable — callers MUST treat None as 'no LLM' and fall back. This never
    produces entity content itself; suggest.py only feeds it a closed candidate set.
    """
    if not is_available(cfg):
        return None
    try:
        raw = _call_ollama(cfg, prompt, system=system, fmt="json")
    except Exception as exc:  # noqa: BLE001
        log.warning("LLM json call failed: %s", exc)
        return None
    raw = (raw or "").strip()
    try:
        return json.loads(raw)
    except Exception:
        m = re.search(r"(\{.*\}|\[.*\])", raw, re.DOTALL)  # tolerate fences / stray prose
        if m:
            try:
                return json.loads(m.group(1))
            except Exception:
                return None
        return None


_QA_SYSTEM = (
    "You are a rules and lore assistant for a Dungeons & Dragons library. Answer the question "
    "using ONLY the numbered sources below.\n"
    "- End EVERY sentence and EVERY list item with the EXACT tag of the source it comes from, "
    "placed before the sentence's final period, e.g. [Book.pdf p.12]. Sentences without a tag "
    "are deleted before the user sees them.\n"
    "- Be complete but brief: give every step, condition and level the sources state that "
    "answers the question, never shortening a list with 'such as' or 'etc.'; name the entries of "
    "a long table or list briefly instead of copying them.\n"
    "- Cover EVERY book in the sources that answers the question: one short paragraph per book, "
    "starting with the book's title in plain words (no file extension or page number), the most "
    "complete source first. Present several versions in "
    "one book (e.g. statblocks at different CRs) separately too. Never merge books or say they "
    "agree unless the sources say so. Keep each book to about 80 words and the whole answer to "
    "about 400 words.\n"
    "- State only what the sources say: no outside D&D knowledge, and no reasons, comparisons "
    "or conclusions the sources do not state. Never invent rules, names, or numbers.\n"
    "- Keep every condition and qualifier the source attaches (only, unless, if, except, "
    "optional, setting-specific), and say when a rule is optional or belongs to a particular "
    "setting.\n"
    "- If the sources do not answer the question, reply exactly: 'Not in your library.' and "
    "nothing else."
)


def answer_from_passages(cfg: Config, query: str, sources: list[tuple[str, str]]) -> str | None:
    """sources = [(citation, text), …]. Returns the model's reply as written (the caller
    grounds it with `ground_qa`); the refusal string if there are no sources; or None if the LLM
    backend is unreachable or the call fails (caller then returns the passages verbatim)."""
    if not sources:
        return _REFUSAL
    if not is_available(cfg):
        return None
    blocks = "\n\n".join(f"Source {i} — {cite}:\n{text}"
                         for i, (cite, text) in enumerate(sources, 1))
    prompt = (f"Sources:\n{blocks}\n\nQuestion: {query}\n\n"
              "Answer, citing each claim with its exact [file p.N] tag:")
    try:
        return _call_ollama(cfg, prompt, system=_QA_SYSTEM)
    except Exception as exc:  # noqa: BLE001
        log.warning("LLM QA call failed: %s", exc)
        return None


_CITE = re.compile(r"\[[^\]]*?p\.?\s*\d+[^\]]*\]")   # a [file … p.N] citation marker
_CITE_PARTS = re.compile(r"^\[\s*(.*?)[\s,;]*p\.?\s*(\d+)\s*\]$", re.DOTALL)
_TAGS_ONLY = re.compile(r"^(?:\s|[.,;:!?)]|\x00\d+\x00)+$")   # a fragment that is just tags
_BULLET = re.compile(r"^\s*(?:[-*+•]|\d{1,3}[.)])\s+")          # a list-item marker
_HEAD = re.compile(r"#{1,6}\s.*|\*\*[^*]+\*\*|__[^_]+__")         # markdown / bold heading
_NAME = re.compile(r"\b[A-Z][a-zA-Z'’-]{2,}")                     # a capitalised word
_ABBR = re.compile(r"\b[A-Z]{2,3}\b")                              # 'DC', 'AC', 'STR', 'CR'
# standard 5e statblock abbreviations and the terms a statblock spells out
_ABBR_TERMS = {"AC": r"armou?r\s+class", "HP": r"hit\s+points?", "CR": r"challenge",
               "STR": r"strength", "DEX": r"dexterity", "CON": r"constitution",
               "INT": r"intelligence", "WIS": r"wisdom", "CHA": r"charisma",
               "XP": r"experience", "PB": r"proficiency\s+bonus"}
# a sentence that denies (a verdict 'No, …', 'there are no rules for …'): its source can't back
# it lexically — the same words appear in the passage that states the rule
_DENIAL = re.compile(r"^\W*(?:no|not|none|nothing|never)\b|\bthere(?:'s|\s+(?:is|are|was|were))"
                     r"\s+(?:no|not)\b|\bthere\s+(?:is|are|was|were)n'?t\b", re.IGNORECASE)

# Lexical support: the share of a sentence's content words found in the text of the source it
# cites. Calibrated on live answers (reports/verify/calib): faithful paraphrases score >= 0.5,
# misattributed or unsupported sentences <= 0.45.
_SUPPORT_MIN = 0.5
# An uncited sentence that inherits a neighbour's citation must clear more: two thirds of its
# content words (all of them below three words) — on the recorded probes every faithful inherited
# sentence scores >= 0.67, while a fabricated line next to a cited one can reach 0.5.
_INHERIT_MIN = (2, 3)
_ANSWER_WORDS = frozenset({"yes"})       # an answer particle, not a claim word to check
_STOP = frozenset("""a an the and or but if then than that this these those there their them
they it its is are was were be been being has have had do does did of in on at to for from by
with as into onto over under about after before while when where which who whom whose what why
how can could may might must shall should will would not no nor so such also any each every all
some more most other same own only very just your you his her he she we our us one ones per via
both either according provided source sources described describes detail details mentioned
mention states stated book document library additionally however instead specifically example
including include includes various like etc""".split())


def _stem(w: str) -> str:
    for suf in ("ing", "edly", "ed", "es", "s", "ly"):
        if len(w) > len(suf) + 3 and w.endswith(suf):
            w = w[: -len(suf)]
            break
    return w[:-1] if len(w) > 4 and w.endswith("e") else w


def content_words(text: str) -> set[str]:
    return {_stem(w) for w in re.findall(r"[a-z][a-z'-]{2,}", text.lower()) if w not in _STOP}


def _cite_parts(c: str) -> tuple[str, int | None]:
    m = _CITE_PARTS.match(c.strip())
    return (re.sub(r"\s+", "", m.group(1).lower()), int(m.group(2))) if m else ("", None)


def _resolve(marker: str, keys: list[tuple[str, int | None]]) -> set[int]:
    """Map a citation the model wrote to the retrieved source(s) it names — every chunk of that
    file+page. Accepts the exact tag, a path suffix ("[Book_1.pdf p.3]" for
    "[Fateforge/Book_1.pdf p.3]"), stray whitespace, a near-miss filename on the same page, or a
    bare "[p.N]" when only one file has page N."""
    file, page = _cite_parts(marker)
    if page is None:
        return set()
    same_page = {i: f for i, (f, p) in enumerate(keys) if p == page}
    # in retrieval order, so that of two equally close names the better-ranked source wins
    files = list(dict.fromkeys(same_page.values()))
    if file:
        hit = {f for f in files if f == file or f.endswith("/" + file)}
        if not hit:
            best = max(files, default="", key=lambda f: difflib.SequenceMatcher(None, f, file).ratio())
            hit = {best} if best and difflib.SequenceMatcher(None, best, file).ratio() >= 0.85 else set()
    else:
        hit = set(files) if len(files) == 1 else set()
    return {i for i, f in same_page.items() if f in hit}


def _bracket_bare_citations(text: str, sources: list[tuple[str, str]]) -> str:
    """'Dungeon Master's Guide.pdf p.272' (or '… on page 272') written without brackets ->
    '[… p.272]', for the retrieved files only (so the page number isn't mistaken for a claimed
    number)."""
    files = [m.group(1) for m in (_CITE_PARTS.match(c) for c, _ in sources) if m]
    # longest first; equally long names stay in retrieval order, the same in every run
    names = sorted(dict.fromkeys(n for f in files for n in (f, f.rsplit("/", 1)[-1])),
                   key=len, reverse=True)

    def repl(m: re.Match, name: str) -> str:
        # at the start of a line or sentence the reference names the book as a heading
        # ('Book.pdf p.12:') or a subject ('Book.pdf p.12 adds …'): keep its title as words, the
        # tag after it — a bare leading tag would be taken for the previous sentence's citation
        tag = f"[{name} p.{m.group(1)}]"
        before = m.string[m.string.rfind("\n", 0, m.start()) + 1: m.start()]
        if not before.strip(" \t*_#>-•") or re.search(r"[.!?]\s+$", before):
            return f"{re.sub(r'(?i)[.]pdf$', '', name.rsplit('/', 1)[-1])} {tag}"
        return tag

    for name in names:
        text = re.sub(rf"(?<![\[/]){re.escape(name)},?\s+(?:on\s+)?(?:pages?\s*|p\.?\s*)(\d+)"
                      r"(?![^\[\n]*\])", lambda m, n=name: repl(m, n), text)
    return text


def _tag_line(line: str) -> bool:
    """A line holding only citation tags, also as a list item ('- [Book.pdf p.3]')."""
    if not line.strip():
        return False
    if _TAGS_ONLY.match(_CITE.sub("\x000\x00", line)):
        return True
    return bool(_BULLET.match(line) and _CITE.search(line)
                and _TAGS_ONLY.match(_CITE.sub("\x000\x00", _BULLET.sub("", line, count=1))))


def _merge_tag_lines(lines: list[str]) -> list[str]:
    """Tags on their own line (bulleted or not) belong to the claim on the line above them:
    'AC is 15 according to:\\n- [A p.5]\\n- [A p.3]' -> 'AC is 15 according to: [A p.5]
    [A p.3]'. They cross a blank line only after such a lead-in (ending with ':') — a trailing
    list of the answer's sources is not the last claim's citation."""
    out: list[str] = []
    for line in lines:
        last = next((k for k in range(len(out) - 1, -1, -1) if out[k].strip()), None)
        if last is not None and last < len(out) - 1 \
                and not _CITE.sub("", out[last]).rstrip().endswith(":"):
            last = None
        if last is not None and _tag_line(line) and not line.rstrip().endswith(":"):
            out[last] += " " + _BULLET.sub("", line, count=1).strip()
        else:
            out.append(line)
    return out


def _is_head(line: str) -> bool:
    """A lead-in ('Each level has these effects:') or a heading ('**CR 7 version**',
    '## Chases'), also as a list item: it opens a block holding the lines under it."""
    s = _BULLET.sub("", _CITE.sub("", line)).strip()
    return s.endswith(":") or bool(_HEAD.fullmatch(s))


def _blocks(lines: list[str]) -> list[int]:
    """Block number of each line. A block is a paragraph (lines between blank lines) or a list
    or heading group: a lead-in/heading line starts a new block holding the lines under it —
    for a list-item heading, the lines indented below it. A blank line right after a lead-in or
    between two list items does not end the block."""
    out: list[int] = []
    b, prev, blank, scope = -1, None, False, None
    for ln in lines:
        if not ln.strip():
            out.append(b)
            blank = True
            continue
        indent, bullet, head = len(ln) - len(ln.lstrip()), bool(_BULLET.match(ln)), _is_head(ln)
        if prev is None or head or (scope is not None and indent <= scope) or \
                (blank and not (_is_head(prev) or (bullet and _BULLET.match(prev)))):
            b += 1
            scope = indent if head and bullet else None
        out.append(b)
        prev, blank = ln, False
    return out


def _with_tags(s: str, tags: list[str]) -> str:
    """'Speed 30.' + tags -> 'Speed 30 [A.pdf p.3].' (tags before the final punctuation)."""
    m = re.match(r"^(.*?)([.!?:;]*)$", s, re.DOTALL)
    return f"{m.group(1).rstrip()} {' '.join(tags)}{m.group(2)}"


def ground_qa(text: str, sources: list[tuple[str, str]]) -> str:
    """Prose-grounding for Q&A (drop_unverified is too strict for paraphrased rules).

    A cited sentence is kept only if a retrieved source it cites SUPPORTS it: most of its
    content words (at least one) and every number appear in that source's text, a number as a
    whole number ('12' is not in '112'). One cited to the wrong retrieved source is re-cited to
    the one that does support it. Citations are rewritten to the exact retrieved tag, and a tag
    whose source backs no word or number of the sentence is removed. Tag-only lines (also
    bulleted) attach to the claim above them.

    Models often cite once per paragraph, at the end of a list, or on a heading. An uncited
    sentence (or list line) therefore inherits the citation of the nearest cited sentence in
    its block (see `_blocks`) — the following one, else the preceding one — and is kept only if
    that source supports it, more strictly than a cited one: two thirds of its content words
    (all of them below three words; naming the cited book is not a claim), every number, every
    proper name (also a sentence-initial one that is no ordinary word of the sources) and every
    abbreviation ('DC', 'STR') must be in the source; it must contain something checkable and
    must not deny ('No, …', 'there are no …'), which the source's own words would seem to back.
    A lead-in or heading is kept on inheritance only with a kept line under it, and a list
    marker only with its item. Rendering keeps per-claim traceability: every kept sentence is
    covered by the first tag at or after it — the block's own tag where the model put it, else
    a tag added at the end of the inherited run. Uncited sentences with no supporting
    neighbour, unsupported and tag-only sentences are dropped. Line structure (paragraphs,
    nested lists) is kept."""
    keys = [_cite_parts(c) for c, _ in sources]
    src_words = [content_words(t) for _, t in sources]
    src_nums = [extract_numbers(t) for _, t in sources]
    src_norm = [re.sub(r"[\s,]", "", t.lower()) for _, t in sources]
    src_low = [t.lower() for _, t in sources]
    plain = {w for _, t in sources                        # words the books write in lower case
             for w in re.findall(r"\b[a-z][a-z'-]+", t.replace("’", "'"))}
    src_files = []           # a book mention: the file's path, folders, name, with/without .pdf
    for c, _ in sources:
        m = _CITE_PARTS.match(c)
        f = m.group(1) if m else ""
        # longest first; equally long names stay in path order (here and below), so which
        # of two overlapping names is taken out of a sentence does not change between runs
        src_files.append(sorted(dict.fromkeys(
            n for x in (f, *f.split("/")) for n in (x, re.sub(r"(?i)\.pdf$", "", x))
            if len(n) > 3), key=len, reverse=True))

    def has_num(n: str, ids) -> bool:
        """`n` is a whole number of a source: '12' is not in '112', nor '3' in '30' or '1.5'."""
        whole = re.compile(rf"(?<![\d.]){re.escape(n)}(?!\d|\.\d)")
        return any(n in src_nums[i] or whole.search(src_norm[i]) for i in ids)

    def supported(ws: set[str], nums: set[str], ids: set[int]) -> bool:
        hits = len(ws & set().union(*(src_words[i] for i in ids)))
        if not (hits or nums):
            return False                     # nothing the source backs ('Sources: [A] [B]')
        if len(ws) >= 3 and hits < _SUPPORT_MIN * len(ws):
            return False
        return all(has_num(n, ids) for n in nums)

    def has_abbr(a: str, ids) -> bool:
        """An all-caps abbreviation ('DC', 'STR') is written so in a source — or, for the
        standard 5e statblock terms, spelled out ('AC' for 'Armor Class')."""
        rx = rf"\b{a}\b" + (rf"|\b{_ABBR_TERMS[a]}" if a in _ABBR_TERMS else "")
        return any(re.search(rx, sources[i][1], re.IGNORECASE if a in _ABBR_TERMS else 0)
                   for i in ids)

    def backs(ws: set[str], nums: set[str], ids: set[int]) -> bool:
        """The source(s) behind one tag hold at least one word or number of the sentence."""
        ws = {w.rstrip("'") for w in ws}
        return any({w.rstrip("'") for w in src_words[i]} & ws for i in ids) or \
            any(has_num(n, ids) for n in nums)

    titles = sorted(dict.fromkeys(n for fs in src_files for n in fs), key=len, reverse=True)

    def ground(s: str) -> tuple[str, list[str]] | None:
        resolved = {m: _resolve(m, keys) for m in _CITE.findall(s)}
        ids = set().union(*resolved.values())
        if not ids:
            return None                                   # no valid citation -> drop
        content = re.sub(r"\s+([.,;:!?])", r"\1", _CITE.sub("", s)).strip()
        if not re.search(r"[A-Za-z0-9]{2}", content):
            return None                                   # just tags, no claim
        for name in titles:                               # a book named as the subject is no
            content = re.sub(rf"(?<!\w){re.escape(name)}(?!\w)", " ", content, flags=re.I)
        ws, nums = content_words(content), extract_numbers(content)   # claim ('…_EN_2021-04-28')
        if supported(ws, nums, ids):                      # exact retrieved tags, in place
            keep = {m: r for m, r in resolved.items() if r and backs(ws, nums, r)}
            out = _CITE.sub(lambda m: sources[min(keep[m.group(0)])][0]
                            if m.group(0) in keep else "", s)
            out = re.sub(r"(\[[^\]]+\])(?:\s*\1)+", r"\1", out)     # "[A][A]" -> "[A]"
            out = re.sub(r"\s*(?:…|\.\.\.)\s*(?=\[)", " ", out)     # "rule… [A]" -> "rule [A]"
            out = re.sub(r"\s+([.,;:!?])", r"\1", re.sub(r"[ \t]{2,}", " ", out)).strip()
            return out, list(dict.fromkeys(_CITE.findall(out)))
        best = max(range(len(sources)), key=lambda i: (
            sum(has_num(n, {i}) for n in nums), len(ws & src_words[i])))
        if best in ids or not supported(ws, nums, {best}):
            return None                                   # nothing retrieved supports it
        tag = sources[best][0]                            # re-cite to the supporter
        return _with_tags(content, [tag]), [tag]

    def inherits(s: str, tags: list[str]) -> list[str] | None:
        """The tags (of `tags`) whose sources support an uncited sentence (strict check), or
        None if they don't."""
        ids = set().union(*(_resolve(t, keys) for t in tags))
        if not ids:
            return None
        content = s.replace("’", "'")
        if _DENIAL.search(content):
            return None                                   # 'No, there are no rules for …'
        for name in sorted(dict.fromkeys(n for i in sorted(ids) for n in src_files[i]),
                           key=len, reverse=True):
            content = re.sub(rf"(?<!\w){re.escape(name)}(?!\w)", " ", content, flags=re.I)
        ws = {w.rstrip("'") for w in content_words(content)} - _ANSWER_WORDS   # horror's=horror
        nums = extract_numbers(content)
        abbrs = {a for a in _ABBR.findall(content) if a.lower() not in _STOP}
        if not (ws or nums or abbrs):
            return None                                   # nothing to check ('No.', '1.')
        words = {w.rstrip("'") for i in ids for w in src_words[i]}
        need = len(ws) if len(ws) < 3 else _INHERIT_MIN[0] * len(ws) / _INHERIT_MIN[1]
        if len(ws & words) < need or not all(has_num(n, ids) for n in nums):
            return None
        if not all(has_abbr(a, ids) for a in abbrs):
            return None                                   # 'DC 15' where the source says 'AC'
        first = re.match(r"[\W\d_]*", content).end()
        names = []
        for m in _NAME.finditer(content):
            n = re.sub(r"'s$", "", m.group()).lower()     # the first word is capitalised anyway:
            if m.start() != first or not (n in _STOP or n in _ANSWER_WORDS or n in plain):
                names.append(n)                           # a name unless an ordinary word
        if not all(n in words or _stem(n) in words or any(n in src_low[i] for i in ids)
                   for n in names):
            return None                                   # a name the sources don't have
        return [t for t in tags if backs(ws, nums, r := _resolve(t, keys))
                or any(has_abbr(a, r) for a in abbrs)] or None

    lines = _merge_tag_lines(_bracket_bare_citations(text, sources).splitlines())
    block = _blocks(lines)
    marker = [(mk.group(0) if (mk := _BULLET.match(ln)) else ln[: len(ln) - len(ln.lstrip())])
              for ln in lines]                            # a list marker stays with its item
    units = [{"line": n, "s": s, "b": block[n], "marks": _CITE.findall(s)}
             for n, ln in enumerate(lines) for s in sentences(ln[len(marker[n]):])]
    for u in units:                                       # cited sentences: own citation
        if u["marks"]:
            resolved = [_resolve(m, keys) for m in u["marks"]]
            u["model"] = list(dict.fromkeys(sources[min(r)][0] for r in resolved if r))
            if g := ground(u["s"]):
                u["out"], u["tags"] = g
    cited = [k for k, u in enumerate(units) if u.get("model")]
    for k, u in enumerate(units):                         # uncited: inherit within the block
        if u["marks"]:
            continue
        after = next((j for j in cited if j > k and units[j]["b"] == u["b"]), None)
        before = next((j for j in reversed(cited) if j < k and units[j]["b"] == u["b"]), None)
        for j in (after, before):
            if j is None:
                continue
            v = units[j]
            options = [v["tags"]] if "out" in v else []
            for tags in [*options, v["model"]]:
                if got := inherits(u["s"], tags):
                    u["out"], u["tags"], u["inherited"] = \
                        re.sub(r"\s+([.,;:!?])", r"\1", u["s"]).strip(), got, True
                    break
            if "out" in u:
                break
    for k, u in enumerate(units):     # an inherited lead-in/heading needs a kept line under it
        if u.get("inherited") and _is_head(u["s"]) and not any(
                "out" in v and v["b"] == u["b"] and not _is_head(v["s"]) for v in units[k + 1:]):
            del u["out"]
    covered: dict[int, frozenset] = {}                    # block -> next tag set, read backwards
    for u in reversed(units):
        if "out" not in u:
            continue
        tags = frozenset(u["tags"])
        if u.get("inherited") and covered.get(u["b"]) != tags:
            u["out"] = _with_tags(u["out"], u["tags"])    # no covering tag after it: add one
        covered[u["b"]] = tags

    out = []
    for n in range(len(lines)):
        kept = [u["out"] for u in units if u["line"] == n and "out" in u]
        if kept:
            out.append(marker[n] + " ".join(kept))
    return textwrap.dedent("\n".join(out))


# Sentence splitting that survives citations ("[Book.pdf p.12]"), decimals ("1.5") and
# abbreviations ("e.g.") — splitting inside them broke facts into uncited fragments.
_ABBREV = re.compile(
    r"\b(?:e\.g|i\.e|etc|vs|cf|approx|incl|pp?|vol|ch|fig|mrs?|ms|dr|st|jr|sr)\.", re.IGNORECASE)
_DECIMAL = re.compile(r"(?<=\d)\.(?=\d)")
_BOUNDARY = re.compile(r"(?<=[.!?])\s+")


def sentences(text: str) -> list[str]:
    """Split text into sentences; each line (e.g. a bullet) is its own unit and unterminated
    trailing text is kept. A tag written after the period ("… kindness. [Book.pdf p.10]")
    stays with its sentence."""
    stash: list[str] = []

    def _mask(m: re.Match) -> str:
        stash.append(m.group(0))
        return f"\x00{len(stash) - 1}\x00"

    masked = _CITE.sub(_mask, text)
    # "… nature.[A] Next" -> "… nature [A]. Next": the tag joins its sentence, and the period
    # (now last) marks the boundary even when no space followed it
    masked = re.sub(r"([.!?])[ \t]*(\x00\d+\x00(?:[ \t]*\x00\d+\x00)*)(?![ \t]*[a-z:])",
                    lambda m: f" {m.group(2)}{m.group(1)}", masked)  # not '. [A] states …'
    masked = _DECIMAL.sub("\x01", masked)
    masked = _ABBREV.sub(lambda m: m.group(0).replace(".", "\x01"), masked)
    out = []
    for line in masked.splitlines():
        parts: list[str] = []
        for s in _BOUNDARY.split(line):
            if parts and _TAGS_ONLY.match(s):
                parts[-1] += " " + s
            elif s.strip():
                parts.append(s)
        for s in parts:
            s = re.sub(r"\x00(\d+)\x00", lambda mm: stash[int(mm.group(1))], s)
            s = s.replace("\x01", ".").strip()
            if s:
                out.append(s)
    return out


def drop_unverified(text: str, context: str) -> str:
    """Keep only sentences whose proper nouns AND numbers all appear in the context."""
    ctx_nums = extract_numbers(context)
    ctx_norm = re.sub(r"[\s,]", "", context.lower())
    ctx_lower = context.lower()
    kept = []
    for s in sentences(text):
        nums = extract_numbers(s)
        nouns = extract_proper_nouns(s)
        if all(n in ctx_nums or n in ctx_norm for n in nums) and \
           all(nn.lower() in ctx_lower for nn in nouns):
            kept.append(s)
    return " ".join(kept).strip()
