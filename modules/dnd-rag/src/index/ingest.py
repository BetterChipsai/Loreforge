"""Ingest orchestration: PDF -> hybrid parse -> segment -> SQLite (+FTS) ->
bge-m3 name/body vectors -> LanceDB. Incremental, keyed on file sha256.
"""
from __future__ import annotations

import re
import time
import zlib
from datetime import UTC, datetime
from pathlib import Path

import yaml

from src.config import Config
from src.index import db
from src.index.embed import embedder
from src.index.vectors import VectorStore
from src.ingest.chunk import chunk_pages
from src.ingest.entities import Entity
from src.ingest.hashing import sha256_file
from src.ingest.pipeline import assemble_document
from src.ingest.segment import _GENERIC_NAME, segment_document
from src.ingest.textnorm import normalize_name
from src.logging_setup import get_logger

log = get_logger(__name__)


def _now() -> str:
    return datetime.now(UTC).isoformat(timespec="seconds")


def _basic_aliases(ent: Entity, clashing: frozenset[str] = frozenset()) -> list[str]:
    """Minimal generated aliases. Only the name, its comma-inversion and the name without a
    printed CR badge — NOT a bare first/last word (e.g. 'Dragon' from 'Dragon Elixir'), which
    would fuzzy-match every '_ Dragon' query and cause false auto-answers. `clashing` holds
    the badge-free forms that get no alias (see `_clashing_badge_aliases`). Aliases the
    segmenter already set (a table's filename-derived title) are kept."""
    out = {ent.name, *ent.aliases}
    parts = ent.name.split()
    if len(parts) >= 2:
        out.add(f"{parts[-1]}, {' '.join(parts[:-1])}")  # 'Apple Dragon' -> 'Dragon, Apple'
    # 'Kobold CR 1/8 (25xp)' -> 'Kobold': the badge's extra words sink a bare-name query
    # below the fuzzy floor. The name (and id) keep the badge: one book prints several CRs.
    if (bare := _cr_badge_free(ent)) and normalize_name(bare) not in clashing:
        out.add(bare)
    return sorted(out)


# a CR badge printed into a recovered creature name: leading ('CR 3 Boxsnail', 'CR 3 CR 5 X')
# or trailing ('Vulcanoid (CR 10)', 'Kobold CR 1/8 (25xp)', 'Gullinbursti CR 16 Brute')
_CR_BADGE = re.compile(
    r"^\s*(?:CR\s*:?\s*[\d½¼⅛/]+\s+)+"
    r"|\s*\(\s*CR\s*:?\s*[\d½¼⅛/]+[^)]*\)\s*$"
    r"|\s+CR\s*:?\s*[\d½¼⅛/]+(?:\s*\([^)]*\))?(?:\s+[A-Z][a-z]+)?\s*$", re.IGNORECASE)


def _cr_badge_free(ent: Entity) -> str:
    """A creature's name with its CR badge stripped; '' when it has none, or when what is
    left is no usable name (a bare generic word like 'Dragon', or no run of 3 letters)."""
    if ent.kind != "creature" or not _CR_BADGE.search(ent.name):
        return ""
    bare = _CR_BADGE.sub("", ent.name).strip(" ,-")
    if not re.search(r"[^\W\d_]{3}", bare) or bare.lower().strip(" .,:-–") in _GENERIC_NAME:
        return ""
    return bare


def _clashing_badge_aliases(ents: list[Entity]) -> frozenset[str]:
    """Badge-free forms (normalized) that 2+ different names of one file share. 'Brute' from
    'CR 21 Brute' and 'CR 24 Brute' names neither creature, and an NPC printed at CR 7, 10
    and 13 is already found as all three versions by fuzzy matching."""
    names: dict[str, set[str]] = {}
    for e in ents:
        if bare := _cr_badge_free(e):
            names.setdefault(normalize_name(bare), set()).add(normalize_name(e.name))
    return frozenset(k for k, v in names.items() if len(v) > 1)


