"""FastAPI backend + single-page web UI. localhost / LAN only, single user by design.

Endpoints:
  GET /               -> web UI
  GET /api/ask        -> resolve + answer (verbatim / did-you-mean / refusal / faceted)
  GET /api/show/{id}  -> full entity JSON
  GET /api/source/{id}-> PNG crop of the source region
  GET /api/stats      -> corpus/index stats
"""
from __future__ import annotations

import threading
import uuid
from pathlib import Path

from fastapi import FastAPI, File, Query, UploadFile
from fastapi.responses import HTMLResponse, JSONResponse, Response
from pydantic import BaseModel

from src.answer.answer import answer_query
from src.config import load_config
from src.index import db
from src.logging_setup import get_logger
from src.retrieve.cascade import Resolver
from src.retrieve.search import Index

log = get_logger(__name__)
app = FastAPI(title="D&D 5e Homebrew RAG", version="0.1.0")
_cfg = load_config()
_state: dict = {}
_state_lock = threading.Lock()
_jobs: dict = {}  # job_id -> {status, ...} for background ingest of uploads
_chats: dict = {}  # session_id -> ChatSession (grounded suggestion chatbot, in-memory)
_chats_lock = threading.Lock()


def _index() -> tuple[Index, Resolver]:
    # Locked double-check: the embedding model loads lazily on first use, and torch model
    # construction is not thread-safe. Without this, a cold burst of concurrent requests
    # (page load + a query) races and can fail with 'Cannot copy out of meta tensor',
    # 500-ing the query so the UI shows nothing.
    if "index" not in _state:
        with _state_lock:
            if "index" not in _state:
                idx = Index(_cfg)
                _state["index"] = idx
                _state["resolver"] = Resolver(_cfg, idx)
    return _state["index"], _state["resolver"]


@app.on_event("startup")
def _warm() -> None:
    """Build the index + load the embedding model once, single-threaded, before serving —
    so the first real request never triggers a cold concurrent model load."""
    try:
        _index()
        log.info("warmup complete: index + embedding model loaded")
    except Exception:
        log.exception("warmup failed; will retry lazily on first request")


@app.get("/health")
def health() -> dict:
    return {"status": "ok"}


@app.get("/api/version")
def version() -> dict:
    return {"version": "0.1.0", "default_parser": _cfg.ingest.default_parser,
            "embedding": _cfg.models.embedding.repo, "llm_enabled": _cfg.models.llm.enabled}


@app.get("/api/stats")
def stats() -> dict:
    con = db.connect(_cfg.index_dir)
    s = db.stats(con)
    con.close()
    return s


@app.post("/api/ingest")
async def api_ingest(files: list[UploadFile] = File(...)) -> JSONResponse:
    """Accept PDF upload(s), save into pdf_dir, and ingest them INCREMENTALLY in the
    background (a scanned book goes through OCR and must not block the request)."""
    saved = []
    _cfg.pdf_dir.mkdir(parents=True, exist_ok=True)
    for f in files:
        if not (f.filename or "").lower().endswith(".pdf"):
            continue
        dest = _cfg.pdf_dir / Path(f.filename).name
        dest.write_bytes(await f.read())
        saved.append(dest)
    if not saved:
        return JSONResponse({"error": "no .pdf files in upload"}, status_code=400)
    job_id = uuid.uuid4().hex[:12]
    _jobs[job_id] = {"status": "running", "files": [p.name for p in saved]}
    threading.Thread(target=_run_ingest_job, args=(job_id, saved), daemon=True).start()
    return JSONResponse({"job_id": job_id, "status": "running",
                         "files": [p.name for p in saved]})


def _run_ingest_job(job_id: str, saved: list[Path]) -> None:
    from src.index.ingest import ingest_paths

    try:
        summary = ingest_paths(_cfg, saved, force=True)  # force: re-uploaded file replaces
        _state.clear()  # drop cached Index/Resolver so new entities are searchable at once
        _jobs[job_id] = {"status": "done", "summary": summary,
                         "files": [p.name for p in saved]}
        log.info("upload ingest %s done: %s entities", job_id, summary["entities"])
    except Exception as exc:  # noqa: BLE001
        _jobs[job_id] = {"status": "error", "error": str(exc),
                         "files": [p.name for p in saved]}
        log.warning("upload ingest %s failed: %s", job_id, exc)


@app.get("/api/ingest/status/{job_id}")
def api_ingest_status(job_id: str) -> JSONResponse:
    return JSONResponse(_jobs.get(job_id, {"status": "unknown"}))


@app.get("/api/ask")
def api_ask(q: str = Query(...), pick: int | None = None, llm: bool = False) -> JSONResponse:
    idx, resolver = _index()
    a = answer_query(_cfg, idx, resolver, q, llm=llm, pick=pick)
    ent = a.entity
    return JSONResponse({
        "query": q, "kind": a.kind, "stage": a.stage, "text": a.text,
        "citation": a.citation, "resolved_from": a.resolved_from,
        "entity": ({"id": ent.id, "name": ent.name, "kind": ent.kind, "cr": ent.cr,
                    "provenance": ent.provenance, "needs_review": ent.needs_review,
                    "pages": ent.pages, "source_pdf": ent.source_pdf} if ent else None),
        "candidates": [{"id": c.entity.id, "name": c.entity.name, "cr": c.entity.cr,
                        "citation": c.entity.citation(), "score": round(c.score, 3),
                        "stage": c.stage} for c in a.candidates],
        "data": a.data,
    })


