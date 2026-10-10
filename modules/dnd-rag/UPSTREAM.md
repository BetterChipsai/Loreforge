# Upstream

This directory is an adapted copy of the standalone DnD RAG. Loreforge runs it as the optional Sourcebooks module (ADR-133).

| | |
|---|---|
| Source | https://github.com/BetterChipsai/dnd-rag (local checkout `C:\Users\phase\Desktop\DnD RAG`) |
| Commit | `03652b4138a629043e31a2c08a10a5019ead083a` (`feat(chat): 8k LLM window covering more books per answer`) |
| Imported | 2026-10-10, all 110 tracked files, no history |
| Command | `git -C "<dnd-rag checkout>" archive --format=tar --prefix=modules/dnd-rag/ 03652b4 \| tar -x -f -` |

The original stays a separate, standalone project. Changes here don't flow back, and changes there don't flow in automatically.

## Licence

The original declares MIT in `pyproject.toml` and ships no LICENSE file. The author relicensed this copy as AGPL-3.0-or-later along with the rest of Loreforge (see the repository's `LICENSE`).

## Changes from the original

The import commit is the unchanged snapshot plus this file. Every adaptation after it is listed here.

R1 — the service for Loreforge's gateway (`contract/README.md`):

- **API replaced by the contract.** `src/api/app.py` is now `create_app()`, implementing exactly the endpoints of `contract/README.md`: status, lookup, entity, source and book-page PNGs, Foundry export of one entity or the library, chat turns, session forgetting, upload preflight, streaming upload, jobs. Removed: the built-in web UI (`src/api/web/index.html`, `/`), the FastAPI docs and OpenAPI schema, the multipart `POST /api/ingest`, `/api/ingest/status/*`, `/api/show/*`, `/api/source/*`, `/api/export/*`, `/api/chat/reset`, `/api/version`, `/api/stats`. Lifespan instead of `on_event`. All errors, including validation (400 `invalid` instead of 422) and unknown paths (404 `not_found`), have the contract's `{"error", "message"}` shape; a wrong method on a known path is 405 `method_not_allowed`.
- **Authentication.** `src/api/auth.py`: a pure ASGI middleware requires `Authorization: Bearer <RAG_TOKEN>` (constant-time compare) on everything but `GET /health`. `rag serve` refuses to start without a token of 32+ characters, unless `--insecure-no-auth` is given on a loopback host.
- **Search state race fixed.** The global `_state` dict that an upload's ingest cleared under running requests is replaced by an immutable snapshot (index, warmed resolver, book map) swapped under a lock (`src/api/state.py`); requests hold it by reference count, so the retired SQLite connection closes after its last request, and an older build never replaces a newer one. The index loads on a background thread at startup (`/health` and `/api/status` answer at once; the index endpoints answer 503 until it is ready).
- **Vector reads survive compaction.** An ingest's `optimize()` deleted the files of the LanceDB version a long-lived reader was pinned to, so the next search failed. `VectorStore(fresh_reads=True)` (the server's) reads the newest version every time, and every read is retried once on a reopened table.
- **Uploads stream.** `src/api/uploads.py`: `PUT /api/books/{name}` streams the body to `<pdf dir>/.incoming/<uuid>.part` (never held in memory), checks Content-Length, the size limit (`RAG_MAX_UPLOAD_MB`), the file-name rules, the `%PDF-` magic, free disk space (size + 2 GiB) and queue room, fsyncs, and publishes without ever overwriting a book (a hard link, or a locked check-then-rename where links are unsupported); names are compared case-insensitively and, beyond the contract's rules, limited to 255 UTF-8 bytes (the Linux file-name limit). Part files are removed on every failure and at startup. Ingest discovery skips dot-folders. The original wrote multipart uploads whole from memory and overwrote existing files.
- **Ingest jobs.** `src/api/jobs.py`: one worker thread, FIFO, at most 8 waiting (429 otherwise), the last 50 jobs kept with ids, statuses and unix-ms times. A job is an incremental ingest of the one uploaded file followed by a snapshot swap; a file the ingest reports as failed is a job error.
- **Chat sessions.** `src/api/sessions.py`: an LRU of 64 sessions with a 12 h TTL; the session id comes from the client (`^[0-9a-f]{12,64}$`) and is never invented; a second message while a turn runs is 429 `busy`. Each turn's LLM calls share one 320 s budget (`llm.turn_budget`): every Ollama call's timeout is capped at the time left, and once it is spent the calls fall back to retrieval as if no LLM were running.
- **Structured sources.** A roll result carries `source: {entity_id, page}` instead of `source_url` (a link to the removed UI route); chat answer sources and entity summaries carry `book_id` (`file_slug(source_pdf)`), entity summaries `exportable`. `GET /api/entities/{id}/source?page=N` now 404s for a page that isn't one of the entity's (it fell back to the first page).
- **Library export.** Built under `RAG_TMP_DIR` and streamed from a temporary zip that is removed after the response (also when the download is dropped); one export at a time (409 `export_running`); nothing is written to `reports/` any more.
- **Environment overrides.** `src/config.py` applies `RAG_PDF_DIR`, `RAG_INDEX_DIR`, `RAG_CACHE_DIR`, `RAG_MODELS_DIR`, `RAG_REPORTS_DIR`, `RAG_TMP_DIR`, `OLLAMA_BASE_URL` (ignored by the original), `RAG_TOKEN` and `RAG_MAX_UPLOAD_MB` on top of `config.yaml`.
- **Container.** The Dockerfile has `base`, `test` and `runtime` stages; it installs from the committed lock (`uv sync --frozen`; the original re-ran `uv lock` at build time), bakes the source in, runs as uid 1000, sets the container layout (`/data/pdfs`, `/data/state/{index,reports,tmp}`, `/models`) and a health check, and starts `rag serve`. The `test` stage runs ruff and pytest without torch or CUDA. Dropped: `docker-compose.yml`, `docker-compose.gpu.yml`, `docker-compose.offline.yml`, `Makefile` and `.env.example` (they published ports 8000 and 11434 to the LAN); Loreforge's compose runs the service.
- **Docs and licence.** `README.md` rewritten for the module, `CLAUDE.md` added, `pyproject.toml` licence set to AGPL-3.0-or-later.
- **Tests.** `tests/test_api_*.py` (contract shapes against `contract/`, auth, uploads, jobs, sessions, state swaps, export), `test_config_env.py`, `test_turn_budget.py`, `test_vectors_concurrent.py`; the three tests that drove the old app's internals now go through HTTP.

R2 — review fixes:

- **Uploads write safely.** The part file is written buffered (a short write can't go unnoticed) and its size is checked against the bytes received before it is published; a full disk while writing is 507 `insufficient_storage`. Every cleanup step after a failure (closing and removing the part, the unlink and directory fsync after publishing) logs an `OSError` instead of raising it, so the queue slot is always given back and a published book always gets its job. A client that drops mid-upload is one warning line, not a 500 with a traceback.
- **Export leftovers are swept.** The export's temporary zip and work directory are named `loreforge-rag-export-*` (was `foundry-*`, too generic for a tmp dir that may be the system temp), and whatever a killed process left under that prefix in `RAG_TMP_DIR` is removed at startup.
- **Page renders stay in the library, with tests.** `_pdf_path` resolves both sides and checks `Path.is_relative_to` (a symlink loop or a NUL byte is a 404 too); `tests/test_api_pages.py` pins that a `..`, an absolute path, a sibling folder sharing the PDF dir's name prefix and a symlink pointing out are 404 on both renderers, as are an unknown book, a page past the end and a page that isn't the entity's.
- **`HEAD /health` works.** The auth middleware let it through without a token, but FastAPI adds no HEAD route of its own, so it was 405; the route now takes GET and HEAD.