def _load_alias_yaml(cfg: Config) -> dict[str, str]:
    path = cfg.root / "aliases.yaml"
    if not path.exists():
        return {}
    data = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
    return {str(k): str(v) for k, v in (data.get("aliases") or {}).items()}


# --- duplicate-variant detection ------------------------------------------
# FORMAT tokens that distinguish the same book's layouts. NOT content distinguishers
# (vol/part/book/chapter/numbers) — those keep files apart (Pokedex vol1-10 vs -11).
_VARIANT_TOKENS = re.compile(
    r"\b(spreads?|digital(?:[ -]?[ab])?|printer|print|friendly|compressed|complete|"
    r"high[ -]?res|hi[ -]?res|low(?:er)?[ -]?res(?:olution)?|resolution|with\s+errata|"
    r"\d+\s?ppi|\d+\s?dpi|\d+p|errata|final|horizontal|vertical|single\s?page|"
    r"form[ -]?fillable|fillable|type\s?[ab]|ebook|deluxe|small)\b", re.IGNORECASE)


def variant_key(path: str) -> str:
    """Normalized book stem with format-variant tokens stripped, so 'X.pdf', 'X Spread.pdf'
    and 'X (300ppi).pdf' collapse to the same key while 'X Vol 1' / 'X Vol 2' stay distinct.
    A browser's copy suffix ('X (1).pdf') is dropped and '&' reads 'and' ('Monsters & Myths')."""
    stem = Path(path).stem.lower()
    stem = re.sub(r"\s*\(\d{1,2}\)\s*$", "", stem)
    stem = stem.replace("&", " and ")
    stem = re.sub(r"[_\-]+", " ", stem)
    stem = re.sub(r"[()\[\]]", " ", stem)          # unwrap parens so inner tokens are seen
    stem = _VARIANT_TOKENS.sub(" ", stem)
    stem = re.sub(r"[^a-z0-9 ]+", " ", stem)
    return re.sub(r"\s+", " ", stem).strip()


def _file_named_norms(con, path: str) -> set[str]:
    return {normalize_name(r["name"]) for r in con.execute(
        "SELECT name FROM entities WHERE source_pdf=? AND name NOT LIKE 'Unnamed statblock%'",
        (path,))}


def _dedupe_variants_pass(cfg: Config, con, vs: VectorStore) -> list[tuple[str, str]]:
    """Deterministic post-pass: group every currently-canonical file by variant_key; within a
    group, keep the max-entity file and suppress the rest whose name-set Jaccard with it clears
    the guard — or whose page text is mostly the canonical's (layout editions of a rules/lore
    book or form have too few named entities to compare, and junk names can hide a match).
    Order-independent, so no demotion chains. Returns [(suppressed, canonical)]."""
    if not cfg.ingest.dedupe_variants:
        return []
    suppressed = _dedupe_identical_pass(con, vs)
    groups: dict[str, list[tuple[str, int]]] = {}
    for path, ncount in db.canonical_files(con):
        groups.setdefault(variant_key(path), []).append((path, ncount))
    names: dict[str, set[str]] = {}
    texts: dict[str, set[int]] = {}
    for members in groups.values():
        if len(members) < 2:
            continue
        members.sort(key=lambda x: (-x[1], x[0]))  # canonical = most entities, then name
        canon = members[0][0]
        cnames = names.setdefault(canon, _file_named_norms(con, canon))
        for path, _n in members[1:]:
            pnames = names.setdefault(path, _file_named_norms(con, path))
            jac = (len(pnames & cnames) / len(pnames | cnames)) if pnames and cnames else 0.0
            if jac < cfg.ingest.dedupe_min_overlap:
                ctext = texts.setdefault(canon, _file_shingles(con, canon))
                ptext = texts.setdefault(path, _file_shingles(con, path))
                small = min(len(ctext), len(ptext))
                if not small or len(ctext & ptext) / small < cfg.ingest.dedupe_min_text_overlap:
                    continue
            _suppress_file(con, vs, path, duplicate_of=canon)
            suppressed.append((path, canon))
            log.info("dedupe: %s -> variant of %s", path, canon)
    if suppressed:
        con.commit()
    return suppressed


