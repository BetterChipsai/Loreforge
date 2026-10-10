# Service contract v1 (Loreforge gateway ↔ RAG service)

Loreforge's gateway (`crates/server/src/rag/`, built with `--features rag`) is the only client of this service. Browsers never reach it: it listens on the internal compose network only, and Loreforge publishes its data to DMs through `/api/v1/rag/*`.

This folder is the single source of truth for that interface.
- `README.md` (this file) describes every endpoint.
- The `*.json`, `*.png` and `*.zip` files are canonical example responses. They contain invented content only, never text from a real book.

Three test suites use the same fixtures, so the three sides can't drift apart:
- `tests/test_api_contract.py` checks that the real app answers with these shapes. Every key in a fixture must be present with the same JSON type; `null` in a fixture means "may be null".
- `crates/server/tests/rag.rs` serves the fixtures from a fake upstream.
- `web/e2e-rag/fake-rag.mjs` serves them for the end-to-end tests.

All JSON is UTF-8 with snake_case keys. Unknown keys must be ignored by the client, so the service can add fields without breaking it.

## Authentication

Every path except `GET /health` requires `Authorization: Bearer <RAG_TOKEN>`. The token is compared in constant time. A missing or wrong token gets `401 {"error":"unauthorized","message":"…"}`. The service refuses to start without a token of at least 32 characters.

## Errors

Errors are `{"error": "<code>", "message": "<English sentence>"}`, as in `error.json`.

| Status | `error` | When |
|---|---|---|
| 400 | `invalid` | A malformed parameter or body (bad id format, empty message, bad file name, missing Content-Length, not a PDF) |
| 401 | `unauthorized` | Missing or wrong bearer token |
| 404 | `not_found` | Unknown entity, book, page, job or path |
| 404 | `not_exportable` | The entity's kind has no Foundry mapping |
| 409 | `exists` | A book with that file name is already in the library |
| 409 | `export_running` | Another whole-library export is in progress |
| 413 | `too_large` | The upload exceeds `RAG_MAX_UPLOAD_MB` |
| 429 | `busy` | This chat session is already answering, or the ingest queue is full |
| 503 | `unavailable` | The index isn't loaded yet (startup) |
| 507 | `insufficient_storage` | Not enough free disk space for the upload (size + 2 GiB margin) |

## Identifiers

- **Entity id:** `^[a-z0-9][a-z0-9-]{0,199}$`, for example `example-bestiary-1a2b3c4d-creature-ash-wyrmling-p12`.
- **Book id:** the same pattern. It is `src.ingest.ids.file_slug(source_pdf)`: a slug of the relative path plus 8 hex digits of its SHA-1.
- **Session id:** `^[0-9a-f]{12,64}$`. The gateway derives it per DM and conversation; the service never invents one.
- **Job id:** `^[0-9a-f]{12,32}$`.
- **Page:** a 1-based integer.

## Endpoints

### `GET /health` (no token)
`{"status":"ok"}`.

### `GET /api/status` → `status.json`
- `ready`: whether the index is loaded. While it's `false`, the endpoints that need the index return 503 `unavailable`.
- `llm.available`: whether Ollama answered within 2 s, cached for 30 s.
- `ingest.running`: the running job's id, or `null`.
- `stats`: `null` while not ready.

### `GET /api/ask?q=<1–200 chars>&pick=<1–10>`
The lookup. It never calls the LLM. Fixtures:
- `lookup.statblock.json`
- `lookup.disambiguation.json`
- `lookup.not_found.json`
- `lookup.field.json`

`kind` is one of `statblock | field | faceted | disambiguation | not_found`.

`entity` is the matched entity's summary, or `null`. Its fields:
- `id`, `name`, `kind`, `cr` (number or null), `provenance` (`digital | ocr_derived`), `needs_review`, `pages`, `source_pdf`
- `book_id`
- `exportable`: whether `GET /api/entities/{id}/foundry` would succeed

`candidates` have `id, name, cr, citation, score, stage`. `data` is free-form and may be ignored.

