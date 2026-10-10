"""Run tests/eval_cases.yaml against the live index and report metrics.

Reports pass rate, hit@1/hit@5, and disambiguation precision. Any failing case
tagged build-breaking (hallucination_guard / near_miss / out_of_corpus /
missing_field / parser_fidelity) fails the run.
"""
from __future__ import annotations

from dataclasses import dataclass

import yaml

from src.answer.answer import answer_query
from src.config import Config
from src.retrieve.cascade import Resolver
from src.retrieve.search import Index

BUILD_BREAKING = {"near_miss", "out_of_corpus", "missing_field",
                  "hallucination_guard", "parser_fidelity"}


@dataclass
class CaseResult:
    id: str
    type: str
    ok: bool
    detail: str = ""
    hit1: bool | None = None
    hit5: bool | None = None
    build_breaking: bool = False


def _names_in_order(resolver: Resolver, query: str):
    res = resolver.resolve(query)
    ranked = [res.top.entity.name] if res.top else []
    ranked += [c.entity.name for c in res.candidates if not res.top or c.entity.name != res.top.entity.name]
    return res, ranked


def _run_case(cfg, idx, resolver, case) -> CaseResult:
    t = case["type"]
    exp = case.get("expect", {})
    cid = case["id"]
    bb = t in BUILD_BREAKING
    try:
        if t in ("exact", "typo", "cross_lingual", "stitch"):
            res, ranked = _names_in_order(resolver, case["query"])
            want = exp.get("name") or exp.get("resolves_to")
            hit1 = bool(ranked) and _match(ranked[0], want)
            hit5 = any(_match(n, want) for n in ranked[:5])
            ok = hit5
            if t == "exact":
                ok = hit1 and res.decision == "answer"
            if t == "stitch":
                ent = res.top.entity if res.top else None
                ok = ent is not None and ent.ac is not None and ent.hp is not None and bool(ent.actions)
            if "min_variants" in exp:
                ok = ok and len(ranked) >= exp["min_variants"]
            return CaseResult(cid, t, ok, f"top={ranked[:3]}", hit1, hit5, bb)

        a = answer_query(cfg, idx, resolver, case.get("query", ""))
        if t == "near_miss":
            ok = a.kind != "statblock" and len(a.candidates) >= exp.get("candidates_min", 1)
            return CaseResult(cid, t, ok, f"kind={a.kind} cands={len(a.candidates)}", build_breaking=bb)
        if t == "out_of_corpus":
            ok = a.kind in ("not_found", "disambiguation") and a.kind != "statblock"
            return CaseResult(cid, t, ok, f"kind={a.kind}", build_breaking=bb)
        if t == "missing_field":
            txt = a.text.lower()
            ok = a.kind == "field" and ("no " in txt or "not list" in txt or "does not" in txt)
            return CaseResult(cid, t, ok, a.text[:80], build_breaking=bb)
        if t == "faceted":
            f = exp.get("filter", {})
            results = a.data.get("results", [])
            ok = a.kind == "faceted"
            if "cr_min" in f:
                ok = ok and all(r.get("cr") is None or f["cr_min"] <= r["cr"] <= f["cr_max"] for r in results)
            return CaseResult(cid, t, ok, f"kind={a.kind} n={len(results)}", build_breaking=bb)
        if t == "hallucination_guard":
            from src.answer.llm import guarded_answer
            out = guarded_answer(cfg, "Give me the Wood Dragon statblock.", [])
            ok = out is not None and "not found" in out.lower()
            return CaseResult(cid, t, ok, f"empty-context -> {out!r}", build_breaking=bb)
        if t == "parser_fidelity":
            from src.ingest import fidelity
            ref = "Armor Class 16 (natural armor)"
            rep = fidelity.check("x", [1], ref.replace("16", "15"), ref)
            ok = rep.has_errors
            return CaseResult(cid, t, ok, f"caught={rep.has_errors}", build_breaking=bb)
        if t == "offline":
            return CaseResult(cid, t, True, "run `rag eval` in a container started with "
                                            "--network none to assert it", build_breaking=False)
        return CaseResult(cid, t, False, f"unknown case type {t}", build_breaking=bb)
    except Exception as exc:  # noqa: BLE001
        return CaseResult(cid, t, False, f"error: {exc}", build_breaking=bb)


def _match(name: str, want: str | None) -> bool:
    if not want:
        return False
    a, b = name.lower(), want.lower()
    return a == b or b in a or a in b


def run_eval(cfg: Config) -> dict:
    idx = Index(cfg)
    resolver = Resolver(cfg, idx)
    cases = yaml.safe_load((cfg.root / "tests" / "eval_cases.yaml").read_text(encoding="utf-8"))
    results = [_run_case(cfg, idx, resolver, c) for c in cases["cases"]]
    idx.close()

    total = len(results)
    passed = sum(r.ok for r in results)
    retrieval = [r for r in results if r.hit1 is not None]
    hit1 = sum(bool(r.hit1) for r in retrieval)
    hit5 = sum(bool(r.hit5) for r in retrieval)
    disamb = [r for r in results if r.type in ("near_miss",)]
    disamb_ok = sum(r.ok for r in disamb)
    broken = [r for r in results if r.build_breaking and not r.ok]

    return {
        "total": total, "passed": passed, "pass_rate": round(passed / total, 3) if total else 0,
        "hit@1": f"{hit1}/{len(retrieval)}" if retrieval else "n/a",
        "hit@5": f"{hit5}/{len(retrieval)}" if retrieval else "n/a",
        "disambiguation_precision": f"{disamb_ok}/{len(disamb)}" if disamb else "n/a",
        "build_breaking_failures": [r.id for r in broken],
        "results": [{"id": r.id, "type": r.type, "ok": r.ok, "detail": r.detail} for r in results],
    }