def _file_shingles(con, path: str, n: int = 5) -> set[int]:
    """Hashes of the n-word shingles of a file's page text, for comparing layout editions
    (spreads, printer-friendly, compressed) whose wording is the same."""
    out: set[int] = set()
    for (text,) in con.execute("SELECT text FROM passages WHERE source_pdf=?", (path,)):
        w = re.findall(r"[^\W_]+", text.lower())
        out.update(zlib.crc32(" ".join(w[i:i + n]).encode()) for i in range(len(w) - n + 1))
    return out


def _dedupe_identical_pass(con, vs: VectorStore) -> list[tuple[str, str]]:
    """Byte-identical files (same sha256) are duplicates whatever they're named — e.g. one
    rumour list saved as both Tavern_Rumours and Tavern_Romours. The name-based pass can't see
    those; keep the first path of each group and suppress the rest."""
    by_sha: dict[str, list[str]] = {}
    for r in con.execute("SELECT path, sha256 FROM files WHERE duplicate_of IS NULL ORDER BY path"):
        if r["sha256"]:
            by_sha.setdefault(r["sha256"], []).append(r["path"])
    suppressed = []
    for paths in by_sha.values():
        for path in paths[1:]:
            _suppress_file(con, vs, path, duplicate_of=paths[0])
            suppressed.append((path, paths[0]))
            log.info("dedupe: %s -> identical copy of %s", path, paths[0])
    return suppressed


def _suppress_file(con, vs: VectorStore, path: str, duplicate_of: str) -> None:
    """Drop a file's entities/vectors and mark it a suppressed variant of `duplicate_of`."""
    ids = [r["id"] for r in con.execute(
        "SELECT id FROM entities WHERE source_pdf=?", (path,))]
    row = con.execute("SELECT sha256, parser FROM files WHERE path=?", (path,)).fetchone()
    db.clear_file(con, path)
    vs.delete_entities(ids)
    vs.delete_passages(db.clear_file_passages(con, path))
    db.record_file(con, path, row["sha256"] if row else "",
                   row["parser"] if row else "pymupdf", 0, _now(), duplicate_of=duplicate_of)


def _abandon_file(con, vs: VectorStore, key: str, ents: list[Entity], passages: list,
                  exc: Exception) -> None:
    """Remove every trace of a file whose ingest failed midway, so a plain `rag ingest` retries
    it cleanly. SQLite rolls back atomically, but vector writes are not transactional — drop
    whatever this file added (ids are deterministic) plus any rows from an earlier ingest."""
    con.rollback()
    old_ids = [r["id"] for r in con.execute(
        "SELECT id FROM entities WHERE source_pdf=?", (key,))]
    db.clear_file(con, key)
    old_pids = db.clear_file_passages(con, key)
    con.execute("DELETE FROM files WHERE path=?", (key,))   # not recorded -> retried next run
    con.commit()
    try:
        vs.delete_entities(list({*old_ids, *(e.id for e in ents)}))
        vs.delete_passages(list({*old_pids, *(p.id for p in passages)}))
    except Exception:  # noqa: BLE001
        log.warning("vector cleanup after the failed ingest of %s also failed", key)
    # str(exc), not exc: a log record kept by a handler must not keep the exception, whose
    # traceback can hold the PDF open (on Windows a held file can't be moved aside)
    log.error("FAILED %s (skipped; re-run `rag ingest` to retry): %s", key, str(exc))


def failure_reason(stage: str, exc: Exception) -> str:
    """Why a file's ingest failed, as a stable word the API maps to a fixed sentence (the
    exception's own text, with paths and library internals, is only logged): `open` (PyMuPDF
    can't open it as a PDF), `read` (it opened, but parsing it failed), `index` (storing,
    embedding or indexing it failed)."""
    if stage != "parse":
        return "index"
    import pymupdf

    return "open" if isinstance(exc, pymupdf.FileDataError) else "read"


