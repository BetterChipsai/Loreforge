"""The HTTP service Loreforge's DM-only gateway talks to (and nothing else: it listens on an
internal network, never on a published port). `contract/README.md` is the interface; this
module implements it.

  GET    /health (and HEAD)                   no token; {"status": "ok"}
  GET    /api/status                          readiness, LLM availability, stats, ingest queue
  GET    /api/ask?q=&pick=                    the lookup (never the LLM)
  GET    /api/entities/{id}                   one entity, rendered verbatim
  GET    /api/entities/{id}/source[?page=N]   PNG: the entity's region, or one of its pages
  GET    /api/books/{book_id}/pages/{page}    PNG: a whole page of a book
  GET    /api/entities/{id}/foundry           the Foundry VTT dnd5e document
  GET    /api/foundry/library.zip             every book's Foundry documents
  POST   /api/chat                            one chat turn (answer | suggestion | roll)
  DELETE /api/chat/sessions/{session_id}      forget a conversation
  POST   /api/books/preflight                 would this upload be accepted?
  PUT    /api/books/{name}                    upload a PDF (streamed) and queue its ingest
  GET    /api/jobs, /api/jobs/{id}            ingest jobs

Everything except /health needs the bearer token (auth.py). The index loads on a background
thread at startup; until it is ready the endpoints that need it answer 503 `unavailable`. Then
every PDF the index doesn't know (an upload whose job a restart lost) gets an ingest job
(recovery.py), and a write by another process (a CLI `rag ingest`) is picked up within
RELOAD_CHECK_S (state.py, `watch`).
"""
from __future__ import annotations

import json
import re
import threading
import time
from collections.abc import Callable
from contextlib import asynccontextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Annotated

from fastapi import FastAPI, Query, Request
from fastapi import Path as PathParam
from fastapi.responses import JSONResponse, Response
from pydantic import BaseModel, Field

from src.api import errors
from src.api.auth import MIN_TOKEN_LEN, AuthConfigError, BearerAuth
from src.api.contract import ContractHeader
from src.api.errors import ApiError, invalid, not_found
from src.api.exports import LibraryExport, sweep_leftovers
from src.api.jobs import JOB_ID, Job, JobFailed, JobQueue
from src.api.recovery import Recovery
from src.api.sessions import SESSION_ID, SessionBusy, SessionStore
from src.api.state import Snapshot, SnapshotHolder, build_snapshot
from src.api.uploads import Uploads
from src.config import Config, load_config
from src.ingest.entities import Entity
from src.ingest.ids import file_slug
from src.logging_setup import get_logger

log = get_logger(__name__)

VERSION = "0.1.0"
ENTITY_ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,199}$")
BOOK_ID = ENTITY_ID
TURN_BUDGET_S = 320.0          # every LLM call of one chat turn shares this
LLM_PROBE_TTL_S = 30.0         # how long /api/status trusts an Ollama availability check
RELOAD_CHECK_S = 5.0           # how often the index is checked for another process's writes
MAX_MESSAGE = 2000


# --- request bodies -----------------------------------------------------------------------
class ChatLlm(BaseModel):
    """The language model for a turn (ADR-161): the service has none of its own."""
    model: str
    think: bool | str | None = None


class ChatRequest(BaseModel):
    session_id: str
    message: str
    llm: ChatLlm


class PreflightRequest(BaseModel):
    name: str
    size: Annotated[int, Field(strict=True)]


# --- helpers ------------------------------------------------------------------------------
def _check_id(value: str, pattern: re.Pattern, what: str) -> str:
    if not pattern.fullmatch(value):
        raise invalid(f"Malformed {what}.")
    return value


def entity_summary(ent: Entity) -> dict:
    from src.export.foundry import EXPORTABLE_KINDS

    return {"id": ent.id, "name": ent.name, "kind": ent.kind, "cr": ent.cr,
            "provenance": ent.provenance, "needs_review": ent.needs_review,
            "pages": ent.pages, "source_pdf": ent.source_pdf,
            "book_id": file_slug(ent.source_pdf), "exportable": ent.kind in EXPORTABLE_KINDS}


