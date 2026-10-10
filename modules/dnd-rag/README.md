# D&D 5e Homebrew RAG (offline)

Fully offline, self-hostable retrieval for your D&D 5e homebrew PDFs. Drop PDFs into
`data/pdfs/`, ingest, then ask in natural language (English or German). It answers
**only** from your library — always with a `[file.pdf p.N]` citation — and refuses when
something isn't there. No SRD knowledge, no invented statblocks, no "typical" values.

Linux-only, Docker-first. CPU always works; an NVIDIA GPU is optional and speeds up the
VLM parser and embeddings.

## Principles

- **Verbatim-first.** The default path does **no** text generation — it returns the
  extracted statblock verbatim from the PDF's text layer, with its source. An optional
  guarded LLM (`--llm`) is off by default.
- **Zero hallucination.** Every factual token traces to an extracted span. Not in the
  corpus → *"not in your library."* A field that isn't listed → *"The statblock lists no
  swim speed"* — never `30 ft.`
- **PyMuPDF-primary + VLM for images.** The Phase-1 bake-off showed Docling's layout model
  *fragments* stat boxes (splitting `Armor Class` from `16`), so PyMuPDF is the primary
  text/verbatim source and the fidelity reference; the granite VLM (or OCR) reads
  image-only pages, and every VLM number is verified against the PyMuPDF layer before it is
  trusted. See `docs/DECISIONS.md`.

## Quickstart (five minutes)

```bash
cp .env.example .env            # set HOST_UID/HOST_GID to your user (id -u / id -g)
make build                      # build the Linux image
make fetch-models               # download weights ONCE (needs network, ~8 GB)
# put your PDFs in data/pdfs/  (or move existing ./data/*.pdf there)
make ingest                     # parse + index everything (incremental, sha256-keyed)
make llm                        # optional: local LLM (Ollama on GPU) for synthesized chat answers
make serve                      # web UI at http://localhost:8000
```

Everything after `make fetch-models` runs airgapped (`HF_HUB_OFFLINE=1`,
`TRANSFORMERS_OFFLINE=1`). Prove it: `make eval-offline` runs the eval suite with
`network_mode: none` and it still passes.

GPU: `make up-gpu` (needs the NVIDIA Container Toolkit). CPU-only works out of the box. The
GPU matters most for ingestion — embedding every page on CPU takes hours, on GPU minutes
(`make rebuild-gpu`). Laptop NPUs aren't usable: Docker/WSL2 passes through NVIDIA GPUs only,
and Ollama has no NPU backend.

## Expanding the library (the provided PDFs are only a subset)

Everything is **incremental** — adding PDFs only processes the new files (keyed on sha256);
nothing rebuilds the whole corpus, and no thresholds are fitted to it.

- **Web UI:** click **+ Add PDF**, pick one or more files — they upload, index in the
  background, and become searchable without a restart.
- **Drop-in:** copy PDFs into `data/pdfs/` (**subfolders are scanned recursively**) and run
  `docker compose run --rm app rag ingest` (or leave `rag ingest --watch` running to
  auto-index new/changed/removed files). A file's citation shows its subfolder path.
