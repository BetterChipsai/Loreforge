# Service contract v1 (Loreforge ↔ speech-to-text service)

Loreforge is the only client of this service. Browsers never reach it: it listens on a private Docker network, and Loreforge shows what it returns to DMs only.

This folder is the single source of truth for that interface: this file describes every endpoint, and the `*.json` files are example answers with invented content. `tests/test_contract.py` checks that the service answers in these shapes, and Loreforge's tests read the same files, so the two sides can't drift apart.

All JSON is UTF-8 with snake_case keys. Times inside a recording and durations are whole milliseconds, moments are unix milliseconds. A client must ignore keys it doesn't know. A value is `null` only where this file says so.

Every answer, errors included, carries `X-Speech-Contract: 1`. Loreforge and this service are updated one after the other, so Loreforge uses nothing of an answer with another version. Raise it with this heading for a change that both sides must have.

## Access and errors

Every path except `/health` needs `Authorization: Bearer <MODULE_TOKEN>`. Without it, every path answers `401`, even one that doesn't exist. The service doesn't start without a token of at least 32 characters.

An error is `{"error": "<code>", "message": "<English sentence>"}`, as in `error.json`. A message never contains a path, a file name or an exception's text.

| Status | `error` | When |
|---|---|---|
| 400 | `invalid` | A malformed id, body or header, or an upload that broke off |
| 400 | `not_audio` | The upload isn't a recording this service can read |
| 401 | `unauthorized` | A missing or wrong token |
| 404 | `not_found` | An unknown recording, transcript or path |
| 405 | `method_not_allowed` | A known path with another method |
| 409 | `exists` | A recording with this id is there or being uploaded |
| 411 | `length_required` | An upload without `Content-Length` |
| 413 | `too_large` | The upload is larger than `max_upload_bytes` |
| 500 | `internal` | An unexpected failure. The service logs it |
| 507 | `insufficient_storage` | Too little free disk space for the upload: its size and 2 GiB more |

## Recordings

Loreforge chooses a recording's id: 32 lowercase hexadecimal digits. The service keeps a recording until Loreforge deletes it, and knows nothing else about it: no name, no speaker, no session.

### `PUT /api/recordings/{id}` → 201 `recording.json`
The body is the file as it is, with its `Content-Length`. The service tells the format from the content, never from a name or `Content-Type`: MP3, WAV, FLAC, AAC, Ogg (Opus, Vorbis), MP4 and M4A, or Matroska and WebM. Of a file with several audio tracks, it uses the first. Pictures are ignored.

An error found in the headers is answered before the body is read, so a client must be ready for an answer, or a reset connection, while it still sends. An upload that fails or breaks off leaves nothing behind.

- `size`: bytes.
- `media_type`: what to serve it as, such as `audio/mpeg`.
- `duration_ms`: how long it is, or null where the file doesn't say.
- `received_at`: when the upload was complete.

### `GET /api/recordings` → `recordings.json`
Every recording, oldest first, so that Loreforge can delete one it no longer knows.

### `GET /api/recordings/{id}/audio`
The file as it was uploaded, with its `media_type`. It answers `Range` requests with `206`.

### `DELETE /api/recordings/{id}` → 204
Deletes the recording and its transcript, and stops its transcription. An unknown id is `204` too.

## Transcripts

A recording has at most one transcript. The service transcribes one recording at a time, in the order they were asked for, and goes on where it was after a restart.

### `PUT /api/recordings/{id}/transcript` → 202 `transcript.queued.json`
Body: `{"language": "<code>"}`, one of `languages` in the status. Queues the transcription. If the recording has a transcript or is being transcribed, it starts over.

### `GET /api/recordings/{id}/transcript` → `transcript.running.json`, `transcript.done.json`, `transcript.failed.json`
- `status`: `queued`, `running`, `done` or `failed`.
- `language`: as asked for.
- `position_ms`: how far it has come. When it is done, this is the recording's real length.
- `error`: null unless it failed. Then one of
  - `unreadable`: the recording can't be read, or holds no sound track;
  - `gpu_memory`: the GPU hasn't enough free memory;
  - `internal`: an unexpected failure, which the service logs.
- `lines`: what was said, in order, once `status` is `done`; `[]` until then, and for a recording in which nobody speaks. A line is a sentence or a few short ones: `start_ms`, `end_ms` and `text`. Lines don't say who spoke. With one recording for each player, Loreforge knows.

### `DELETE /api/recordings/{id}/transcript` → 204
Stops the transcription and deletes the transcript. The recording stays. Without a transcript it is `204` too.

## State

### `GET /health`, `HEAD /health` (no token)
`{"status": "ok"}` as soon as the service runs.

### `GET /api/status` → `status.json`
- `ready`: whether the speech model is downloaded. Without it, a transcription fails with `internal`.
- `device`: `gpu` or `cpu`, or null until the service has looked, a few seconds after its start.
- `languages`: the languages it can be asked for.
- `max_upload_bytes`: the largest upload it takes.
- `running`: the id of the recording being transcribed, or null. `queued`: how many wait.
