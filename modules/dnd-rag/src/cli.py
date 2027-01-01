"""`rag` command-line interface (Typer + Rich).

Every command supports --json for scripting. The default answer path performs
NO generation (verbatim spans).
"""
from __future__ import annotations

import json as _json

import typer
from rich.console import Console
from rich.markup import escape

from src import gpu_packages
from src.config import load_config
from src.logging_setup import setup_logging

app = typer.Typer(
    add_completion=False,
    no_args_is_help=True,
    help="Offline D&D 5e homebrew retrieval — answers only from your PDFs, with citations.",
)
console = Console()
err_console = Console(stderr=True)

__version__ = "0.1.0"


def _emit(obj: dict, as_json: bool) -> None:
    if as_json:
        console.print_json(_json.dumps(obj, ensure_ascii=False))
    else:
        console.print(obj)


@app.command()
def version(json: bool = typer.Option(False, "--json")) -> None:
    """Print version + resolved config paths."""
    cfg = load_config()
    info = {
        "name": "dnd-rag",
        "version": __version__,
        "root": str(cfg.root),
        "pdf_dir": str(cfg.pdf_dir),
        "index_dir": str(cfg.index_dir),
        "models_dir": str(cfg.models_dir),
        "default_parser": cfg.ingest.default_parser,
        "embedding": cfg.models.embedding.repo,
    }
    _emit(info, json)


