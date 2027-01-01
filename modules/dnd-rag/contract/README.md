# Service contract v2 (Loreforge gateway ↔ RAG service)

Loreforge's gateway (`crates/server/src/rag/`, built with `--features rag`) is the only client of this service. Browsers never reach it: it listens on an internal Docker network only, and Loreforge publishes its data to DMs through `/api/v1/rag/*`.

This folder is the single source of truth for that interface.
- `README.md` (this file) describes every endpoint.
- The `*.json`, `*.png` and `*.zip` files are canonical example responses. They contain invented content only, never text from a real book.

Three test suites use the same fixtures, so the three sides can't drift apart:
- `tests/test_api_contract.py` checks that the real app answers with these shapes (see "Fixtures" below).
- `crates/server/tests/rag.rs` serves the fixtures from a fake upstream.
- `web/e2e-rag/fake-rag.mjs` serves them for the end-to-end tests.

### Versions
Every answer, errors included, carries the contract's version as `X-Sourcebooks-Contract: 2` (`src/api/contract.py`). Loreforge and this service are updated one after the other: while the version isn't the one the gateway speaks, it uses nothing of the answer and Sourcebooks pauses. An answer without the header counts as version 2. Bump it with this file's heading and `rag::CONTRACT_VERSION` for a change both sides must have.

All JSON is UTF-8 with snake_case keys. Unknown keys must be ignored by the client, so the service can add fields without breaking it.

### Fixtures
- Every key in a fixture is present in the real answer, with the same JSON type (integers and decimals are both "number").
- A value may be `null` only where this README says "or null". `NULLABLE` in `tests/test_api_contract.py` lists exactly those paths per fixture, with the type a non-null value has, and the test fails if a fixture holds `null` anywhere else. Nothing else is ever null; an empty value is `""` or `[]`.
- Every element of a list has the shape of the fixture list's first element. Where a fixture's list is empty, the element shape comes from a sibling fixture (a roll's `rows`, `options`, `excluded`, `alternatives`; a lookup's `candidates`).
- A lookup's `data` and a Foundry document's `flags` are free-form.

## Authentication

Every path except `GET /health` and `HEAD /health` requires `Authorization: Bearer <RAG_TOKEN>`. The token is compared in constant time. A missing or wrong token gets `401 {"error":"unauthorized","message":"…"}` with a `WWW-Authenticate: Bearer` header, before any routing (an unknown path without a token is a 401 too). The service refuses to start without a token of at least 32 characters.

## Errors

Errors are `{"error": "<code>", "message": "<English sentence>"}`, as in `error.json`.

| Status | `error` | When |
|---|---|---|
| 400 | `invalid` | A malformed parameter or body (bad id format, empty message, bad file name, missing Content-Length, not a PDF, an upload the client broke off) |
| 401 | `unauthorized` | Missing or wrong bearer token |
| 404 | `not_found` | Unknown entity, book, page, job or path |
| 404 | `not_exportable` | The entity's kind has no Foundry mapping |
| 405 | `method_not_allowed` | A known path with the wrong method; the `Allow` header lists the right ones |
| 409 | `exists` | A book with that file name is already in the library |
| 409 | `export_running` | Another whole-library export is in progress |
| 413 | `too_large` | The upload exceeds `RAG_MAX_UPLOAD_MB` |
| 429 | `busy` | This chat session is already answering, or the ingest queue is full |
| 500 | `internal` | An unexpected failure. The service logs it; the message is always the same generic sentence |
| 503 | `unavailable` | The index isn't loaded yet (startup) |
| 507 | `insufficient_storage` | Not enough free disk space for the upload (size + 2 GiB margin), or the disk filled up while it was written |

A message never contains a path, an exception's text or anything else from inside the service.

## Identifiers

- **Entity id:** `^[a-z0-9][a-z0-9-]{0,199}$`, for example `example-bestiary-1a2b3c4d-creature-ash-wyrmling-p12`.
- **Book id:** the same pattern. It is `src.ingest.ids.file_slug(source_pdf)`: a slug of the relative path plus 8 hex digits of its SHA-1.
- **Session id:** `^[0-9a-f]{12,64}$`. The gateway derives it per DM and conversation; the service never invents one.
- **Job id:** `^[0-9a-f]{12,32}$`.
- **Page:** a 1-based integer.

## Endpoints