class LlmProbe:
    """Whether Ollama answers (2 s timeout) and which models it has, cached for LLM_PROBE_TTL_S;
    one probe at a time. A probe returns the model names, None when Ollama doesn't answer, or
    (tests) a bool: it answers, with no models known."""

    def __init__(self, cfg: Config, probe: Callable[[], list[str] | bool | None] | None = None,
                 ttl_s: float = LLM_PROBE_TTL_S, clock: Callable[[], float] = time.monotonic):
        from src.answer import llm

        self._probe = probe or (lambda: llm.installed_models(cfg))
        self._ttl, self._clock = ttl_s, clock
        self._lock = threading.Lock()
        self._at: float | None = None
        self._value: list[str] | bool | None = None

    def _current(self) -> list[str] | bool | None:
        with self._lock:
            now = self._clock()
            if self._at is None or now - self._at >= self._ttl:
                try:
                    self._value = self._probe()
                except Exception:  # noqa: BLE001 — unreachable is just "not available"
                    self._value = None
                self._at = self._clock()
            return self._value

    def available(self) -> bool:
        value = self._current()
        return value is not None and value is not False

    def has(self, model: str) -> bool | None:
        """Whether Ollama has `model` downloaded; None when it doesn't answer or can't say."""
        from src.answer import llm

        value = self._current()
        if not isinstance(value, list):
            return None
        return any(llm.same_model(model, name) for name in value)


def _pdf_path(cfg: Config, rel: str) -> Path:
    """The PDF for an index path (from the index, never from the request), confined to the
    PDF dir. 404 if it is gone from disk."""
    gone = not_found("The book's PDF is not in the library any more.")
    root = cfg.pdf_dir.resolve()
    try:
        # both sides resolved: `..`, an absolute path and a symlink pointing out all land
        # outside `root`
        path = (root / rel).resolve()
        inside = path != root and path.is_relative_to(root) and path.is_file()
    except (OSError, RuntimeError, ValueError):       # a symlink loop, a NUL byte, …
        raise gone from None
    if not inside:
        raise gone
    return path


def _render(cfg: Config, rel: str, page: int, bbox=None) -> Response:
    from src.answer import crops

    path = _pdf_path(cfg, rel)
    try:
        png = crops.render_crop_png(path, page, bbox, dpi=cfg.answer.show_source_dpi)
    except crops.PageNotFound:
        raise not_found(f"The book has no page {page}.") from None
    return Response(content=png, media_type="image/png")


# A failed job's `error` is one of these sentences, chosen by the kind of failure — never an
# exception's text, which holds container paths and library internals (that is logged).
OPEN_FAILED = "The PDF could not be opened."
READ_FAILED = "The PDF could not be read."
INDEX_FAILED = "Indexing the book failed."
GONE = "The PDF is no longer in the library."
RELOAD_FAILED = "The book was ingested, but reloading the index failed."
MOVED_ASIDE = "It was moved out of the library, so it can be uploaded again."
_FAILURES = {"open": OPEN_FAILED, "read": READ_FAILED, "index": INDEX_FAILED}
FAILED_DIR = ".failed"          # <pdf dir>/.failed/<job id>/<relative path>; never indexed


def _row(cfg: Config, key: str):
    from src.index import db

    con = db.connect(cfg.index_dir)
    try:
        return con.execute("SELECT n_entities, duplicate_of FROM files WHERE path=?",
                           (key,)).fetchone()
    finally:
        con.close()


def _indexed(cfg: Config, key: str, path: Path) -> bool:
    """Whether the index holds this very file: a row for its path with the hash of its bytes."""
    from src.index import db
    from src.ingest.hashing import sha256_file

    con = db.connect(cfg.index_dir)
    try:
        sha = db.file_sha(con, key)
    finally:
        con.close()
    return sha is not None and sha == sha256_file(path)


def _set_aside(cfg: Config, job: Job, key: str, sentence: str) -> str:
    """After a failed ingest: if the book is not in the index, move its PDF to
    `<pdf dir>/.failed/<job id>/<key>` (a dot-folder, which ingest discovery and the startup
    recovery skip), so its name is free for a new upload. Returns the job's error sentence."""
    try:
        # in the index all the same: the run failed after this file was committed (its
        # closing pass), or before it touched the rows of an earlier ingest of the same
        # bytes. A row for other bytes (a book whose PDF was removed by hand) is not this
        # file: left in place it would block the name, and no restart would retry it
        if _indexed(cfg, key, job.path):
            return sentence
        dest = cfg.pdf_dir / FAILED_DIR / job.id / key
        dest.parent.mkdir(parents=True, exist_ok=True)
        job.path.rename(dest)
    except Exception:  # noqa: BLE001 — the job still fails with its own sentence
        log.exception("could not move the failed upload %s out of the library", key)
        return sentence
    log.warning("ingest job %s: moved %s to %s", job.id, key, dest.relative_to(cfg.pdf_dir))
    return f"{sentence} {MOVED_ASIDE}"


