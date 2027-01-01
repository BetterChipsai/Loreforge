# Sourcebooks service (the DnD RAG)

The optional Sourcebooks module of Loreforge. It answers D&D 5e questions **only** from the
DM's own PDFs — always with a `[file.pdf p.N]` citation — and refuses when something isn't
there: no SRD knowledge, no invented statblocks, no "typical" values. Lookups are verbatim
(no text generation); chat answers and suggestions use a local LLM (Ollama) that may only
rephrase or pick from retrieved spans, and everything degrades to retrieval-only without it.

It is an adapted copy of a standalone project (see `UPSTREAM.md`): a Python 3.11 FastAPI
service over SQLite FTS5 + LanceDB, bge-m3 embeddings and an optional Ollama model.

## How Loreforge uses it

```
browser ──▶ Loreforge  /api/v1/rag/*  (DMs only) ──▶ mod-sourcebooks:8000  (private network only)
                         the gateway                    this service
```

- Loreforge's DM-only gateway (`crates/server/src/rag/`, built with `--features rag`) is the
  **only** client. Browsers never talk to this service.
- **The interface is `contract/README.md`** plus the example responses next to it. They are
  the single source of truth; `tests/test_api_contract.py` checks the real app against them,
  and the Rust gateway tests and the e2e fake serve the same files.
- Every request except `GET /health` needs `Authorization: Bearer <RAG_TOKEN>`.
- **Loreforge's module manager installs it** (ADR-163): its entry is in `modules/release.json`, a
  release builds and publishes the image, and
  the manager runs the image by fixed rules: user 10001, a read-only system with a 1 GB `/tmp` in
  memory, no way out to the internet, the token in `MODULE_TOKEN`. So the service must write only
  to its volumes, and a new version must be able to use the data of the one before.

> **Never expose this service directly.** Don't publish its port, don't put it on a network
> that anything but the Loreforge server can reach. It trusts its one client with every book
> in the library and with uploads of up to 1.5 GB. `rag serve` refuses to start without a
> token of at least 32 characters.

## Configuration

`config.yaml` holds every threshold and model; `aliases.yaml` holds editable aliases
(`Aschewurm: Ash Wyrmling`). The environment overrides the paths and a few settings
on top of it (`src/config.py`):

| Variable | Overrides | Container default |
|---|---|---|
| `RAG_TOKEN`, or `MODULE_TOKEN` | the bearer token (required, 32+ characters). The module manager sets `MODULE_TOKEN`; `RAG_TOKEN` wins | — |
| `RAG_CONFIG` | which config.yaml to load | `/app/config.yaml` |
| `RAG_PDF_DIR` | `paths.pdf_dir` | `/data/pdfs` |
| `RAG_INDEX_DIR` | `paths.index_dir` (and the cache dir, unless set) | `/data/state/index` |
| `RAG_CACHE_DIR` | `paths.cache_dir` (parse/OCR cache) | `/data/state/index/cache` |
| `RAG_REPORTS_DIR` | `paths.reports_dir` (ingest reports) | `/data/state/reports` |
| `RAG_TMP_DIR` | `paths.tmp_dir` (export scratch space) | `/data/state/tmp` |
| `RAG_MODELS_DIR` | `paths.models_dir` | `/models` |
| `OLLAMA_BASE_URL` | `models.llm.base_url` | `http://ollama:11434` |
| `RAG_MAX_UPLOAD_MB` | `server.max_upload_mb` | `1536` |

Every key in `config.yaml` is read by the code; a key it does not list is ignored, so a file
written for an earlier version still loads. The language model has one switch,
`models.llm.enabled`: when it is `false` the service never contacts Ollama, and chat answers
come from retrieval alone. The checks on what the model writes are always on.

The service has no model of its own (ADR-161): Loreforge names the model and its `think` with
every chat turn, the one its DM picked for the Assistant (Inkling 2 Mini until then), so the
Assistant and Sourcebooks always use the same model. It is asked through `/api/chat` with
`num_ctx` 16384, the same as Loreforge's Assistant, so the one model they share stays loaded.
`think` is sent as Ollama's `think`: `true` lets the model think its own amount before it
answers (slower, and the thinking counts against `num_predict`, 4096, which leaves room for it),
a level such as `low` thinks less, `false` keeps a model that always thinks to its shortest
plan, and `null` sends nothing. On the command line, `rag ask --llm --model <name>` names it.