### `GET /health`, `HEAD /health` (no token)
`{"status":"ok"}` (HEAD: the same status, no body). It answers as soon as the process runs, before the index is loaded; readiness is `/api/status`.

### `GET /api/status[?model=<name>]` → `status.json`
- `ready`: whether the index is loaded. While it's `false`, the endpoints that need the index return 503 `unavailable`.
- `llm.available`: whether Ollama answered within 2 s, cached for 30 s.
- `llm.model_ready`: whether Ollama has the model named in `model` downloaded (a name without a tag is `:latest`), or null when no model was named or Ollama didn't answer. The service has no model of its own (ADR-161): `model` is the one the gateway names in `POST /api/chat`. A `model` that isn't an Ollama name (`^[A-Za-z0-9][A-Za-z0-9._:/+-]{0,199}$`) is 400 `invalid`.
- `ingest.running`: the running job's id, or null. `ingest.queued`: how many jobs wait.
- `stats` (an object, or null while not ready).

### `GET /api/ask?q=<1–200 chars>&pick=<1–10>`
The lookup. It never calls the LLM. Fixtures:
- `lookup.statblock.json`
- `lookup.disambiguation.json`
- `lookup.not_found.json`
- `lookup.field.json`

`kind` is one of `statblock | field | faceted | disambiguation | not_found`. `query`, `stage` and `text` are strings; `citation` (string or null) is the answer's citation, and `resolved_from` (string or null) the name in the query that was resolved to the entity (a typo or variant auto-resolved, or a `pick`), null otherwise.

`entity` is the matched entity's summary, or null. Its fields:
- `id`, `name`, `kind`, `cr` (number or null), `provenance` (`digital | ocr_derived`), `needs_review`, `pages`, `source_pdf`
- `book_id`
- `exportable`: whether `GET /api/entities/{id}/foundry` would succeed

`candidates` have `id, name, cr` (number or null)`, citation, score, stage`. `data` is free-form and may be ignored.

### `GET /api/entities/{id}` → `entity.json`
`{"entity": <summary as above>, "text": <the verbatim rendered statblock or entry>, "citation": "[book.pdf p.N]"}`. Unknown id: 404.

### `GET /api/entities/{id}/source[?page=N]` → `image/png` (`page.png`)
- Without `page`: the crop of the entity's region on its first page.
- With `page`, which must be one of the entity's pages: that whole page.
- Any other page: 404.

### `GET /api/books/{book_id}/pages/{page}` → `image/png`
A whole page of a book. The book is looked up in the index's `files` table, never as a path. Unknown book or page out of range: 404. So is a book whose PDF is gone from disk or would lie outside the library (both renderers open only files inside the PDF dir). A book added by a CLI `rag ingest` while the service runs is found within about 5 s.

### `GET /api/entities/{id}/foundry` → `application/json` (`foundry.entity.json`)
The Foundry VTT dnd5e document. Unknown id: 404 `not_found`. Kind without a Foundry mapping: 404 `not_exportable`.

### `GET /api/foundry/library.zip` → `application/zip` (`foundry-library.zip`)
One JSON per book. Built in a temporary directory, then streamed from a temporary file, which is deleted afterwards. Only one export runs at a time; a second gets 409 `export_running`.

### `POST /api/chat`
Body: `{"session_id": "<hex>", "message": "<1–2000 chars>", "llm": {"model": "<name>", "think": <think>}}`. `llm` is required: the service has no model of its own, and every call to the language model in this turn asks for `llm.model` (an Ollama name as for `/api/status`), sending `think` as Ollama's `think` (`true`, `false`, a level such as `low`, or `null` to send nothing). The gateway sends the model its DM picked for the Assistant, so both use the same one (ADR-161). The answer is a turn, discriminated by `mode`:
- `chat.answer.json`: `mode: "answer"`, `kind: answer | not_found`, `text`, `sources[]`.
  - Each source has `citation`, `source_pdf`, `book_id`, `page` (number or null).
  - `text` contains citation markers like `[Example Bestiary.pdf p.12]` or `[Example Bestiary.pdf p.12–13, 15]`.
- `chat.suggestion.json`: `mode: "suggestion"`, `kind: suggestion | not_found`, `reply`, `query_used`, `suggestions[]` and `roll` (a roll object as below, or null).
  - Each suggestion has `id, name, kind, cr` (number or null)`, citation, reason, summary, needs_review`.