def _ingest_job(cfg: Config, holder: SnapshotHolder, job: Job) -> dict:
    """The worker's job: ingest the one uploaded (or recovered) file incrementally, then swap
    in a fresh snapshot so the book is searchable. A failure is one of the fixed sentences
    above; an un-indexed PDF is moved out of the library (`_set_aside`)."""
    from src.index.ingest import _rel_key, ingest_paths

    if job.path is None or not job.path.is_file():
        raise JobFailed(GONE)
    key = _rel_key(cfg, job.path)
    try:
        summary = ingest_paths(cfg, [job.path], force=True)
    except Exception:  # noqa: BLE001 — the model, the vector store, … (logged, not shown)
        log.exception("ingest job %s (%s) failed", job.id, key)
        raise JobFailed(_set_aside(cfg, job, key, INDEX_FAILED)) from None
    if summary["failed"]:
        failed = summary["failed"][0]
        log.warning("ingest job %s (%s) failed (%s): %s", job.id, key,
                    failed.get("reason"), failed.get("error"))
        sentence = _FAILURES.get(failed.get("reason"), INDEX_FAILED)
        raise JobFailed(_set_aside(cfg, job, key, sentence))
    row = _row(cfg, key)
    try:
        holder.rebuild()
    except Exception as exc:
        log.exception("reloading the index after ingest job %s failed", job.id)
        raise JobFailed(RELOAD_FAILED) from exc
    if row is None:
        return {"entities": summary["entities"], "duplicate_of": None}
    return {"entities": row["n_entities"], "duplicate_of": row["duplicate_of"]}


