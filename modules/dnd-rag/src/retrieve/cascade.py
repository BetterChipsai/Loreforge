"""The five-stage matching cascade + confidence policy.

  1. exact   — normalized name match
  2. alias   — generated + aliases.yaml
  3. fuzzy   — RapidFuzz (token_set + partial) and a phonetic key (Double Metaphone /
               Kölner Phonetik)
  4. semantic— dense name-vector search (catches 'wood dragon' -> plant dragons)
  5. disambiguation — never guess silently

Confidence (config, 0-1): auto-answer if top>=auto_min AND top-second>=margin; else
show a numbered 'did you mean' list; below not_found_max say it isn't in the library
and label the nearest neighbours explicitly as NOT a match.
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field

import numpy as np
from rapidfuzz import fuzz, process

from src.config import Config
from src.index import db
from src.ingest.entities import Entity
from src.ingest.textnorm import normalize_name
from src.retrieve.phonetic import phonetic_keys
from src.retrieve.search import Index

# Stages backed by a name/alias string match. A dense-semantic hit alone is not evidence
# the entity is in the library (see Confidence.disambig_requires_lexical).
_LEXICAL_STAGES = {"exact", "alias", "fuzzy", "phonetic"}

# strip natural-language request filler to isolate the entity name
_FILLER = re.compile(
    r"^\s*(i\s+want|i'?d\s+like|give\s+me|show\s+me|find|get|look\s+up|search\s+for|"
    r"tell\s+me\s+about|the\s+statblock\s+(?:for|of)|stats?\s+(?:for|of)|a|an|the)\b",
    re.IGNORECASE,
)


def core_query(query: str) -> str:
    q = query.strip()
    prev = None
    while prev != q:
        prev = q
        q = _FILLER.sub("", q).strip()
    return q or query.strip()


@dataclass
class Candidate:
    entity: Entity
    score: float
    stage: str


@dataclass
class Resolution:
    decision: str                 # answer | disambiguate | not_found
    stage: str                    # firing stage
    query: str
    core: str
    top: Candidate | None
    candidates: list[Candidate] = field(default_factory=list)
    resolved_from: str | None = None   # set when a typo/variant was auto-resolved
    message: str = ""


class Resolver:
    def __init__(self, cfg: Config, index: Index):
        self.cfg = cfg
        self.index = index
        self.con = index.con
        self._names: list[tuple[str, str, str]] | None = None
        self._phon_index: dict[str, list[int]] | None = None

    def _load_names(self):
        if self._names is None:
            self._names = db.name_rows(self.con)
            # phonetic key -> positions in _names of the entities whose name has that key
            self._phon_index = {}
            for pos, (_eid, name, _norm) in enumerate(self._names):
                for key in phonetic_keys(name):
                    self._phon_index.setdefault(key, []).append(pos)
            # fuzzy match pool: every entity name AND every alias -> entity_id
            self._match_items = [(eid, norm) for eid, _n, norm in self._names]
            self._match_items += [(eid, norm) for eid, _al, norm in db.alias_rows(self.con)]
            self._match_norms = [norm for _eid, norm in self._match_items]
            self._match_words = np.array([len(norm.split()) for norm in self._match_norms],
                                         dtype=np.int64)
        return self._names

    # --- stages ----------------------------------------------------------
    def _exact(self, norm_q: str) -> list[Candidate]:
        ents = db.entities_by_norm(self.con, norm_q)
        return [Candidate(e, 1.0, "exact") for e in ents]

    def _alias(self, norm_q: str) -> list[Candidate]:
        ids = db.aliases_for(self.con, norm_q)
        out = []
        for i in ids:
            e = db.get_entity(self.con, i)
            if e:
                out.append(Candidate(e, 0.97, "alias"))
        return out

    def _fuzzy(self, norm_q: str, limit: int = 8) -> list[Candidate]:
        self._load_names()
        w1 = self.cfg.matching.fuzzy.token_set_weight
        w2 = self.cfg.matching.fuzzy.partial_weight
        floor = self.cfg.matching.fuzzy.min_score

        # match over names AND aliases: one pass per ratio over the whole pool, scores as
        # float64 in the order of _match_items
        norms = self._match_norms
        ts = process.cdist([norm_q], norms, scorer=fuzz.token_set_ratio, dtype=np.float64)[0]
        pr = process.cdist([norm_q], norms, scorer=fuzz.partial_ratio, dtype=np.float64)[0]
        nq, nc = len(norm_q.split()), self._match_words
        with np.errstate(over="ignore", invalid="ignore"):     # quiet, like float arithmetic
            base = w1 * ts + w2 * pr
            # Penalize a short query that is merely a fragment of a much longer name
            # ("owlbear" vs "mask of the owlbear") while leaving comparable-length
            # matches ("apple dragon" vs "apple tree dragon") untouched.
            if nq:
                penalty = np.minimum(1.0, (np.minimum(nq, nc) / np.maximum(nq, nc)) / 0.6)
                base = np.where(nc > 0, base * penalty, base)

        # the best limit * 2 of the pool, highest first; equal scores keep the pool's order
        top = np.argsort(-base, kind="stable")[: max(limit * 2, 0)]
        best: dict[str, float] = {}
        for idx, score in zip(top.tolist(), base[top].tolist(), strict=True):
            if score < floor or not score >= 0.0:      # below 0 (or NaN) was never a match
                continue
            eid = self._match_items[idx][0]
            best[eid] = max(best.get(eid, 0.0), score / 100.0)
        out = []
        for eid, score in sorted(best.items(), key=lambda kv: -kv[1])[:limit]:
            e = db.get_entity(self.con, eid)
            if e:
                out.append(Candidate(e, score, "fuzzy"))
        return out

    def _phonetic(self, query_core: str) -> list[Candidate]:
        self._load_names()
        qkeys = phonetic_keys(query_core)
        if not qkeys:
            return []
        # every entity whose name shares a key with the query, in the order of _names
        rows = sorted({pos for key in qkeys for pos in self._phon_index.get(key, ())})
        out = []
        for pos in rows:
            e = db.get_entity(self.con, self._names[pos][0])
            if e:
                out.append(Candidate(e, 0.82, "phonetic"))
        return out

    def _semantic(self, query: str) -> list[Candidate]:
        hits = self.index.dense("name", query, self.cfg.retrieve.top_k)
        out = []
        for eid, sim in hits:
            e = db.get_entity(self.con, eid)
            if e:
                out.append(Candidate(e, float(sim), "semantic"))
        return out

    # --- orchestration ---------------------------------------------------
    def resolve(self, query: str) -> Resolution:
        core = core_query(query)
        norm_q = normalize_name(core)

        exact = self._exact(norm_q)
        if len(exact) == 1:
            return self._answer(query, core, exact[0], exact, resolved=None)
        if len(exact) > 1:
            return self._disambiguate(query, core, exact, stage="exact")

        alias = self._alias(norm_q)
        if len(alias) == 1:
            return self._answer(query, core, alias[0], alias,
                                resolved=alias[0].entity.name)
        if len(alias) > 1:
            return self._disambiguate(query, core, alias, stage="alias")

        # gather fuzzy + phonetic + semantic, keep best score per entity
        pool: dict[str, Candidate] = {}
        for cand in self._fuzzy(norm_q) + self._phonetic(core) + self._semantic(core):
            cur = pool.get(cand.entity.id)
            if cur is None or cand.score > cur.score:
                pool[cand.entity.id] = cand
        candidates = sorted(pool.values(), key=lambda c: -c.score)
        return self._apply_policy(query, core, candidates)

    def _apply_policy(self, query, core, candidates: list[Candidate]) -> Resolution:
        conf = self.cfg.matching.confidence
        if not candidates:
            return Resolution("not_found", "not_found", query, core, None, [],
                              message=f"'{core}' is not in your library.")
        # Semantic-only pool (no exact/alias/fuzzy/phonetic above the floor) is not evidence
        # the entity is present — at corpus scale dense cosine sits ~0.5 for anything
        # thematically close. Refuse rather than dress it up as "did you mean".
        lexical = any(c.stage in _LEXICAL_STAGES and c.score >= conf.not_found_max
                      for c in candidates)
        if conf.disambig_requires_lexical and not lexical:
            return self._not_found(query, core, candidates)
        top = candidates[0]
        second = candidates[1].score if len(candidates) > 1 else 0.0
        if top.score >= conf.auto_answer_min and (top.score - second) >= conf.auto_answer_margin:
            resolved = top.entity.name if normalize_name(top.entity.name) != normalize_name(core) else None
            return self._answer(query, core, top, candidates, resolved=resolved)
        if top.score >= conf.not_found_max:
            return self._disambiguate(query, core, candidates, stage=top.stage)
        return self._not_found(query, core, candidates)

    def _not_found(self, query, core, candidates: list[Candidate]) -> Resolution:
        """Not in the library — offer the nearest entries, explicitly labelled NOT a match."""
        near = candidates[: self.cfg.matching.confidence.candidates_max]
        msg = f"No '{core}' in your library."
        if near:
            listing = " · ".join(f"{c.entity.name} ({c.entity.citation()})" for c in near)
            msg += f" Nearest (NOT a match): {listing}"
        return Resolution("not_found", "not_found", query, core, None, near, message=msg)

    def _answer(self, query, core, top, candidates, resolved) -> Resolution:
        msg = f"Resolved to {top.entity.name} via {top.stage}."
        if resolved:
            msg = f"Resolved '{core}' → {top.entity.name} (via {top.stage})."
        return Resolution("answer", top.stage, query, core, top,
                          candidates[: self.cfg.matching.confidence.candidates_max],
                          resolved_from=resolved, message=msg)

    def _disambiguate(self, query, core, candidates, stage) -> Resolution:
        conf = self.cfg.matching.confidence
        near = candidates[: conf.candidates_max]
        listing = " · ".join(
            f"{i+1}. {c.entity.name} ({c.entity.citation()})" for i, c in enumerate(near))
        return Resolution("disambiguate", stage, query, core, None, near,
                          message=f"No exact '{core}'. Did you mean: {listing}?")