### `GET /api/entities/{id}` → `entity.json`
`{"entity": <summary as above>, "text": <the verbatim rendered statblock or entry>, "citation": "[book.pdf p.N]"}`. Unknown id: 404.

### `GET /api/entities/{id}/source[?page=N]` → `image/png` (`page.png`)
- Without `page`: the crop of the entity's region on its first page.
- With `page`, which must be one of the entity's pages: that whole page.
- Any other page: 404.

### `GET /api/books/{book_id}/pages/{page}` → `image/png`
A whole page of a book. The book is looked up in the index's `files` table, never as a path. Unknown book or page out of range: 404.

### `GET /api/entities/{id}/foundry` → `application/json` (`foundry.entity.json`)
The Foundry VTT dnd5e document. Unknown id: 404 `not_found`. Kind without a Foundry mapping: 404 `not_exportable`.

### `GET /api/foundry/library.zip` → `application/zip` (`foundry-library.zip`)
One JSON per book. Built in a temporary directory, then streamed from a temporary file, which is deleted afterwards. Only one export runs at a time; a second gets 409 `export_running`.

### `POST /api/chat`
Body: `{"session_id": "<hex>", "message": "<1–2000 chars>"}`. The answer is a turn, discriminated by `mode`:
- `chat.answer.json`: `mode: "answer"`, `kind: answer | not_found`, `text`, `sources[]`.
  - Each source has `citation`, `source_pdf`, `book_id`, `page` (number or null).
  - `text` contains citation markers like `[Example Bestiary.pdf p.12]` or `[Example Bestiary.pdf p.12–13, 15]`.
- `chat.suggestion.json`: `mode: "suggestion"`, `kind: suggestion | not_found`, `reply`, `query_used`, `suggestions[]` and `roll` (a roll object or null).
  - Each suggestion has `id, name, kind, cr, citation, reason, summary, needs_review`.
- `chat.roll.json` (a hit) and `chat.roll_clarify.json` (a question back): `mode: "roll"`.
  - `outcome` is one of `hit | unreliable_text | missing | ambiguous | refused | clarify | not_found | not_rolled`.
  - `table` is `{id, name, citation}` or null.
  - `source` is `{"entity_id", "page"}` or null. It replaces the original's `source_url`: the client builds its own URL.
  - The other fields are `message, lead, dice, dice_source, value, value_source, status, caveat, rows[], options[], excluded[], alternatives[]`.

The session's history is kept server-side: an LRU of 64 sessions with a 12 h TTL. A second message for a session that is still answering gets 429 `busy`. A turn's LLM calls share one 320 s budget.

### `DELETE /api/chat/sessions/{session_id}` → 204
Forgets the session. Idempotent.

### `POST /api/books/preflight`
Body: `{"name": "<file name>", "size": <bytes>}`. Returns 204 if an upload would currently be accepted, otherwise one of:
- 400 `invalid`
- 409 `exists`
- 413 `too_large`
- 429 `busy` (queue full)
- 507 `insufficient_storage`

File names:
- 1–180 characters ending in `.pdf` (any case);
- no `/`, `\`, NUL, control characters or any of `<>:"|?*`;
- no leading `.` or space, no trailing space or dot before the extension, no `..`;
- not a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with any extension).

### `PUT /api/books/{name}` → 202 `job.queued.json`
- The raw PDF bytes are the body (`Content-Type: application/pdf`, `Content-Length` required). The name is percent-encoded in the path.
- The body streams to `<pdf dir>/.incoming/<uuid>.part` and must start with `%PDF-`. It is fsynced, then published under its name without ever overwriting a file.
- Then an ingest job is queued.
- The same errors as the preflight apply, plus 413 if the body turns out longer than its Content-Length or the limit.

### `GET /api/jobs` → `jobs.json`; `GET /api/jobs/{id}` → `job.done.json`
- A job is `{id, status: queued | running | done | error, files[], entities (number or null), error (string or null), created_at, finished_at}`.
- Times are unix milliseconds; `finished_at` is null until the job ends.
- The last 50 jobs are kept, newest first. A single worker runs them one at a time, with at most 8 waiting.