# --- the app ------------------------------------------------------------------------------
def create_app(cfg: Config | None = None, *,
               snapshot_factory: Callable[[], Snapshot] | None = None,
               job_runner: Callable[[Job], dict] | None = None,
               clock: Callable[[], float] = time.monotonic,
               llm_probe: Callable[[], bool] | None = None,
               insecure_no_auth: bool = False,
               reload_check_s: float = RELOAD_CHECK_S) -> FastAPI:
    """The service. Test seams: `snapshot_factory` (instead of opening the real index),
    `job_runner` (instead of the real ingest), `clock` (session TTLs), `llm_probe`,
    `reload_check_s` (how often the index is checked for another process's writes).
    Without `insecure_no_auth` a token of MIN_TOKEN_LEN+ characters (cfg.server.token, i.e.
    RAG_TOKEN) is required."""
    cfg = cfg or load_config()
    token = cfg.server.token
    if not insecure_no_auth and (not token or len(token) < MIN_TOKEN_LEN):
        raise AuthConfigError(f"a bearer token of at least {MIN_TOKEN_LEN} characters is "
                              "required (RAG_TOKEN)")
    holder = SnapshotHolder(snapshot_factory or (lambda: build_snapshot(cfg)))
    jobs = JobQueue(job_runner or (lambda job: _ingest_job(cfg, holder, job)))
    sessions = SessionStore(clock=clock)
    uploads = Uploads(cfg.pdf_dir, jobs, max_bytes=cfg.server.max_upload_mb * 1024 * 1024)
    export = LibraryExport(cfg)
    probe = LlmProbe(cfg, llm_probe)
    recovery = Recovery(cfg, holder, jobs)

    @asynccontextmanager
    async def lifespan(_app: FastAPI):
        try:
            uploads.prepare()
        except OSError:
            log.exception("could not prepare the upload folder %s", uploads.incoming)
        sweep_leftovers(cfg.tmp_dir)
        recovery.start()                 # lists the library now, before any upload can land
        jobs.start()
        threading.Thread(target=holder.load_until_ready, name="rag-index-loader",
                         daemon=True).start()
        stop_watch = threading.Event()
        watcher = threading.Thread(target=holder.watch, name="rag-index-watch", daemon=True,
                                   args=(reload_check_s, stop_watch,
                                         lambda: jobs.running_id() is not None))
        watcher.start()
        try:
            yield
        finally:
            recovery.stop()
            stop_watch.set()
            watcher.join(5)
            jobs.stop()
            holder.close()

    app = FastAPI(title="Sourcebooks RAG service", version=VERSION, docs_url=None,
                  redoc_url=None, openapi_url=None, lifespan=lifespan)
    app.state.rag = SimpleNamespace(cfg=cfg, holder=holder, jobs=jobs, sessions=sessions,
                                    uploads=uploads, export=export, probe=probe,
                                    recovery=recovery)
    errors.install(app)
    if token and len(token) >= MIN_TOKEN_LEN:          # a valid token always enforces auth
        app.add_middleware(BearerAuth, token=token)
    else:
        log.warning("AUTHENTICATION IS DISABLED (--insecure-no-auth); never expose this server")
    app.add_middleware(ContractHeader)                 # outermost: a 401 carries it too

    # --- status ------------------------------------------------------------------------
    @app.api_route("/health", methods=["GET", "HEAD"])      # FastAPI adds no HEAD itself
    def health() -> dict:
        return {"status": "ok"}

    @app.get("/api/status")
    def status(model: Annotated[str | None, Query(max_length=200)] = None) -> dict:
        from src.answer import llm

        if model is not None and not llm.MODEL_NAME.fullmatch(model):
            raise invalid("The model name is not one Ollama uses.")
        stats = None
        if holder.ready:
            try:
                with holder.use() as snap:
                    from src.index import db

                    stats = db.stats(snap.index.con)
            except ApiError:
                stats = None
        enabled = cfg.models.llm.enabled
        available = probe.available() if enabled else False
        return {"version": VERSION, "ready": holder.ready,
                "llm": {"enabled": enabled, "available": available,
                        "model_ready": probe.has(model) if available and model else None},
                "stats": stats,
                "ingest": {"running": jobs.running_id(), "queued": jobs.queued()},
                "max_upload_mb": cfg.server.max_upload_mb}

    # --- lookup ------------------------------------------------------------------------
    @app.get("/api/ask")
    def ask(q: Annotated[str, Query(min_length=1, max_length=200)],
            pick: Annotated[int | None, Query(ge=1, le=10)] = None) -> dict:
        from src.answer.answer import answer_query

        if not q.strip():
            raise invalid("q must not be blank.")
        with holder.use() as snap:
            a = answer_query(cfg, snap.index, snap.resolver, q, llm=False, pick=pick)
        return {"query": q, "kind": a.kind, "stage": a.stage, "text": a.text,
                "citation": a.citation, "resolved_from": a.resolved_from,
                "entity": entity_summary(a.entity) if a.entity else None,
                "candidates": [{"id": c.entity.id, "name": c.entity.name, "cr": c.entity.cr,
                                "citation": c.entity.citation(), "score": round(c.score, 3),
                                "stage": c.stage} for c in a.candidates],
                "data": a.data}

    def _entity(snap: Snapshot, entity_id: str) -> Entity:
        from src.index import db

        _check_id(entity_id, ENTITY_ID, "entity id")
        ent = db.get_entity(snap.index.con, entity_id)
        if ent is None:
            raise not_found("No entity with this id.")
        return ent

    @app.get("/api/entities/{entity_id}")
    def entity(entity_id: str) -> dict:
        from src.answer.render import render_statblock

        with holder.use() as snap:
            ent = _entity(snap, entity_id)
        return {"entity": entity_summary(ent), "text": render_statblock(ent),
                "citation": ent.citation()}

    @app.get("/api/entities/{entity_id}/source")
    def entity_source(entity_id: str,
                      page: Annotated[int | None, Query(ge=1)] = None) -> Response:
        with holder.use() as snap:
            ent = _entity(snap, entity_id)
        if not ent.pages:
            raise not_found("This entity has no source page.")
        if page is None:
            return _render(cfg, ent.source_pdf, ent.pages[0], ent.bbox)
        if page not in ent.pages:
            raise not_found("That page is not one of this entity's pages.")
        return _render(cfg, ent.source_pdf, page)

    @app.get("/api/books/{book_id}/pages/{page}")
    def book_page(book_id: str, page: Annotated[int, PathParam(ge=1)]) -> Response:
        _check_id(book_id, BOOK_ID, "book id")
        with holder.use() as snap:
            rel = snap.books.get(book_id)
        if rel is None:
            raise not_found("No book with this id.")
        return _render(cfg, rel, page)

    # --- Foundry -----------------------------------------------------------------------
    @app.get("/api/entities/{entity_id}/foundry")
    def entity_foundry(entity_id: str) -> Response:
        from src.export.foundry import to_foundry_document

        with holder.use() as snap:
            ent = _entity(snap, entity_id)
        doc, _unmapped = to_foundry_document(ent)
        if doc is None:
            raise ApiError(404, "not_exportable",
                           f"Entries of kind {ent.kind!r} have no Foundry mapping.")
        return Response(content=json.dumps(doc, ensure_ascii=False, indent=2),
                        media_type="application/json", headers={
                            "Content-Disposition":
                                f'attachment; filename="{ent.id}.foundry.json"'})

    @app.get("/api/foundry/library.zip")
    def library_zip() -> Response:
        holder.require_ready()
        return export.response()

    # --- chat --------------------------------------------------------------------------
    @app.post("/api/chat")
    def chat(req: ChatRequest) -> dict:
        from src.answer import llm

        sid = _check_id(req.session_id, SESSION_ID, "session id")
        message = req.message.strip()
        if not message:
            raise invalid("The message is empty.")
        if len(req.message) > MAX_MESSAGE:
            raise invalid(f"The message is longer than {MAX_MESSAGE} characters.")
        if not llm.MODEL_NAME.fullmatch(req.llm.model):
            raise invalid("The model name is not one Ollama uses.")
        think = req.llm.think
        if isinstance(think, str) and not llm.THINK_LEVEL.fullmatch(think):
            raise invalid("think is true, false, null or a level such as low.")
        with holder.use() as snap:
            try:
                with (sessions.turn(sid) as session, llm.turn_budget(TURN_BUDGET_S),
                      llm.use_model(req.llm.model, think)):
                    out = _chat_turn(cfg, snap, session, message)
            except SessionBusy:
                raise ApiError(429, "busy", "This chat session is still answering the "
                                            "previous message.") from None
        return {"session_id": sid, **out}

    @app.delete("/api/chat/sessions/{session_id}", status_code=204)
    def forget_session(session_id: str) -> Response:
        sessions.forget(_check_id(session_id, SESSION_ID, "session id"))
        return Response(status_code=204)

    # --- uploads and jobs --------------------------------------------------------------
    @app.post("/api/books/preflight", status_code=204)
    def preflight(req: PreflightRequest) -> Response:
        uploads.preflight(req.name, req.size)
        return Response(status_code=204)

    @app.put("/api/books/{name:path}", status_code=202)
    async def upload(name: str, request: Request) -> JSONResponse:
        job = await uploads.receive(request, name)
        return JSONResponse(job, status_code=202, headers={"Location": f"/api/jobs/{job['id']}"})

    @app.get("/api/jobs")
    def list_jobs() -> dict:
        return {"jobs": jobs.recent()}

    @app.get("/api/jobs/{job_id}")
    def get_job(job_id: str) -> dict:
        job = jobs.get(_check_id(job_id, JOB_ID, "job id"))
        if job is None:
            raise not_found("No job with this id.")
        return job

    return app