def ingest_paths(cfg: Config, paths: list[Path], force: bool = False,
                 image_parser: str | None = None) -> dict:
    con = db.connect(cfg.index_dir)
    emb = embedder(cfg)
    vs = VectorStore(cfg)
    alias_map = _load_alias_yaml(cfg)

    summary = {"ingested": [], "skipped": [], "suppressed": [], "failed": [],
               "entities": 0, "passages": 0}
    for pdf in paths:
        pdf = Path(pdf)
        key = _rel_key(cfg, pdf)  # relative-path key + source_pdf (subfolder-safe)
        sha = sha256_file(pdf)
        if not force and db.file_sha(con, key) == sha:
            log.info("unchanged, skipping: %s", key)
            summary["skipped"].append(key)
            continue

        log.info("ingesting %s", key)
        t0 = time.monotonic()
        ents, passages = [], []
        stage = "parse"
        try:
            parsed, ents = _segment(cfg, pdf, key, image_parser)
            stage = "index"

            # replace previous rows + vectors for this file (entities AND passages)
            old_ids = [r["id"] for r in con.execute(
                "SELECT id FROM entities WHERE source_pdf=?", (key,))]
            db.clear_file(con, key)
            vs.delete_entities(old_ids)
            vs.delete_passages(db.clear_file_passages(con, key))

            _store_entities(con, emb, vs, ents, alias_map)

            # passage corpus: chunk every page's prose -> embed -> store (for grounded Q&A)
            passages = chunk_pages(parsed, key, cfg.index.body_chunk_chars,
                                   cfg.index.body_chunk_overlap)
            if passages:
                pvecs = emb.encode([p.text for p in passages])
                db.insert_passages(con, passages)   # the file's old passages were cleared above
                vs.add("passage", [(passages[i].id, passages[i].text, pvecs[i])
                                   for i in range(len(passages))])

            tier = "official" if key.startswith("_official/") else "homebrew"
            db.record_file(con, key, sha, cfg.ingest.default_parser, len(ents), _now(),
                           source_tier=tier)
            con.commit()
        except Exception as exc:  # noqa: BLE001 — one bad file must not abort a whole run
            _abandon_file(con, vs, key, ents, passages, exc)
            summary["failed"].append({"file": key, "error": str(exc)[:300],
                                      "reason": failure_reason(stage, exc)})
            continue

        summary["passages"] += len(passages)
        summary["ingested"].append({"file": key, "entities": len(ents)})
        summary["entities"] += len(ents)
        log.info("done %s: %d entities, %d passages (%.1fs)", key, len(ents), len(passages),
                 time.monotonic() - t0)

    _finish(cfg, con, vs, summary)
    return summary


def resegment_entities(cfg: Config) -> dict:
    """Rebuild ONLY the entity layer: re-segment every canonical file from the parse cache and
    replace its entities, aliases, FTS rows and name/body vectors. Page passages don't depend
    on segmentation, so their embeddings are kept — minutes instead of hours after a
    segmentation fix. Duplicate detection re-runs afterwards (it compares entity names)."""
    con = db.connect(cfg.index_dir)
    emb = embedder(cfg)
    vs = VectorStore(cfg)
    alias_map = _load_alias_yaml(cfg)
    db.reset_entities(con)
    con.commit()
    vs.reset(("name", "body"))

    summary = {"ingested": [], "skipped": [], "suppressed": [], "failed": [],
               "entities": 0, "passages": 0}
    keys = [r["path"] for r in con.execute(
        "SELECT path FROM files WHERE duplicate_of IS NULL ORDER BY path")]
    for key in keys:
        pdf = cfg.pdf_dir / key
        if not pdf.exists():                  # gone from disk: `rag ingest --prune` drops it
            summary["skipped"].append(key)
            continue
        t0 = time.monotonic()
        ents = []
        try:
            _, ents = _segment(cfg, pdf, key)
            _store_entities(con, emb, vs, ents, alias_map)
            con.execute("UPDATE files SET n_entities=? WHERE path=?", (len(ents), key))
            con.commit()
        except Exception as exc:  # noqa: BLE001 — one bad file must not abort a whole run
            _abandon_file(con, vs, key, ents, [], exc)   # unrecorded -> `rag ingest` retries it
            summary["failed"].append({"file": key, "error": str(exc)[:300]})
            continue
        summary["ingested"].append({"file": key, "entities": len(ents)})
        summary["entities"] += len(ents)
        log.info("done %s: %d entities, passages kept (%.1fs)", key, len(ents),
                 time.monotonic() - t0)

    _finish(cfg, con, vs, summary)
    return summary