- **Duplicate variants** (the same book as Spread / Digital-A / (300ppi) / Compressed /
  Printer Friendly / a browser's "(1)" copy…) are detected by filename stem + content overlap
  (shared entity names, or — for rules books and forms with few entities — shared page text);
  byte-identical files are caught whatever their names. One canonical (most entities) is indexed
  and the rest skipped — listed in `reports/duplicates.md`. Toggle with `ingest.dedupe_variants`.
- **Remove:** delete a PDF and `rag ingest --prune` drops its entries.
- **Full rebuild:** `rag ingest --rebuild` (`make rebuild` / `make rebuild-gpu`) wipes the derived
  index and re-ingests every PDF from the parse cache — no re-parse or re-OCR. Use it after a
  segmentation/indexing upgrade so existing books pick up new features (tables, passages).
  `rag ingest --resegment` (`make resegment` / `make resegment-gpu`) is the fast variant for
  segmentation-only changes: it rebuilds entities and keeps the ~52k page-passage embeddings. A book that fails to ingest is
  rolled back, reported, and retried by the next plain `rag ingest` — it never aborts the run.
  Vector tables are compacted after every ingest, so incremental adds never pile up fragments.
- **Upgrade one file:** `rag ingest --file "Scanned.pdf" --parser docling_vlm` re-reads a
  single scanned book with the VLM without touching the rest.
- `rag calibrate` prints the score distribution vs the confidence thresholds (a read-only
  hand-tuning aid — it never changes config).

## CLI

```bash
docker compose run --rm app rag ask "I want an Apple Dragon"
docker compose run --rm app rag ask "aple dragn"                 # typo -> resolves, states it
docker compose run --rm app rag ask "Apfeldrache"               # cross-lingual (DE -> EN)
docker compose run --rm app rag ask "I want a Wood Dragon"      # not present -> did-you-mean
docker compose run --rm app rag ask "Tarrasque"                 # out of corpus -> not found
docker compose run --rm app rag ask "What is the Aconite Dragon's swim speed?"  # -> not listed
docker compose run --rm app rag ask "CR 5-8 dragons"            # faceted filter
docker compose run --rm app rag ask "Aconite Dragon" --show-source   # + PNG crop of the page
docker compose run --rm app rag show <entity-id>               # verbatim (or --raw / --json)
docker compose run --rm app rag export <entity-id> --format foundry-dnd5e  # one creature/spell/item
docker compose run --rm app rag export-all --format foundry-dnd5e          # whole library, one JSON per book
docker compose run --rm app rag chat "how does this book's exhaustion rule work?"  # cited Q&A from book text
docker compose run --rm app rag chat "what's the Dread Baron's AC?"        # answered from the NPC's statblock
docker compose run --rm app rag suggest "a fairy-like dragon"              # grounded ideas from your library
docker compose run --rm app rag suggest "magic items for a rogue" --kind item
docker compose run --rm app rag ingest --rebuild                    # clean-slate index rebuild (keeps parse cache)
docker compose run --rm app rag stats
docker compose run --rm app rag eval                            # metrics
```

Every command supports `--json` for scripting.

## How it works

```
PDF ─▶ hybrid parse (PyMuPDF text; VLM/OCR for image-only pages)
    ─▶ statblock-aware segmentation ─▶ Entity (verbatim raw_span + parsed fields + provenance)
    ─▶ SQLite (facets + FTS5/BM25) + LanceDB (bge-m3 name & body vectors)

query ─▶ matching cascade: exact ▸ alias ▸ fuzzy+phonetic ▸ semantic ▸ disambiguation
      ─▶ confidence policy (auto ≥0.85 & margin ≥0.10; <0.45 not-found)
      ─▶ verbatim answer / did-you-mean / refusal / field probe / faceted list  (+ citation)
```

- **Parsers** (`src/ingest/`): `pymupdf` (reference), `docling` + `docling_vlm` (granite),
  `ocr` (Tesseract eng+deu), `marker` (optional). Pluggable per-file in `config.yaml`;
  output cached on `(sha256, parser, version)`.
- **Fidelity gate**: numbers + proper nouns from any VLM/Docling parse must appear in the
  PyMuPDF text layer; numeric statblock-field divergence is an error.
- **Retrieval**: BM25 + dense fused with RRF, optional `bge-reranker-v2-m3` (flag).
- **Answer**: verbatim renderer, missing-field logic, `--show-source` crop, optional guarded
  LLM with a post-generation validator that drops any sentence not backed by the spans.

## Chat — grounded Q&A + suggestions

The **Ask & suggest** tab (or `rag chat "…"`) is one unified assistant that auto-detects intent:

- **Questions** → a **cited answer from the full text of your books**: *"how does this book's
  exhaustion rule work?"*, *"what's the Aconite Dragon's AC?"*, *"who is the Dread Baron?"*. It
  retrieves page-text passages (a passage index over every page) plus the relevant statblock, and
  the LLM answers **only** from them, citing each `[book.pdf p.N]`. If **two books cover the same
  rule, both are shown, each referenced** — no official/homebrew split needed. An NPC printed in
  several versions (CR 7 / 10 / 13) is answered per version. Every sentence must be **supported by
  the passage it cites** (most of its words and every number are in that passage): one cited to
  the wrong book is re-cited to the passage that does support it, anything else unsupported is
  dropped, and books the answer didn't use are still listed under **Also in your library**.
  Nothing relevant → *"not in your library."* With the LLM off it returns the **top passages
  verbatim, cited**.
- **Suggestions** → *"a fairy-like dragon"*, *"magic items for a rogue"*, *"a spooky swamp boss"* —
  **which entries in your library fit**, each cited. A request with several parts (*"a fey
  dragon"*, *"an undead giant"*) ranks entries that match every part first, each labelled with the
  evidence, and says so honestly when none do. Multi-turn: follow up with *"something tougher"*
  or *"give me others"* and it re-searches, skipping what it already showed.
- **Rolls** → *"give me a random tavern rumor"* then *"roll it"*, *"roll on the dockyard rumours
  table"*, or *"I rolled a 42 on …"*: rolls the table's own die and returns the **verbatim row**,
  cited to its page. A row the extraction lost is reported as missing — never replaced by a
  neighbour — and a table that can't be rolled reliably is shown instead of rolled. No LLM involved.

Suggestions **cannot invent** either. Every turn retrieves a *closed* candidate set from your
PDFs (hybrid search → facet filter → a relevance floor), and the LLM only **picks from that set**
and writes a one-line "why it fits" — it never names an entity that wasn't retrieved. Names, stats
and citations are rendered from your data; the reason is run through the same validator as the
verbatim path, so it can't assert a number or name absent from the source. Nothing relevant in
the library → *"nothing in your library matches that."*

Both modes use the local LLM (`models.llm`, **enabled by default**) to write the answer or the
rationale — it just has to be running:

```bash
make llm      # start Ollama on the GPU + pull the model (9 GB, once)
# = docker compose -f docker-compose.yml -f docker-compose.gpu.yml --profile llm up -d ollama
#   docker compose --profile llm exec ollama ollama pull qwen2.5:14b-instruct-q4_K_M
```

The model stays loaded for `keep_alive` (30 min) between questions; after that the next question
reloads it first (tens of seconds). It runs with `num_ctx: 8192` so an answer can draw on ~5
books at once (one short paragraph per book); Ollama keeps its attention cache in 8-bit with
flash attention (`docker-compose.yml`), which makes the 8k window cost only ~17% over 4k on an
8 GB GPU. The context is packed against a token budget that always leaves `num_predict` (800)
tokens for the answer; Ollama logs a warning if a prompt ever fills the window. Typical answers
take 50–135 s on that GPU (broad multi-book rules questions the longest), suggestions 15–30 s,
rolls are instant. **Without the LLM running both still work** (retrieval only, nothing to hallucinate): suggestions return
the top matches without a reason; questions return the top cited passages verbatim. Tuning lives
under `suggest:` and `ask:` in `config.yaml` (pool/passage counts, relevance floors, memory depth).

The passage index is built automatically during ingestion, so **new PDFs are searchable and
answerable with no extra step**. To add official rulebooks as a distinct tier later, drop them under
`data/pdfs/_official/` — the `source_tier` is captured at ingest, ready for official-vs-homebrew
labeling (the answer path treats all sources uniformly for now, per the current setup).

## Roll tables

Many books are pure **roll tables** (roll a d100 → an event / rumor / curse / loot). They are now
first-class. Ingestion reconstructs each table **geometrically** — the number column and result
text are read from the parser's span boxes, so two-column layouts don't scramble — and every table
becomes searchable, suggestable (*"a forest encounter table"*), rollable in the chat, and
**exported to Foundry as a core RollTable**. Rows are verbatim; only the die and ranges are
inferred. The reconstruction handles keys centred on multi-line cells, tables that continue across
columns and pages, stray page numbers in the number column, and short d4/d6 tables that carry their
own die header; numbered lists that aren't roll tables (page-number chains, license clauses) are
dropped, and each table is named from the heading of its own column.

- Dedicated table books (`D100 Events/`, `D100 Rumors/`, `D100 Intrigue/`, the curse catalogues)
  that used to yield **nothing** now produce a table per list, with full result text.
- Numbered **item catalogues** (`100 Magic Items for Pets`, …) additionally get a d100 RollTable
  whose results **link** to the item documents — roll → a real, draggable item in Foundry. The
  export assigns deterministic ids and the import macro creates with `keepId` so the links resolve.
- Tables embedded inside prose/statblock books (e.g. the DMG) are also pulled out, flagged
  `needs_review` and listed in `reports/tables.md`. Tune under `tables:` in `config.yaml`
  (`min_rows`, `emit_embedded`, `catalogue`). Graphically-styled/scanned tables wait for the OCR pass.

## Realistic throughput (RTX 2000 Ada 8 GB / 16-core CPU)

| Step | GPU | CPU |
|---|---|---|
| PyMuPDF parse | ~45 pages/s | same (CPU-bound, fast) |
| Docling standard | ~2.4 s/page | ~5 s/page |
| granite VLM (image-only pages) | ~60 s/page (cold) | impractical (>2 min/page) |
| OCR (Tesseract) | ~3 s/page | ~3 s/page |
| bge-m3 embedding | hundreds/s | tens/s |

For bulk **scanned** books prefer OCR (`ingest.image_page_parser: ocr`); reserve the VLM for
a few pages where in-image content matters. Digital books (most homebrew) use PyMuPDF and
ingest in seconds per book.

## Configuration

Everything tunable lives in `config.yaml` (thresholds, models, confidence policy, per-file
parser overrides) and `aliases.yaml` (editable cross-lingual / spelling aliases, e.g.
`Apfeldrache: Apple Tree Dragon`). Rationale for every threshold is in `docs/DECISIONS.md`.

**Where things live.** PDFs, the SQLite index and the parse/OCR cache are plain folders under
`./data` on the host. The vectors live in the Docker volume `dnd_rag_lancedb` (native Linux
filesystem): LanceDB writes and renames many small files, which is slow and unreliable across the
Docker Desktop ↔ Windows file-sharing bridge. `rag ingest --rebuild` and `make clean-index` reset
both; the parse cache is never touched.

## Status

Full corpus ingested from scratch (`rag ingest --rebuild`, no manual steps): **372 files** (329
canonical + 43 suppressed layout editions, copies and byte-identical files), **11,325 entities** —
creature 4,310, roll table 3,267, spell 1,993, item 1,552, feat 132, subclass 71 — plus **52,402
page passages** for Q&A (`needs_review` listed
in `reports/needs_review.md`; suppressed variants in `reports/duplicates.md`; tables in
`reports/tables.md`). Statblocks are read in classic, 2024 (`AC 15` / `HP 30`, CR in the
heading), alignment-less and colon styles. `rag eval` is **pass_rate 1.0** (hit@1 9/10) both online and airgapped.

- **Working**: recursive subfolder discovery with subfolder-aware citations; duplicate-variant
  suppression (one canonical per book); creature statblocks (classic + colon-style, two-page
  stitched, and layouts that merge the name + type line into one block), spells, magic items,
  feats, subclasses; a layered creature-name recovery (adjacent heading → PDF outline/bookmark →
  nearest on-page heading) with doubled-text de-duplication; the full matching cascade +
  confidence policy (a semantic-only match with no lexical support refuses — "not in your
  library"); verbatim answers, field probes, faceted CR/type filters; FastAPI + web UI; Foundry
  dnd5e (v5.x) export — per-entity **Export to Foundry** button (creatures→NPC Actors,
  spells→spell Items, magic items→Item docs) and **Export all** → one JSON per book (a ZIP), with
  a paste-in import macro (`reports/exports/foundry/IMPORT.md`); a unified **grounded chatbot**
  (Ask & suggest tab / `rag chat`) — answers rules/lore/character **questions from the full book
  text** (a passage index) with per-claim citations and duplicate-rule surfacing, and recommends
  entities, both multi-turn, offline-optional LLM, hard refusal when nothing fits; **roll-table
  extraction** (geometric row reconstruction; dedicated
  d100 books + item-catalogue linking + embedded prose tables) exported as Foundry **RollTables**;
  needs-review triage report.
- **Approximate**: some statblocks parse correctly (AC/HP/abilities/citation intact, still
  body-searchable) but keep the placeholder name `Unnamed statblock p<N>` — the residual tail
  where no name source resolves (e.g. Yokai's kanji-only titles, or heavily interleaved NPC
  sheets). On class supplements, some class features are captured as searchable `feat`/
  `subclass` entities (the genuine feat/class-feature ambiguity — flagged `needs_review`).
  Image-only stat cards (e.g. the Pokédex sheets, where AC/HP live in the page image) yield no
  entities until OCR is run on them.
- **Future work**: OCR/VLM pass for image-only statblock books (Pokédex sheets, scanned
  bestiaries); shrink the residual `Unnamed` tail (printed-TOC parsing, foreign-script titles);
  richer Foundry activity coverage (spellcasting blocks).

Licences and per-dependency justification: `docs/DECISIONS.md`.