@app.command()
def ingest(
    subset: bool = typer.Option(False, "--subset", help="Only the bake-off representative subset"),
    watch: bool = typer.Option(False, "--watch", help="Poll pdf_dir and index new/changed/removed files"),
    reingest: bool = typer.Option(False, "--reingest", help="Re-ingest even if unchanged"),
    rebuild: bool = typer.Option(
        False, "--rebuild",
        help="Clean slate: wipe the index (keeps the parse cache) and re-ingest every PDF"),
    resegment: bool = typer.Option(
        False, "--resegment",
        help="Re-segment every book and rebuild entities only; keeps page passages (fast)"),
    prune: bool = typer.Option(False, "--prune", help="Remove index entries for deleted PDFs"),
    file: str | None = typer.Option(None, "--file", help="Ingest only this PDF (filename in pdf_dir)"),
    parser: str | None = typer.Option(None, "--parser", help="Override image-page parser for this run (docling_vlm|ocr)"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Parse + index PDFs (incremental, keyed on sha256). Adding PDFs is incremental —
    only new/changed files are processed; --rebuild is the explicit full clean-slate rebuild."""
    from src.index.ingest import (
        discover_pdfs,
        ingest_paths,
        ingest_watch,
        purge_missing,
        resegment_entities,
        reset_index,
    )

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    if resegment:
        summary = resegment_entities(cfg)
        if json:
            _emit(summary, True)
        else:
            console.print(f"[green]Re-segmented[/] {len(summary['ingested'])} file(s): "
                          f"{summary['entities']} entities (page passages kept), "
                          f"{len(summary['suppressed'])} duplicate variant(s) suppressed.")
            _print_failed(summary)
        return
    if rebuild:
        reset_index(cfg)
        summary = ingest_paths(cfg, discover_pdfs(cfg), force=True, image_parser=parser)
        if json:
            _emit(summary, True)
        else:
            console.print(f"[green]Rebuilt[/] {len(summary['ingested'])} file(s): "
                          f"{summary['entities']} entities, {summary['passages']} passages, "
                          f"{len(summary['suppressed'])} duplicate variant(s) suppressed.")
            _print_failed(summary)
        return
    if watch:
        ingest_watch(cfg)
        return
    if prune:
        removed = purge_missing(cfg)
        if not file:  # prune-only run
            _emit({"purged": removed} if json else {"status": "ok", "purged": removed}, json)
            return
    if file:
        paths = [cfg.pdf_dir / file]
    elif subset:
        from src.ingest.bakeoff import DEFAULT_SUBSET
        paths = [cfg.pdf_dir / f for f in DEFAULT_SUBSET if (cfg.pdf_dir / f).exists()]
    else:
        paths = discover_pdfs(cfg)
    summary = ingest_paths(cfg, paths, force=reingest or bool(file), image_parser=parser)
    if json:
        _emit(summary, True)
    else:
        console.print(f"[green]Ingested[/] {len(summary['ingested'])} file(s), "
                      f"{summary['entities']} entities · skipped {len(summary['skipped'])} unchanged.")
        _print_failed(summary)


def _print_failed(summary: dict) -> None:
    if summary.get("failed"):
        err_console.print(f"[red]{len(summary['failed'])} file(s) failed[/] and were left out — "
                          "re-run `rag ingest` to retry them:")
        for f in summary["failed"]:
            err_console.print(f"  {f['file']}: {f['error'][:160]}")


@app.command()
def bakeoff(
    subset: str | None = typer.Option(None, "--subset", help="Comma-separated PDF filenames (default: built-in representative set)"),
    with_marker: bool = typer.Option(False, "--with-marker", help="Include the Marker backend"),
    no_vlm: bool = typer.Option(False, "--no-vlm", help="Skip the docling VLM pass on image-only files"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Run the parser bake-off (PyMuPDF vs Docling vs Marker) and write reports/."""
    from src.ingest.bakeoff import run_bakeoff

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    files = [s.strip() for s in subset.split(",")] if subset else None
    report = run_bakeoff(cfg, subset=files, with_marker=with_marker, with_vlm=not no_vlm)
    if json:
        _emit(report, True)
    else:
        console.print(f"[green]Bake-off complete.[/] Wrote {report['bakeoff']} and {report['ingest_report']}.")
        if report["missing"]:
            err_console.print(f"[yellow]Missing files:[/] {', '.join(report['missing'])}")


def _named_model(model: str | None, think: str):
    """`llm.use_model` for a model given on the command line (or nothing without one)."""
    from contextlib import nullcontext

    from src.answer import llm

    if not model:
        return nullcontext()
    value: bool | str | None = {"true": True, "false": False, "none": None}.get(think, think)
    return llm.use_model(model, value)


@app.command()
def ask(
    query: str = typer.Argument(..., help='e.g. "I want an Apple Dragon"'),
    llm: bool = typer.Option(False, "--llm", help="Enable the guarded LLM layer (off by default)"),
    model: str | None = typer.Option(None, "--model",
                                     help="The Ollama model for --llm, e.g. inkling-2-mini:26b-a5b"),
    think: str = typer.Option("true", "--think",
                              help="Ollama's think for --llm: true, false, none or a level"),
    show_source: bool = typer.Option(False, "--show-source", help="Render a PNG crop of the source"),
    pick: int | None = typer.Option(None, "--pick", help="Select a candidate by number"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Resolve an entity request and return a verbatim, cited answer."""
    from src.answer.answer import answer_query
    from src.retrieve.cascade import Resolver
    from src.retrieve.search import Index

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    idx = Index(cfg)
    resolver = Resolver(cfg, idx)
    if llm and not model:
        err_console.print("[red]--llm needs --model[/] (the service has no model of its own).")
        raise typer.Exit(2)
    with _named_model(model, think):
        ans = answer_query(cfg, idx, resolver, query, llm=llm, pick=pick)

    source_png = None
    if show_source and ans.entity is not None and ans.entity.pages:
        from src.answer.crops import save_crop
        out = cfg.reports_dir / "crops" / f"{ans.entity.id}.png"
        try:
            save_crop(cfg.pdf_dir / ans.entity.source_pdf, ans.entity.pages[0], out,
                      bbox=ans.entity.bbox, dpi=cfg.answer.show_source_dpi)
            source_png = str(out)
        except Exception as exc:  # noqa: BLE001
            err_console.print(f"[yellow]--show-source failed:[/] {exc}")
    idx.close()

    if json:
        payload = {"query": query, "kind": ans.kind, "stage": ans.stage,
                   "text": ans.text, "citation": ans.citation,
                   "resolved_from": ans.resolved_from, "source_png": source_png,
                   **ans.data}
        _emit(payload, True)
    else:
        style = {"statblock": "green", "field": "cyan", "faceted": "cyan",
                 "disambiguation": "yellow", "not_found": "red"}.get(ans.kind, "white")
        console.print(f"[{style}]{escape(ans.text)}[/]")
        if source_png:
            console.print(f"[dim]source crop → {source_png}[/]")


@app.command()
def suggest(
    query: str = typer.Argument(..., help='e.g. "a fairy-like dragon"'),
    kind: str | None = typer.Option(
        None, "--kind", help="restrict to creature|spell|item|feat|subclass"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Suggest entries from YOUR library that fit a thematic request — grounded and cited.

    Never invents: every suggestion is a real entry in your PDFs (or it says nothing fits).
    Uses the guarded LLM for one-line rationales when reachable, else retrieval-only."""
    from src.answer.suggest import ChatSession, suggest_turn
    from src.retrieve.search import Index

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    idx = Index(cfg)
    message = query if not kind else f"{query} ({kind})"
    result = suggest_turn(cfg, idx, ChatSession(id="cli"), message)
    idx.close()

    if json:
        _emit({"query": query, "kind": result.kind, "reply": result.reply,
               "query_used": result.query_used,
               "suggestions": [{"id": s.entity.id, "name": s.entity.name,
                                "entity_kind": s.entity.kind, "cr": s.entity.cr,
                                "citation": s.entity.citation(), "reason": s.reason,
                                "summary": s.summary} for s in result.suggestions]}, True)
    else:
        _print_suggestions(result)


def _print_suggestions(result) -> None:
    """The reply, then each card: name, summary, citation, reason. Library text is printed as
    text, never read as Rich markup (a citation '[book.pdf p.3]' would vanish as a style tag)."""
    if result.kind == "not_found":
        console.print(f"[red]{escape(result.reply)}[/]")
        return
    console.print(f"[cyan]{escape(result.reply)}[/]")
    for i, s in enumerate(result.suggestions, 1):
        console.print(f"  {i}. [green]{escape(s.entity.name)}[/] [dim]{escape(s.summary)}[/]  "
                      f"{escape(s.entity.citation())}")
        if s.reason:
            console.print(f"     [italic]{escape(s.reason)}[/]")


@app.command()
def chat(
    message: str = typer.Argument(..., help='a question, or "suggest a…" request'),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Unified assistant: answers rules/lore/character questions from your books (cited),
    suggests entities — rolling the top table card when a random result is asked for ('a
    random tavern rumour') — or rolls on a named roll table ('roll on the forest encounters
    table', 'I rolled a 17 on the wild magic table'). Q&A uses the guarded LLM when reachable,
    else returns the top passages; a roll never uses the LLM."""
    from src.answer.suggest import ChatSession, route_intent, suggest_turn
    from src.retrieve.search import Index

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    intent = route_intent(message)
    if intent in ("roll", "lookup"):           # SQLite only: no embedding model to load
        from src.answer.roll import roll_turn
        from src.index import db
        con = db.connect(cfg.index_dir)
        roll = roll_turn(cfg, con, ChatSession(id="cli"), message)
        con.close()
        if json:
            _emit(roll.to_dict(), True)
        else:
            _print_roll(roll)
        return
    idx = Index(cfg)
    if intent == "ask":
        from src.answer.ask import answer_question
        res = answer_question(cfg, idx, message)
        idx.close()
        if json:
            _emit({"mode": "answer", "kind": res.kind, "text": res.text,
                   "sources": [{"citation": s.citation, "source_pdf": s.source_pdf,
                                "page": s.page} for s in res.sources]}, True)
        else:
            console.print(f"[{'red' if res.kind == 'not_found' else 'white'}]"
                          f"{escape(res.text)}[/]")
        return

    from src.answer.roll import roll_after_suggest

    session = ChatSession(id="cli")
    res = suggest_turn(cfg, idx, session, message)
    roll = roll_after_suggest(cfg, idx.con, session, message, res)   # 'a random tavern rumour'
    idx.close()
    if json:
        _emit({"mode": "suggestion", "kind": res.kind, "reply": res.reply,
               "suggestions": [{"name": s.entity.name, "citation": s.entity.citation(),
                                "summary": s.summary, "reason": s.reason,
                                "needs_review": s.entity.needs_review}
                               for s in res.suggestions],
               "roll": roll.to_dict() if roll else None}, True)
    else:
        _print_suggestions(res)
        if roll:                              # under the cards, as the chat shows it
            _print_roll(roll)


def _print_roll(res) -> None:
    """A roll / lookup result: the message (it carries the verbatim row), then — where the row
    can't stand as the result — the extracted text, labelled for what it is."""
    style = {"hit": "green", "ambiguous": "yellow", "missing": "yellow",
             "unreliable_text": "yellow", "clarify": "cyan", "not_rolled": "yellow"}.get(
        res.outcome, "red")
    if res.lead:                          # which table was rolled; what was not counted
        console.print(escape(res.lead))
    console.print(f"[{style}]{escape(res.message)}[/]")
    if res.outcome == "unreliable_text" and res.rows:
        console.print("[dim]extracted text, may be cut across rows:[/]")
        for r in res.rows:
            console.print(f"[dim]  {escape(r.key)}  {escape(r.text)}[/]")
    elif res.outcome == "refused" and res.rows:
        console.print("[dim]the table as extracted:[/]")
        for r in res.rows:
            console.print(f"[dim]{'→' if r.match else ' '} {escape(r.key)}  {escape(r.text)}[/]")


@app.command()
def show(
    entity_id: str = typer.Argument(...),
    raw: bool = typer.Option(False, "--raw", help="Show the raw extracted text span"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Show a single entity by id."""
    from src.answer.render import render_statblock
    from src.index import db

    cfg = load_config()
    con = db.connect(cfg.index_dir)
    ent = db.get_entity(con, entity_id)
    con.close()
    if ent is None:
        _emit({"status": "not_found", "id": entity_id}, json)
        raise typer.Exit(1)
    if json:
        _emit(ent.model_dump(), True)
    elif raw:
        console.print(ent.raw_span)
    else:
        console.print(render_statblock(ent))


@app.command()
def stats(json: bool = typer.Option(False, "--json")) -> None:
    """Corpus + index statistics."""
    from src.index import db as _db

    cfg = load_config()
    pdfs = sorted(cfg.pdf_dir.glob("*.pdf")) if cfg.pdf_dir.exists() else []
    sqlite_path = cfg.index_dir / "rag.sqlite3"
    info = {"pdf_dir": str(cfg.pdf_dir), "pdf_count": len(pdfs),
            "index_present": sqlite_path.exists()}
    if sqlite_path.exists():
        con = _db.connect(cfg.index_dir)
        info.update(_db.stats(con))
        con.close()
    _emit(info, json)


@app.command()
def export(
    entity_id: str = typer.Argument(...),
    format: str = typer.Option("foundry-dnd5e", "--format"),
    out: str | None = typer.Option(None, "--out"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Export an entity (creature/spell/item/table) to a Foundry VTT dnd5e document JSON."""
    from src.export.foundry import to_foundry_document
    from src.index import db

    cfg = load_config()
    con = db.connect(cfg.index_dir)
    ent = db.get_entity(con, entity_id)
    con.close()
    if ent is None:
        _emit({"status": "not_found", "id": entity_id}, json)
        raise typer.Exit(1)
    if format != "foundry-dnd5e":
        _emit({"status": "error", "message": f"unknown format {format}"}, json)
        raise typer.Exit(1)
    doc, unmapped = to_foundry_document(ent)
    if doc is None:
        _emit({"status": "error", "message": unmapped[0] if unmapped else "unsupported kind"}, json)
        raise typer.Exit(1)
    out_path = out or str(cfg.reports_dir / "exports" / f"{ent.id}.foundry.json")
    from pathlib import Path
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    Path(out_path).write_text(_json.dumps(doc, ensure_ascii=False, indent=2), encoding="utf-8")
    # a RollTable is a core Foundry document without a `type`: it goes by its document name
    doc_type = doc.get("type", "RollTable")
    result = {"exported": out_path, "name": ent.name, "type": doc_type,
              "unmapped_fields": unmapped}
    if json:
        _emit(result, True)
    else:
        console.print(f"[green]Exported[/] {ent.name} ({doc_type}) → {out_path}")
        if unmapped:
            console.print(f"[yellow]Unmapped (not fabricated):[/] {', '.join(unmapped)}")


@app.command(name="export-all")
def export_all(
    format: str = typer.Option("foundry-dnd5e", "--format"),
    out: str | None = typer.Option(None, "--out"),
    json: bool = typer.Option(False, "--json"),
) -> None:
    """Export the whole library to Foundry — one JSON per book (creatures + spells + items)."""
    from src.export.foundry import export_library

    cfg = load_config()
    if format != "foundry-dnd5e":
        _emit({"status": "error", "message": f"unknown format {format}"}, json)
        raise typer.Exit(1)
    out_dir = out or str(cfg.reports_dir / "exports" / "foundry")
    summary = export_library(cfg, out_dir)
    if json:
        _emit(summary, True)
    else:
        console.print(f"[green]Exported[/] {summary['books']} book(s) → {out_dir}")
        console.print(f"  actors={summary['actors']} spells={summary['spells']} "
                      f"items={summary['items']}")


@app.command(name="eval")
def eval_cmd(json: bool = typer.Option(False, "--json")) -> None:
    """Run the eval suite and print metrics."""
    from src.eval.runner import run_eval

    cfg = load_config()
    setup_logging("WARNING", cfg.logging.as_json)
    report = run_eval(cfg)
    if json:
        _emit(report, True)
    else:
        from rich.table import Table
        t = Table(title="Eval suite")
        for c in ("Case", "Type", "Result", "Detail"):
            t.add_column(c)
        for r in report["results"]:
            t.add_row(r["id"], r["type"],
                      "[green]PASS[/]" if r["ok"] else "[red]FAIL[/]", r["detail"][:60])
        console.print(t)
        console.print(f"pass_rate={report['pass_rate']}  hit@1={report['hit@1']}  "
                      f"hit@5={report['hit@5']}  disambig={report['disambiguation_precision']}")
        if report["build_breaking_failures"]:
            err_console.print(f"[red]BUILD-BREAKING failures:[/] {report['build_breaking_failures']}")
            raise typer.Exit(1)



@app.command()
def calibrate(json: bool = typer.Option(False, "--json")) -> None:
    """Read-only diagnostic: sample resolver scores for representative real / near-miss /
    out-of-corpus probes against the confidence thresholds. A hand-tuning aid — it NEVER
    writes config or fits thresholds to the corpus (that would break easy expandability)."""
    from src.retrieve.cascade import Resolver
    from src.retrieve.search import Index

    cfg = load_config()
    setup_logging("WARNING", cfg.logging.as_json)
    idx = Index(cfg)
    r = Resolver(cfg, idx)
    probes = {"real": ["Aconite Dragon", "Apple Tree Dragon"],
              "near_miss": ["Wood Dragon", "Fire Dragon"],
              "out_of_corpus": ["Tarrasque", "Beholder", "Owlbear", "Mind Flayer"]}
    conf = cfg.matching.confidence
    rows = []
    for band, qs in probes.items():
        for q in qs:
            res = r.resolve(q)
            top = res.candidates[0].score if res.candidates else 0.0
            rows.append({"band": band, "query": q, "decision": res.decision,
                         "top_score": round(top, 3)})
    idx.close()
    report_obj = {"thresholds": {"auto_answer_min": conf.auto_answer_min,
                                 "auto_answer_margin": conf.auto_answer_margin,
                                 "not_found_max": conf.not_found_max}, "probes": rows}
    if json:
        _emit(report_obj, True)
    else:
        console.print(f"thresholds: auto>={conf.auto_answer_min} margin>={conf.auto_answer_margin} "
                      f"not_found<{conf.not_found_max}")
        for x in rows:
            console.print(f"  [{x['band']:13s}] {x['query']:16s} {x['decision']:12s} top={x['top_score']}")
        console.print("[dim]Diagnostic only — hand-edit config.yaml matching.confidence if needed.[/]")


@app.command()
def report(json: bool = typer.Option(False, "--json")) -> None:
    """(Re)write reports/needs_review.md — entities the parser flagged for review."""
    from src.index.ingest import write_needs_review_report

    cfg = load_config()
    path = write_needs_review_report(cfg)
    _emit({"report": str(path)} if json else {"status": "ok", "report": str(path)}, json)


@app.command()
def serve(
    host: str = typer.Option(None, "--host"),
    port: int = typer.Option(None, "--port"),
    insecure_no_auth: bool = typer.Option(
        False, "--insecure-no-auth",
        help="Development only: start without RAG_TOKEN. Allowed on a loopback host only."),
) -> None:
    """Start the HTTP service (contract/README.md). Requires RAG_TOKEN (32+ characters); it
    must only ever be reachable by the Loreforge gateway, never published."""
    import uvicorn

    from src.api.auth import AuthConfigError, serve_token

    cfg = load_config()
    setup_logging(cfg.logging.level, cfg.logging.as_json)
    host = host or cfg.server.host
    try:
        token = serve_token(cfg.server.token, host, insecure_no_auth)
    except AuthConfigError as exc:
        err_console.print(f"[red]Refusing to start:[/] {escape(str(exc))}")
        raise typer.Exit(2) from None
    if token is None:
        err_console.print("[yellow]Authentication is disabled (--insecure-no-auth). Never "
                          "expose this server.[/]")
    if gpu_packages.available():
        gpu_packages.mark_used(cfg.models_dir)
    else:
        err_console.print("[yellow]PyTorch is missing, so nothing can be indexed or searched. "
                          "Run scripts/fetch_models.py first.[/]")
    from src.api.app import create_app

    uvicorn.run(
        create_app(cfg, insecure_no_auth=token is None),
        host=host,
        port=port or cfg.server.port,
        log_level=cfg.logging.level.lower(),
        server_header=False,
    )


if __name__ == "__main__":
    app()