def _segment(cfg: Config, pdf: Path, key: str, image_parser: str | None = None):
    parsed = assemble_document(cfg, pdf, image_parser=image_parser)
    ents = segment_document(parsed, key, cfg)
    clashing = _clashing_badge_aliases(ents)
    for e in ents:
        e.aliases = _basic_aliases(e, clashing)
    return parsed, ents


def _store_entities(con, emb, vs: VectorStore, ents: list[Entity], alias_map: dict) -> None:
    """One file's entities: rows + aliases + FTS, then the name and body vectors."""
    for e in ents:
        db.upsert_entity(con, e)
        for al in e.aliases:
            db.upsert_alias(con, al, e.id, "generated")
    _apply_alias_yaml(con, alias_map)   # editable aliases.yaml (e.g. Apfeldrache -> Apple Dragon)
    if ents:
        name_texts = [f"{e.name}. {' '.join(e.aliases)}" for e in ents]
        body_texts = [e.body_text or e.raw_span[:2000] for e in ents]
        nvecs = emb.encode(name_texts)
        bvecs = emb.encode(body_texts)
        vs.add("name", [(e.id, name_texts[i], nvecs[i]) for i, e in enumerate(ents)])
        vs.add("body", [(e.id, body_texts[i], bvecs[i]) for i, e in enumerate(ents)])


def _finish(cfg: Config, con, vs: VectorStore, summary: dict) -> None:
    """After a run: compact, re-detect duplicate variants, compact again, write reports."""
    # compact before the dedupe pass, so its deletes scan a few fragments instead of one per
    # file just appended; compact again afterwards if it suppressed anything.
    if summary["ingested"]:
        vs.optimize()
    sup = _dedupe_variants_pass(cfg, con, vs)
    if sup:
        vs.optimize()
    summary["suppressed"] = [{"file": p, "duplicate_of": c} for p, c in sup]
    con.close()
    write_needs_review_report(cfg)
    write_duplicates_report(cfg)
    write_tables_report(cfg)


def _apply_alias_yaml(con, alias_map: dict[str, str]) -> None:
    from src.ingest.textnorm import normalize_name

    for alias, canonical in alias_map.items():
        rows = con.execute("SELECT id FROM entities WHERE norm_name=?",
                           (normalize_name(canonical),)).fetchall()
        for r in rows:
            db.upsert_alias(con, alias, r["id"], "aliases.yaml")


def discover_pdfs(cfg: Config) -> list[Path]:
    """Every PDF under pdf_dir, recursively (subfolders included). Skips macOS resource-fork
    junk ('._name.pdf') and anything inside a dot-folder — e.g. `.incoming/`, where the API
    streams uploads before publishing them."""
    root = cfg.pdf_dir
    return sorted(p for p in root.rglob("*.pdf") if not p.name.startswith("._")
                  and not any(part.startswith(".") for part in p.relative_to(root).parts[:-1]))