- `chat.roll.json` (a hit) and `chat.roll_clarify.json` (a question back): `mode: "roll"`.
  - `outcome` is one of `hit | unreliable_text | missing | ambiguous | refused | clarify | not_found | not_rolled`.
  - `table` is `{id, name, citation}` or null.
  - `source` is `{"entity_id", "page"}` or null. It replaces the original's `source_url`: the client builds its own URL.
  - `value` is the number rolled or looked up, or null when nothing was rolled.
  - `rows[]` are `{lo, hi, key, text, page, match}`; `page` is a number, or null when the row's page can't be told.
  - `options[]` are `{id, name, citation, die, preview, rollable, note}`; `die` is a string, or null for a table without a die.
  - `excluded[]` are `{id, name, citation, why}`; `alternatives[]` are `{card, id, name, citation, say}`.
  - The other fields are strings: `message, lead, dice, dice_source, value_source, status, caveat`.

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
- 1–180 characters ending in `.pdf` (any case), and at most 255 bytes in UTF-8 (the Linux file-name limit: 180 characters of a non-Latin script can exceed it);
- no `/`, `\`, NUL, control characters or any of `<>:"|?*`;
- no leading `.` or space, no trailing space or dot before the extension, no `..`;
- not a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with any extension).

Names are compared with the library case-insensitively: `book.pdf` exists when `Book.PDF` does.

### `PUT /api/books/{name}` → 202 `job.queued.json`
- The raw PDF bytes are the body (`Content-Type: application/pdf`, `Content-Length` required). The name is percent-encoded in the path.
- The checks of the preflight run first, on the headers alone, and the queue slot is reserved before any byte is read.
- The body streams to `<pdf dir>/.incoming/<uuid>.part` and must start with `%PDF-`. It is fsynced, checked to hold every byte received, then published under its name without ever overwriting a file.
- Then an ingest job is queued. The 202 carries `Location: /api/jobs/{id}`.
- The same errors as the preflight apply, plus 400 if the body doesn't start with `%PDF-` or ends short of its Content-Length, 413 if it turns out longer than its Content-Length or the limit, and 507 if the disk fills up while it is written.
- **Early errors.** The service answers an error as soon as it knows it: from the headers (before reading any of the body), from the first bytes (not a PDF) or from the running count (longer than declared). It stores nothing more of the body. The HTTP server (uvicorn) then normally reads and discards the rest on the same connection, but the connection may also be reset (by the server shutting down, a proxy, or the client library itself on an early response). So a client must be ready to read the response while it is still sending, must expect its write to fail or the connection to reset after an error, and should run the preflight first. A reset is a failed upload: nothing was published unless `GET /api/jobs` lists a job for the name (a reset after the last byte can't be told apart otherwise).
- A client that breaks off mid-upload leaves nothing behind: the part file is removed and the queue slot given back.

### `GET /api/jobs` → `jobs.json`; `GET /api/jobs/{id}` → `job.done.json`
- A job is `{id, status: queued | running | done | error, files[], entities (number or null), error (string or null), created_at, finished_at (number or null), duplicate_of (string or null)}`.
- `files` holds the book's path relative to the library (for an upload, its name).
- Times are unix milliseconds; `finished_at` is null until the job ends. `entities` is null until the job is `done`.
- `duplicate_of` is the relative path of the book this upload duplicates, when the duplicate check suppressed it (a layout edition or a byte-identical copy of a book already in the library): the job is `done` with `entities: 0`, and the book isn't searchable on its own. Otherwise null.
- `error` is null unless the job failed. Then it is one of these fixed sentences, never an exception's text:
  - `The PDF could not be opened.` (not a PDF the parser can open)
  - `The PDF could not be read.` (it opened, but parsing it failed)
  - `Indexing the book failed.` (storing, embedding or indexing it failed)
  - `The PDF is no longer in the library.`
  - `The book was ingested, but reloading the index failed.` (it becomes searchable once the index reloads)
  - `The ingest failed unexpectedly.`

  When the failed book isn't in the index, the service moves it out of the library (to `<pdf dir>/.failed/<job id>/`), so its name is free for a new upload, and the sentence is followed by `It was moved out of the library, so it can be uploaded again.`
- The last 50 jobs are kept, newest first. A single worker runs them one at a time, with at most 8 waiting.
- Jobs live in memory; a restart forgets them. At startup the service queues a job for every PDF in the library that the index doesn't know (an upload whose job the restart lost), at most 4 waiting at a time so uploads keep room. These are ordinary jobs in the list.