**PyTorch and NVIDIA's libraries are not in the image,** because their licences don't allow them in a
published image with AGPL code. `scripts/fetch_models.py` downloads them with the models, in the
versions and with the hashes of `uv.lock`, into `/models/python/<hash>` (`src/gpu_packages.py`,
about 5 GB). Without them the service starts, but can't read or search books. If you keep the models
in a folder of your own, it must allow programs to run from it (no `noexec` mount).

The image also sets `HF_HUB_OFFLINE=1`, `TRANSFORMERS_OFFLINE=1`, `HF_HOME=/models/hf`,
`TORCH_HOME=/models/torch`, and keeps the Triton/Inductor kernel caches under
`/data/state/.triton` and `/data/state/.inductor`.

## Container layout

| Path | What | Volume |
|---|---|---|
| `/data/pdfs` | the library (subfolders allowed; `.incoming/` holds uploads in flight, `.failed/` books whose ingest failed; dot-folders are never indexed) | yes |
| `/data/state/index` | `rag.sqlite3`, `cache/` (parse cache), `lancedb/` (vectors) | yes |
| `/data/state/reports` | `needs_review.md`, `duplicates.md`, `tables.md` | yes |
| `/data/state/tmp` | temporary export files | yes |
| `/models` | `bge-m3/`, `bge-reranker-v2-m3/`, `docling/`, `hf/` | yes |
| `/app` | source, `config.yaml`, `aliases.yaml` (read-only, baked into the image) | no |

The process runs as uid/gid 10001; the volumes must be owned by it. Temporary files and caches
go to `/data/state/tmp` and `/data/state/.cache`, since `/tmp` is small. Models are fetched once,
with network, by `scripts/fetch_models.py` — **the only step that ever needs the network**
(it refuses to run unless `ALLOW_NETWORK=1`); afterwards everything runs airgapped.

## Running it

Installed from **Game master → Modules**, the service is the container `<project>-mod-sourcebooks`
(`<project>` is the compose project, `loreforge` in the examples). CLI commands run inside it:

```bash
docker exec loreforge-mod-sourcebooks rag stats
docker exec loreforge-mod-sourcebooks rag ingest                 # new/changed PDFs only
docker exec loreforge-mod-sourcebooks rag ingest --prune         # drop deleted PDFs
docker exec loreforge-mod-sourcebooks rag ingest --rebuild       # clean slate (keeps the parse cache)
docker exec loreforge-mod-sourcebooks rag ask "ash wyrmling"
docker exec loreforge-mod-sourcebooks rag chat "how does exhaustion work?"
docker exec loreforge-mod-sourcebooks rag eval
```

Every command takes `--json`. An upload through Loreforge (`PUT /api/books/{name}`) is ingested
incrementally by the service's own worker and searchable as soon as its job is `done`; a
`rag ingest` from the CLI is picked up by the running service within a few seconds (it checks
the index for another process's writes every 5 s). Don't run one while the service's own jobs
are ingesting (`GET /api/jobs`): two processes would write the index at once.

Jobs live in memory. At startup the service therefore queues an ingest job for every PDF in the
library that the index doesn't know (an upload whose job a restart lost, or a file copied in by
hand), at most four waiting at a time so uploads keep room in the queue; a suppressed duplicate
is known to the index and isn't re-queued. A book whose ingest fails is moved to
`/data/pdfs/.failed/<job id>/`, so its name can be uploaded again; the job's `error` says what
failed. Delete it there, or repair it and upload it again.

### Running it by hand

Loreforge can use a service that you run yourself instead of the one the manager installs. Put this
in `docker-compose.override.yml` next to Loreforge's `docker-compose.yml`:

```yaml
services:
  loreforge:
    networks: [default, modman, rag]
  rag:
    build: ./modules/dnd-rag
    image: my-rag
    restart: unless-stopped
    environment:
      RAG_TOKEN: ${RAG_TOKEN}
      RAG_MAX_UPLOAD_MB: ${RAG_MAX_UPLOAD_MB:-1536}
    volumes:
      - my-rag-pdfs:/data/pdfs
      - my-rag-state:/data/state
      - my-rag-models:/models
    networks: [rag]
    # gpus: all        # with an NVIDIA GPU, here and for ollama
  ollama:
    image: ollama/ollama:0.40.22
    restart: unless-stopped
    environment:
      OLLAMA_FLASH_ATTENTION: "1"
      OLLAMA_KV_CACHE_TYPE: q8_0
    volumes:
      - my-rag-ollama:/root/.ollama
    networks: [rag]
networks:
  rag:
    internal: true
volumes:
  my-rag-pdfs:
  my-rag-state:
  my-rag-models:
  my-rag-ollama:
```

1. In `.env`, set `RAG_URL=http://rag:8000` and `RAG_TOKEN` to 64 random hex characters
   (`openssl rand -hex 32`). `OLLAMA_URL=http://ollama:11434` lets the Assistant use this model
   server too.
2. Build the service and download the models and PyTorch, in temporary containers because the
   services have no internet. The language model is the one picked on the Assistant's card, Inkling
   2 Mini by default:

   ```sh
   docker compose build rag
   docker run --rm -e ALLOW_NETWORK=1 -e HF_HUB_OFFLINE=0 -e TRANSFORMERS_OFFLINE=0 \
     -v loreforge_my-rag-models:/models my-rag python -m scripts.fetch_models
   docker run -d --name rag-pull -v loreforge_my-rag-ollama:/root/.ollama ollama/ollama:0.40.22
   docker exec rag-pull ollama pull inkling-2-mini:26b-a5b
   docker rm -f rag-pull
   ```

3. Start it with `docker compose up -d`. After an update of Loreforge, build it again from the same
   release (`git pull`, then `docker compose up -d --build`): both must speak the same version of
   the contract.

For local development without Docker: `RAG_TOKEN=… rag serve --host 127.0.0.1`, or
`rag serve --insecure-no-auth --host 127.0.0.1` (loopback only, never anywhere else).

## Tests

Tests never need models, a GPU, the network, Ollama or real books: they build a small
invented index (`tests/_library.py`, `tests/_api.py`) with a bag-of-words fake embedder and
draw tiny PDFs with PyMuPDF.

```bash
# locally, from modules/dnd-rag (a uv venv synced with --group dev; torch is not needed)
ruff check src tests
pytest -q

# in Linux, offline, exactly as CI would
docker build --target test -t loreforge-rag:test modules/dnd-rag
docker run --rm --network none loreforge-rag:test
```

The default (`runtime`) target is the service image. `cargo xtask rag-ci --full` builds it and starts
it under the module manager's rules, with PyTorch downloaded; so does a pull request that changes
this folder (`module-images-trial.yml`). Neither target has PyTorch in it.

## How it works

```
PDF ─▶ hybrid parse (PyMuPDF text layer; OCR or the granite VLM for image-only pages)
    ─▶ statblock-aware segmentation ─▶ Entity (verbatim raw_span + parsed fields + provenance)
    ─▶ SQLite (facets + FTS5/BM25) + LanceDB (bge-m3 name, body and page-passage vectors)

lookup ─▶ exact ▸ alias ▸ fuzzy + phonetic ▸ semantic ▸ disambiguation ─▶ verbatim answer,
          did-you-mean, field probe, faceted list or refusal (+ citation). Never the LLM.
chat   ─▶ a roll on a roll table (verbatim row, no LLM) | a grounded, per-claim-cited answer
          from page passages | suggestions picked from a closed candidate pool
```

- Ingest is incremental (sha256-keyed); duplicate layout editions of a book are suppressed
  (`reports/duplicates.md`); a book that fails is rolled back and retried by the next ingest.
- The server answers from a snapshot of the index (its SQLite and vector reads are live; the
  book map and the resolver's name tables are cached), swapped atomically after each ingest
  and whenever another process wrote the index. Each chat turn's LLM calls share one 320 s
  budget.
- Design rationale and thresholds: `docs/DECISIONS.md` (from the original project).

Licence: AGPL-3.0-or-later, like the rest of Loreforge (see `UPSTREAM.md`).