def _rel_key(cfg: Config, pdf: Path) -> str:
    """Stable per-file key = path relative to pdf_dir (posix), so PDFs with the same
    basename in different subfolders don't collide. Top-level files keep their basename
    (relative path == basename), so existing index rows are unaffected. Also becomes the
    entity's source_pdf / citation, which then shows the subfolder."""
    pdf = Path(pdf)
    try:
        return pdf.resolve().relative_to(cfg.pdf_dir.resolve()).as_posix()
    except ValueError:
        return pdf.name


def reset_index(cfg: Config) -> None:
    """Clean slate for a full rebuild: drop every derived index row and vector. Keeps the
    parse cache (on disk), so the rebuild only re-segments and re-embeds — no re-parse/OCR —
    and appends into empty tables instead of deleting from fragmented ones."""
    con = db.connect(cfg.index_dir)
    db.reset_index(con)
    con.commit()
    con.close()
    VectorStore(cfg).reset()
    log.info("index reset (parse cache kept)")


def purge_missing(cfg: Config) -> list[str]:
    """Remove index rows + vectors for files no longer present in pdf_dir. Keeps the
    index in sync as the collection shrinks — the remove/replace half of expandability."""
    con = db.connect(cfg.index_dir)
    vs = VectorStore(cfg)
    present = {_rel_key(cfg, p) for p in discover_pdfs(cfg)}
    recorded = [r["path"] for r in con.execute("SELECT path FROM files")]
    removed = []
    for name in recorded:
        if name in present:
            continue
        old_ids = [r["id"] for r in con.execute(
            "SELECT id FROM entities WHERE source_pdf=?", (name,))]
        db.clear_file(con, name)
        vs.delete_entities(old_ids)
        vs.delete_passages(db.clear_file_passages(con, name))
        con.execute("DELETE FROM files WHERE path=?", (name,))
        removed.append(name)
    con.commit()
    con.close()
    if removed:
        vs.optimize()
    if removed:
        log.info("purged %d removed file(s): %s", len(removed), ", ".join(removed))
    return removed


def ingest_watch(cfg: Config, interval: float = 3.0) -> None:
    """Poll pdf_dir and incrementally ingest new/changed files and purge removed ones.
    Dependency-free (mtime/size poll); logs to stdout (systemd-friendly). Runs forever."""
    import time

    # initial reconcile: incremental ingest (sha-skips unchanged) + purge
    ingest_paths(cfg, discover_pdfs(cfg))
    purge_missing(cfg)
    seen = {_rel_key(cfg, p): (p.stat().st_mtime, p.stat().st_size) for p in discover_pdfs(cfg)}
    log.info("watching %s (every %.0fs) — drop PDFs in to index them", cfg.pdf_dir, interval)
    while True:
        time.sleep(interval)
        pdfs = discover_pdfs(cfg)
        current = {_rel_key(cfg, p) for p in pdfs}
        changed = [p for p in pdfs
                   if seen.get(_rel_key(cfg, p)) != (p.stat().st_mtime, p.stat().st_size)]
        if changed:
            ingest_paths(cfg, changed)
        if set(seen) - current:
            purge_missing(cfg)
        seen = {_rel_key(cfg, p): (p.stat().st_mtime, p.stat().st_size) for p in pdfs}


def _missing_fields(ent: Entity) -> str:
    miss = []
    if ent.kind == "creature":
        for f in ("ac", "hp", "abilities", "cr"):
            if getattr(ent, f) is None:
                miss.append(f)
    elif ent.kind == "spell":
        for f in ("spell_level", "casting_time"):
            if getattr(ent, f) is None:
                miss.append(f)
    elif ent.kind == "item":
        if ent.item_type is None:
            miss.append("item_type")
    elif ent.kind == "feat" and ent.prerequisite is None:
        miss.append("prerequisite")
    elif ent.kind == "subclass":
        miss.append("approximate grouping")
    elif ent.kind == "table" and not ent.rows:
        miss.append("rows")
    return ", ".join(miss) or "—"