def _chat_turn(cfg: Config, snap: Snapshot, session, message: str) -> dict:
    """Route one message: a roll / lookup on a roll table, a grounded question, or a
    suggestion (which may add a roll of its top table card)."""
    from src.answer.ask import answer_question
    from src.answer.roll import roll_after_suggest, roll_turn
    from src.answer.suggest import route_intent, suggest_turn

    idx = snap.index
    intent = route_intent(message)
    if intent in ("roll", "lookup"):
        return roll_turn(cfg, idx.con, session, message).to_dict()
    if intent == "ask":
        res = answer_question(cfg, idx, message)
        return {"mode": "answer", "kind": res.kind, "text": res.text,
                "sources": [{"citation": s.citation, "source_pdf": s.source_pdf,
                             "book_id": file_slug(s.source_pdf), "page": s.page}
                            for s in res.sources]}
    result = suggest_turn(cfg, idx, session, message)
    roll = roll_after_suggest(cfg, idx.con, session, message, result)
    return {"mode": "suggestion", "kind": result.kind, "reply": result.reply,
            "query_used": result.query_used,
            "suggestions": [{"id": s.entity.id, "name": s.entity.name, "kind": s.entity.kind,
                             "cr": s.entity.cr, "citation": s.entity.citation(),
                             "reason": s.reason, "summary": s.summary,
                             "needs_review": s.entity.needs_review}
                            for s in result.suggestions],
            "roll": roll.to_dict() if roll else None}