class ChatReq(BaseModel):
    message: str = ""
    session_id: str | None = None


@app.post("/api/chat")
def api_chat(req: ChatReq) -> JSONResponse:
    """Unified grounded chatbot (multi-turn). A question ('how does X work?', 'the NPC's AC')
    is answered from the book text with citations; a 'suggest a…' request returns entity picks
    from a closed candidate pool — and, when it asks for a random result ('a random tavern
    rumour'), the top table card rolled, under `roll`; 'roll it' / 'I rolled a 17 on that
    table' rolls on (or looks up) a roll table and returns its row verbatim. None ever invents.
    Session memory is kept server-side."""
    from src.answer.roll import roll_after_suggest
    from src.answer.suggest import ChatSession, route_intent, suggest_turn

    message = (req.message or "").strip()
    if not message:
        return JSONResponse({"error": "empty message"}, status_code=400)
    idx, _resolver = _index()
    sid = req.session_id or uuid.uuid4().hex[:12]
    with _chats_lock:
        session = _chats.get(sid) or ChatSession(id=sid)
        _chats[sid] = session

    intent = route_intent(message)
    if intent in ("roll", "lookup"):
        from src.answer.roll import roll_turn
        return JSONResponse({"session_id": sid,
                             **roll_turn(_cfg, idx.con, session, message).to_dict()})

    if intent == "ask":
        from src.answer.ask import answer_question
        res = answer_question(_cfg, idx, message, session)
        return JSONResponse({
            "session_id": sid, "mode": "answer", "kind": res.kind, "text": res.text,
            "sources": [{"citation": s.citation, "source_pdf": s.source_pdf, "page": s.page}
                        for s in res.sources],
        })

    result = suggest_turn(_cfg, idx, session, message)
    roll = roll_after_suggest(_cfg, idx.con, session, message, result)
    return JSONResponse({
        "session_id": sid, "mode": "suggestion", "kind": result.kind, "reply": result.reply,
        "query_used": result.query_used,
        "suggestions": [{"id": s.entity.id, "name": s.entity.name, "kind": s.entity.kind,
                         "cr": s.entity.cr, "citation": s.entity.citation(),
                         "reason": s.reason, "summary": s.summary,
                         "needs_review": s.entity.needs_review}
                        for s in result.suggestions],
        "roll": roll.to_dict() if roll else None,
    })


@app.post("/api/chat/reset")
def api_chat_reset(req: ChatReq) -> JSONResponse:
    """Forget a conversation (the 'New chat' button)."""
    if req.session_id:
        with _chats_lock:
            _chats.pop(req.session_id, None)
    return JSONResponse({"status": "ok"})


@app.get("/api/show/{entity_id}")
def api_show(entity_id: str) -> JSONResponse:
    con = db.connect(_cfg.index_dir)
    ent = db.get_entity(con, entity_id)
    con.close()
    if ent is None:
        return JSONResponse({"error": "not found"}, status_code=404)
    return JSONResponse(ent.model_dump())


@app.get("/api/source/{entity_id}")
def api_source(entity_id: str, page: int | None = None) -> Response:
    """PNG crop of the entity's source region; `page` (one of the entity's pages) renders that
    whole page instead — e.g. the page a rolled table row is on."""
    from src.answer.crops import render_crop_png

    con = db.connect(_cfg.index_dir)
    ent = db.get_entity(con, entity_id)
    con.close()
    if ent is None or not ent.pages:
        return JSONResponse({"error": "not found"}, status_code=404)
    pg = page if page in ent.pages else ent.pages[0]
    png = render_crop_png(_cfg.pdf_dir / ent.source_pdf, pg,
                          ent.bbox if pg == ent.pages[0] else None,
                          dpi=_cfg.answer.show_source_dpi)
    return Response(content=png, media_type="image/png")


@app.get("/api/export/foundry/{entity_id}")
def api_export_one(entity_id: str) -> Response:
    """Download one entity as a Foundry dnd5e document JSON (creature/spell/item)."""
    import json as _j

    from src.export.foundry import to_foundry_document

    con = db.connect(_cfg.index_dir)
    ent = db.get_entity(con, entity_id)
    con.close()
    if ent is None:
        return JSONResponse({"error": "not found"}, status_code=404)
    doc, _unmapped = to_foundry_document(ent)
    if doc is None:
        return JSONResponse({"error": f"{ent.kind} not exported to Foundry"}, status_code=400)
    body = _j.dumps(doc, ensure_ascii=False, indent=2)
    return Response(content=body, media_type="application/json",
                    headers={"Content-Disposition": f'attachment; filename="{entity_id}.foundry.json"'})


@app.get("/api/export/foundry-all.zip")
def api_export_all() -> Response:
    """Export the whole library — one JSON per book — and stream it as a ZIP download."""
    import io
    import zipfile

    from src.export.foundry import export_library

    out_dir = _cfg.reports_dir / "exports" / "foundry"
    summary = export_library(_cfg, out_dir)
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
        for fp in summary["files"]:
            zf.write(fp, arcname=Path(fp).name)
    log.info("foundry export-all: %s books, %s actors / %s spells / %s items",
             summary["books"], summary["actors"], summary["spells"], summary["items"])
    return Response(content=buf.getvalue(), media_type="application/zip",
                    headers={"Content-Disposition": 'attachment; filename="foundry-library.zip"'})


@app.get("/", response_class=HTMLResponse)
def index() -> str:
    html = Path(__file__).parent / "web" / "index.html"
    return html.read_text(encoding="utf-8")