def write_duplicates_report(cfg: Config) -> Path:
    """List suppressed duplicate variants grouped by the canonical they defer to."""
    con = db.connect(cfg.index_dir)
    rows = con.execute(
        "SELECT path, duplicate_of FROM files WHERE duplicate_of IS NOT NULL "
        "ORDER BY duplicate_of, path").fetchall()
    counts = {r["path"]: r["n_entities"] for r in con.execute("SELECT path, n_entities FROM files")}
    con.close()
    groups: dict[str, list[str]] = {}
    for r in rows:
        groups.setdefault(r["duplicate_of"], []).append(r["path"])
    cfg.reports_dir.mkdir(parents=True, exist_ok=True)
    path = cfg.reports_dir / "duplicates.md"
    lines = [f"# Duplicate variants ({len(rows)} suppressed, {len(groups)} groups)\n",
             "Same book in multiple layouts. One canonical (most entities) is indexed; the",
             "variants below are skipped. Set `ingest.dedupe_variants: false` + re-ingest to keep all.\n",
             "| Canonical (kept) | Entities | Suppressed variant |", "|---|--:|---|"]
    for canon, variants in groups.items():
        for i, v in enumerate(variants):
            lines.append(f"| {canon if i == 0 else ''} | {counts.get(canon, '') if i == 0 else ''} | {v} |")
    path.write_text("\n".join(lines), encoding="utf-8")
    log.info("wrote %s (%d suppressed, %d groups)", path, len(rows), len(groups))
    return path


def write_tables_report(cfg: Config) -> Path:
    """List every extracted roll table — die, row count, whether it links entities, source."""
    con = db.connect(cfg.index_dir)
    rows = con.execute(
        "SELECT json FROM entities WHERE kind='table' ORDER BY source_pdf, first_page"
    ).fetchall()
    tables = [Entity.model_validate_json(r["json"]) for r in rows]
    con.close()
    cfg.reports_dir.mkdir(parents=True, exist_ok=True)
    path = cfg.reports_dir / "tables.md"
    lines = [f"# Roll tables ({len(tables)} extracted)\n",
             "Verbatim (roll → result) rows recovered from your books; the die/ranges are inferred.",
             "`linked` tables roll among already-ingested item/spell entities.\n",
             "| Table | Die | Rows | Linked | Review | Source | Page |",
             "|---|---|--:|:--:|:--:|---|--:|"]
    for e in tables:
        pg = e.pages[0] if e.pages else "?"
        linked = "✓" if any(r.link for r in e.rows) else ""
        review = "⚠" if e.needs_review else ""
        lines.append(f"| {e.name} | {e.die or '—'} | {len(e.rows)} | {linked} | {review} | "
                     f"{e.source_pdf} | {pg} |")
    path.write_text("\n".join(lines), encoding="utf-8")
    log.info("wrote %s (%d tables)", path, len(tables))
    return path


def write_needs_review_report(cfg: Config) -> Path:
    """Triage report: every entity flagged needs_review, with what is missing and where.
    Makes 'if a PDF defeats the parser, say so' actionable."""
    con = db.connect(cfg.index_dir)
    rows = con.execute(
        "SELECT json FROM entities WHERE needs_review=1 ORDER BY source_pdf, first_page"
    ).fetchall()
    ents = [Entity.model_validate_json(r["json"]) for r in rows]
    con.close()
    cfg.reports_dir.mkdir(parents=True, exist_ok=True)
    path = cfg.reports_dir / "needs_review.md"
    lines = [f"# Needs review ({len(ents)} entities)\n",
             "Entities where the parser could not fill a core field. Verify against the source.\n",
             "| Entity | Kind | Source | Page | Missing |", "|---|---|---|--:|---|"]
    for e in ents:
        pg = e.pages[0] if e.pages else "?"
        lines.append(f"| {e.name} | {e.kind} | {e.source_pdf} | {pg} | {_missing_fields(e)} |")
    path.write_text("\n".join(lines), encoding="utf-8")
    log.info("wrote %s (%d entities)", path, len(ents))
    return path
