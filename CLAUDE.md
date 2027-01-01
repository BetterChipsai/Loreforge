# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Loreforge is a self-hosted campaign wiki for one tabletop group: DMs document the world, and each player sees exactly what has been revealed to them.
- **Source of truth:** `docs/SPEC.md`, the product brief, verbatim.
- **Decisions:** `docs/DECISIONS.md` (ADRs). **Status:** `docs/PROGRESS.md`. **UI design:** `docs/DESIGN.md`.
- **Product name:** lives only in `brand.json`.
- **User guide:** `docs/wiki/` (for players, DMs and hosts, with screenshots from `seed-demo`), copied to the GitHub wiki by `.github/workflows/wiki.yml` on merge. Update it in the same change when something users see changes; link pages as `Page.md`, and list every page in `_Sidebar.md`. Then run `cargo xtask wiki-html`: it regenerates `docs/user-guide.html`, the offline copy with the screenshots inlined, which ci checks.

## Commands

This Windows machine's shells don't inherit PATH. Start every PowerShell command with:
`$env:Path = [Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [Environment]::GetEnvironmentVariable("Path","User")`

**Checks**
- Full definition of done: `cargo xtask ci`. `--quick` skips e2e, the compose files (`docker compose config`), the Docker build, the update smoke test and actionlint. Both start with `check-authors` and `release-check --consistency`.
- Commit emails: `cargo xtask check-authors [<rev>]`. Every author, committer and trailer address (`Co-Authored-By:` …) reachable from HEAD, and every annotated tag's tagger, must be `*@users.noreply.github.com`, `noreply@github.com` or `noreply@anthropic.com` (other addresses in a message's prose only at `example.com`, `.net`, `.org`); it needs the whole history (not a shallow clone) and prints addresses masked. `.github/author-exemptions.txt` lists commits the owner accepted (ADR-142).
- Update in the image: `cargo xtask update-smoke --docker` (Linux, Docker, Node; full ci runs it on Linux and skips it elsewhere) runs the runtime image as in production with a `dev-tools` binary against the fake GitHub: an install, and a rollback.
- Build cache: `cargo xtask prune` (ci runs it first) keeps `target/` bounded (ADR-114); keep it under 20 GB.
- Format and lint: `cargo fmt --all --check`, then `cargo clippy --workspace --all-targets --all-features -- -D warnings`.
- Builds use the committed `.sqlx/` offline data whenever `DATABASE_URL` is unset.

**Running**
- Dev: `cargo run -p loreforge-server` (API on :8080) plus `npm run dev --prefix web` (:5173, proxies `/api`). Set `PUBLIC_URL=http://localhost:5173` so the CSRF Origin check passes.
- Container: `docker compose up -d` runs the published image (`ghcr.io/betterchipsai/loreforge`, `LOREFORGE_TAG`, `-rag` by default, the image without Sourcebooks with `LOREFORGE_FEATURES=` empty; ADR-158); `docker compose -f docker-compose.yml -f docker-compose.build.yml up -d --build` builds this checkout instead (ADR-142). The module manager starts with every `up` (`MODULE_MANAGER_SCALE=0` stops it). The one-time setup URL for the first DM is printed in the logs.
- Accounts from the shell: `loreforge create-user --username <name> --role dm|player` (a DM also gets a recovery key, ADR-157) and `loreforge reset-password --username <name>` (prints a one-time link; `--password-stdin` sets it directly; either removes a DM's recovery key). In Docker, prefix `docker compose exec loreforge`.
- Demo data on an empty `DATA_DIR`: `cargo run -p loreforge-server --features dev-tools -- seed-demo` (prints one-time sign-in links for `gamemaster`, `mira`, `tobin`, `sela`; `--password-stdin` gives them all one password). `seed-demo --perf` builds the 5,000-page performance world instead (`gamemaster`, `player01`…`player10`).
- Backups: `loreforge backup [--output <file>|-]` (default `DATA_DIR/backups/`) and `loreforge restore <archive>` into an empty `DATA_DIR`; DMs also download them under Admin → Backup & export (ADR-128).
- Search and feeds: `loreforge reindex` rebuilds every viewer's full-text index and page state (safe while the server runs). Tests call `app.drain()` to run the derive queue, and `state.derive.pause()` to prove narrowing needs no job. `state.passwords.hold()` blocks the hasher to test races around sign-in. With `rag`, `state.rag.set_upload_timeouts(..)` shortens the gateway's upload limits. Update checks never reach GitHub in tests: `TestApp` points them at nothing, and `state.updates.use_source(ReleaseSource::serving(..))` at a fake (ADR-139). An install's job hands its result to `serve`: tests take it with `state.updates.take_prepared()` and commit it with `snapshot(..)` and `commit(..)`; `set_job_limits(..)` shortens its waits and `set_disk(..)` fakes the free space (ADR-141).

**Rust tests**
- All: `cargo test --workspace`.
- One integration test: `cargo test -p loreforge-server --test <file> -- <name>`.
- Domain only: `cargo test -p loreforge-domain`.

**Web**
- `npm run lint|typecheck|test|build --prefix web`.
- One Vitest: `npm test --prefix web -- <pattern>`.
- e2e: `cargo xtask e2e`, or `npx playwright test <file>` inside `web/`. After the main suite, `cargo xtask e2e` runs `playwright.updates.config.ts` with the same binary: a DM checks for and installs an update from a fake GitHub (`web/e2e-updates/fake-github.mjs`) that publishes that binary as a signed 9.9.9 (it installs only on Linux x86-64/ARM64; elsewhere the spec checks that install isn't offered).
- Performance check (not in ci): `cargo xtask perf [--reuse]` seeds `target/perf/data` and runs `web/e2e-perf` (page view p95 < 100 ms, map frame p95 < 50 ms).
- Optional Sourcebooks module (ADR-133): Rust behind `#[cfg(feature = "rag")]`, web behind the `@rag-module` alias (`LOREFORGE_FEATURES=rag`, which compose now defaults to; the root Dockerfile still builds base unless told otherwise, ADR-158); in that build a DM switches it off and on under Admin → Modules (the `modules` row `sourcebooks`, ADR-147; off, `/api/v1/rag/*` is 404). Service in `modules/dnd-rag` (its own CLAUDE.md; `contract/` is the interface). Check it with `cargo xtask rag-ci` (Python tests, `cargo xtask e2e-rag`, the rag Docker build, the module manager's image and its tests on a real Docker). A change to the service that installs should get is a new `version` in `modules/release.json`.
- Speech to text (ADR-164): the service in `modules/speech-to-text` (its own CLAUDE.md; `contract/` is the interface), independent of every other module. Check it with `cargo xtask speech-ci`; `.github/workflows/speech-model.yml` runs the real model. Loreforge's side, in every build: `crates/domain/src/transcripts.rs`, `crates/server/src/speech/` (client, background work, `SpeechSound`), `repo/transcripts.rs`, `routes/transcripts.rs` (DM only; no agent tool may read transcripts). `cargo test -p loreforge-server --test transcripts` runs it against the fake in `tests/common/speech_fake.rs`; `state.speech.serve_from(url, token)` points the client at a fake and `set_poll(..)` shortens its waits. Web: `web/src/components/transcripts/` and `api/transcripts.ts`, route `/transcripts`; `LOREFORGE_DEV_SPEECH_URL` (`dev-tools` builds only) makes a fake at that address the installed module, as `web/e2e-assistant/fake-speech.mjs` in `playwright.assistant.config.ts`.
- DM suggestions (ADR-156): `crates/domain/src/suggestions.rs` (prompts, answer cleaning, the reveal block), `crates/server/src/suggestions.rs` (one call to `state.chat`'s provider on its model slots) and `routes/suggestions.rs`; module row `dm_suggestions`. `cargo test -p loreforge-server --test suggestions` runs it against `chat::fake::ScriptedModel`, with a prompt canary: the model may read only the passage, the DM's note and the chosen player's projection.
- Plothole finder (ADR-162): `crates/domain/src/plot_holes.rs` (prompt, the `report_plot_holes` tool, answer cleaning, repeats), `crates/server/src/plot_holes.rs` (the background check, one at a time, on `state.chat`'s model slots; `state.plot_holes`), `repo/plot_holes.rs`, `routes/plot_holes.rs` (DM only) and `web/src/components/assistant/PlotHolePanel.tsx`. `cargo test -p loreforge-server --test plot_holes` runs it against `chat::fake::ScriptedModel`.
- Discord recorder (ADR-165): `crates/recorder` is the bot (gateway, voice call with Discord's end-to-end encryption through `davey`, one Ogg Opus file per person, never decoded; what it says on Discord is in `words.rs`), `crates/server/src/recorder/` starts and stops it (`state.recorder`, the token file, the ZIP), `routes/recorder.rs`, `http/media.rs` (`AudioFile` with ranges, `TrackArchive`) and `web/src/components/recorder/`. Module row `discord_recorder`; recordings are files in `DATA_DIR/recordings`, never in backups; other code reads them through `state.recorder.{finished,get,open,remove}`. `cargo test -p loreforge-recorder` and `cargo test -p loreforge-server --test recorder` run against the stand-in for Discord in `crates/recorder/tests/fake`; tests point the server at it with `state.recorder.use_discord(..)`. By hand: `cargo run -p loreforge-recorder --example fake_discord`, then `LOREFORGE_DEV_DISCORD_URL=<its address>` on a `dev-tools` server.
- Module manager (ADR-152, ADR-163): `crates/modman` (`cargo test -p loreforge-modman`, against a fake Docker), image `modules/manager/Dockerfile`, compose service `module-manager` (`scale: ${MODULE_MANAGER_SCALE:-1}`). It installs, updates and uninstalls only what the signed release lists; the list's source is `modules/release.json` (Sourcebooks, the Assistant and the shared model server `ollama`, whose version and digests are pinned there). No module has a service in `docker-compose.yml`, and nothing about one is compiled into the manager. At its start `Manager::tidy` removes containers and networks of the old built-in way, never a volume. Loreforge's side is `crates/server/src/module_manager/` in every build: the `Installer` client, the settle step and one follower for all modules (`mod.rs`, `listed.rs`), with the `Module*` views in `crates/domain/src/module_install.rs`. `cargo test -p loreforge-server --test assistant_install --test listed_modules` runs it against the fake manager in `tests/common/manager_fake.rs`, and `--features rag --test rag_install` the Sourcebooks and mixed cases; `state.installer().unwrap().set_follow_interval(..)` shortens the follower's polling. With `MODMAN_URL` and no `RAG_URL`/`RAG_TOKEN`, the service's token is made in `DATA_DIR/sourcebooks.token`. When the service speaks another `rag::CONTRACT_VERSION` (its `x-sourcebooks-contract` header), Sourcebooks pauses until a DM updates the module.
- Listed modules (ADR-163): `store.rs` (the accepted release, trials), `rules.rs` (the fixed rules and the closed `rules::Op` commands) and `listed.rs` (jobs, status) in `crates/modman`. A rule never comes from the list or a request; `rules.rs`'s tests compare whole command lines, so change them on purpose. A module's image needs user 10001 owning its data folders, port 8000, a health check and `MODULE_TOKEN`. Tests: `listed_tests.rs` (a stateful fake Docker) and `cargo test -p loreforge-modman --test docker -- --ignored` (a real Docker on Linux, in `rag-ci`; the stand-ins are `crates/modman/tests/module` and `tests/model-server`; `SOURCEBOOKS_IMAGE=<name:tag>` also starts the real service under the rules). A release builds, tries and publishes their images with `.github/workflows/module-images.yml`; `module-images-trial.yml` does the same for a pull request without publishing. An image is public, so nothing of NVIDIA goes in: Sourcebooks downloads PyTorch and NVIDIA's libraries on install (`modules/dnd-rag/src/gpu_packages.py`). By hand on a server: `loreforge-modman try --image <module>=<name:tag> < modules/release.json` (or one entry with `--image <name:tag>`), `release [--forget]`; keep both out of the HTTP API. Loreforge's side is `listed.rs` (the closed list `LISTED`, the handover of the signed file, the check) and `routes/listed_modules.rs`; on the web every module's card uses `ModuleInstallPanel.tsx` with `api/listedModules.ts`, `InstallProgress.tsx` and `lib/installErrors.ts` (`START_MANAGER`): the Assistant's and Sourcebooks' inside their own cards, any other in `ListedModuleCard.tsx`. Loreforge may ask GitHub for the list only in the check a DM starts, never with `UPDATE_CHECK=off`. `LOREFORGE_DEV_MODULE=<key>` shows one more module in `dev-tools` builds; tests use `installer.add_listed(..)`. In `cargo xtask e2e-rag`, `playwright.rag-install.config.ts` runs `web/e2e-rag-install` against a fake manager.

**Releases** (ADR-142; `CHANGELOG.md` entries carry an `Update: in-app` or `Update: image: <why>` line; the steps and the owner's setup are in CONTRIBUTING.md, "Making a release": a version bump also runs `cargo xtask openapi`, and release tags are lightweight; operators read the README's "Upgrades")
- `cargo xtask release-check <tag> [--since <tag>]`: versions agree and equal the tag, the tag is newer than every `v*` tag and its commit is on origin/main, `TRUSTED_KEYS` isn't empty and new keys are endorsed, the CHANGELOG entry and its marker (`in-app` is refused after a change to the Dockerfile's runtime stage, `LAUNCHER_FORMAT` or `rag::CONTRACT_VERSION` since the previous release; a changed runtime stage needs a higher `RUNTIME`), commit and tag emails. `--consistency`: only what holds at any commit.
- `cargo xtask release-manifest --version <x.y.z> --artifacts <dir> --images <dir> [--module-images <dir>] --notes-from CHANGELOG.md --out <dir>` gzips `loreforge-<target>-<variant>` (targets `x86_64-linux-gnu`, `aarch64-linux-gnu`; variants `base`, `rag`; the Dockerfile's `artifact` stage) and writes `loreforge-release.json` (each asset carries its image's digest, read from the file `<target>-<variant>` in `--images`; ADR-143), `notes.txt` and `SHA256SUMS`. `release-sign --dir <dir> --key <file>` (password in `RELEASE_KEY_PASSWORD`, else stdin) signs the manifest and `SHA256SUMS`; `release-verify --dir <dir> [--since <tag>]` checks both with the committed `TRUSTED_KEYS`, and with the previous release's, and every hash.
- The check of a signed release is `crates/release` (`cargo test -p loreforge-release`), one piece of code for the server, `xtask` and the module manager (ADR-163). Change it there, never beside it. It also reads the release's module list (`src/modules.rs`, source `modules/release.json`): entry format 1 is closed, so a new field, kind, target or repository is a new entry format; the development key stays in `crates/server/src/update/keys.rs`.
- `cargo xtask release-keygen [--out <dir>]` creates the owner's key pair, outside the repository. Only the owner runs it; never commit a secret key (`*.key` is ignored), and tests make throwaway keys.

**AI agents (MCP, ADR-144/145)**
- `/mcp` is bearer-only (`lf_` tokens, off until a DM enables Admin → Modules). A tool in `crates/server/src/agent/tools.rs` returns a `ToolOutput` built only from `Projected<T>` or a domain renderer over one; hidden = the same `ToolError::NotFound` as missing. New tools need `minimal`/`dm_only` flags, `viewAs` via `viewer_for`, a case in `tests/mcp.rs` and the `tests/canary_mcp.rs` sweep (`cargo test -p loreforge-server --test mcp --test canary_mcp --test agent_tokens`). Write tools (ADR-146) need the token's `write` scope and a DM, start content `Dm`, take no audience argument and refuse widening without `publish`; prompts live in `agent/prompts.rs` and embed no wiki content. Phase 6 (ADR-148): the only tool that takes an audience is `set_audience` (`publish` scope, DM, `destructiveHint`, players named by display name); map tools create DM-only parts and apply the live-part rule to write-only tokens; prompts and the server instructions say what the token may do.
- **Sourcebooks tools (ADR-154):** `agent/sourcebooks.rs` (feature `rag`) holds `lookup_rules`, `get_rules_entity` and `ask_sourcebooks`. They are not in `tool_defs()` or `tools_for`: `agent::tools_offered(state, actor)` and `chat::tools::offered_now` add them while `usable` (rag build, `module::enabled`, `is_configured`), and `call_tool_in` re-checks on every call. Output only through `ToolOutput::from_rag(&RagGrant, ..)`; model text only through `domain::rag_text`. A new module tool needs a case in `tests/mcp_sourcebooks.rs` (the `sourcebooks_calls()` table in `tests/common/rag_fake.rs`, swept by `canary_guard.rs`), in `tests/chat_sourcebooks.rs` and a card rule in the ADR. A chat card lives in `messages.content_json` of the `step` row (`{"v":1,...}`, at most 64 KiB) and reaches only the DM's own view (`StepView.card`, `#[cfg(feature = "rag")]`; `WriteGrant`). Since ADR-155 the base OpenAPI is no longer unchanged by the module: it gains the Assistant module and cloud operations, and only the manager operations and `StepView.card` stay rag-only. After a Sourcebooks result a chat turn refuses every non-read tool (the taint in `chat/turn.rs`); do not weaken it. Run `cargo test -p loreforge-server --features rag --test mcp_sourcebooks --test chat_sourcebooks --test canary_guard --test canary_chat`.
- **OAuth (ADR-151):** `http/oauth.rs` serves `/.well-known/*` and `/oauth/{register,token,revoke}`; consent lives in `routes/oauth.rs` and the SPA route `/oauth/authorize`; a grant is an `api_tokens` row with a `client_id`, and OAuth tokens (`lfo_`) work only on `/mcp`. Run `cargo test -p loreforge-server --test oauth --test oauth_routes` with the mcp tests.
- **Assistant provider and cloud model (ADR-155):** one `Active` set (provider, limits, slots, `available`) behind `Chat::active()`, which a turn reads once (`Chat::available()` is switch and model, `Chat::model_available()` the model alone, for modules like DM suggestions; the switch off revokes running cloud answers in its route); `chat::module::select` decides local, cloud or off from the `assistant` and `assistant_cloud` rows, a hand-set `OLLAMA_URL` and the manager's report, and `chat::refresh` runs it after every writer (never a silent fallback between providers). The Claude API provider (`chat/cloud/`) takes its key from `DATA_DIR/assistant-cloud.json` (0600, not in backups or the export; `CloudKey` never prints, no `Serialize`), has a constant endpoint (only `dev-tools` builds read `LOREFORGE_DEV_CLOUD_URL`), sends no `temperature`, `top_p` or `top_k`, and withholds Sourcebooks text unless a DM ticks it. Every change that sends more to Anthropic needs `acknowledge: true` in the same request, and revoking flips `cloud_live` inside the write transaction. Test hooks: `state.chat.use_provider(..)` and `set_limits(..)` pin the chat until `Chat::unpin()`, and `ClaudeProvider::serving(file, base)` points the provider at a fake (`tests/common/fake_claude.rs`, `web/e2e-assistant/fake-claude.mjs`). Run `cargo test -p loreforge-server --test assistant_module --test assistant_cloud --test chat_cloud --test actor_matrix --test canary_guard --test error_codes`; with `--features rag` also `--test rag_install`. Web: the card is `components/admin/AssistantCard.tsx` and `AssistantCloud.tsx`; its install buttons are the shared `ModuleInstallPanel.tsx` (ADR-163), so they work in every build.
- **Assistant chat (ADR-149):** the in-app chat runs the shared `agent/` tools in-process as the effective viewer; `crates/server/src/chat/turn.rs` is the only caller. The model gets only the fixed prompt, the person's messages, earlier replies and this turn's tool results (never stored). A new read tool needs nothing extra (the chat canary guard enumerates `tools_for`; `cargo test -p loreforge-server --test canary_chat`). A chat endpoint joins `writes_only_own_chat` (view-as) only with an ADR. Chats are in backups, not in the JSON export. **Writes (ADR-150):** only in the DM's own view (`authorize_chat_writes`); the chat actor is session based with `can_widen = false`, so a `PublishRefusal` and every `set_audience` become a stored confirm card (`messages` role `action`), and only `confirm_chat_action` (own view, pending, unexpired, re-checked under the write lock) runs the stored call once with publish rights. A new write tool needs a case in `tests/chat_write_sweep.rs`; never run a call that widens from `turn.rs` directly.

**Generated code**
- After any endpoint or DTO change, run `cargo xtask openapi`. It regenerates `web/src/api/openapi.json` and `schema.gen.ts` (and, from M4, `web/src/kinds/meta.gen.ts`). Never hand-edit generated files.
- After changing the editor's extensions, regenerate the golden corpus (`UPDATE_GOLDEN=1 npm test --prefix web -- golden`); `crates/domain/tests/golden.rs` validates it against the allowlist.
- After query or migration changes, run `cargo xtask sqlx-prepare` (migrates a scratch DB, then runs `cargo sqlx prepare`) and commit `.sqlx/`.
- While writing new queries, point `DATABASE_URL` at a migrated schema DB so the macros check against it online:
  `sqlx database create; sqlx migrate run --source crates/server/migrations` with `DATABASE_URL=sqlite:target/sqlx/schema.db`.

## Repo map (target layout; modules appear with their milestone)

```
crates/domain   pure logic (never axum/sqlx/tokio: enforced by crates/domain/deny.toml + tests/purity.rs)
                audience, viewer, richtext/, visibility (Projected<T>), views (account DTOs), pages/ (tree, revisions,
                search, views), universes, policy; later gated, dates, kinds/, relations/, maps,
                agents, graph/ (from Projected views), Lore Markdown renderers
crates/release  the signed release (ADR-140/163): release keys, signature check, manifest; shared by the server, the release
                tooling and the module manager; pure, reads nothing from the environment
crates/server   Axum: http/ (Reply, route builder, extractors, view-as, CSRF, oauth.rs, mcp.rs), auth/ (sessions, passwords, tokens,
                rate limits), routes/, repo/ (SQLx),
                services/ (incl. the derive service; catalog.rs, graph.rs shared with MCP), jobs/, assets/, cli,
                config, migrations/, tests/ (actor matrix, canary)
                agent/ (tool layer), mcp/ (rmcp), http/mcp.rs, speech/ (transcripts, ADR-164)
xtask           cross-platform runner: openapi, ci, e2e; the release tooling is its library (src/lib.rs)
web             React SPA: routes/ (TanStack file routes), api/ (generated), kinds/ (registry), editor/ (TipTap), maps/, i18n/locales/{en,de}/, e2e/
crates/recorder the Discord recorder: a bot that records a voice channel, one file per person (ADR-165)
crates/modman  the module manager sidecar: installs the modules of the signed release by fixed rules (ADR-152, ADR-163)
modules/dnd-rag optional Sourcebooks service (Python, FastAPI) behind the DM-only gateway crates/server/src/rag
modules/speech-to-text optional speech-to-text service (Python, Starlette; ADR-164)
modules/manager the module manager's Dockerfile
modules/release.json the modules a release lists (ADR-163)
```

## Visibility invariants (docs/SPEC.md §4, verbatim)

```rust
enum Audience { Dm, AllPlayers, Players(BTreeSet<UserId>) }
// Nested elements store Option<Audience>; None = inherit from the container.
```

A viewer can see an element if the viewer is a DM, or if the element's **effective audience** is `AllPlayers` (and the viewer is an active player) or `Players(s)` with the viewer in `s`.

- **INV-1 Server-side only.** Every authorization decision happens in the backend. The client never receives data the viewer may not see; hiding something in the UI is never a control.
- **INV-2 One projection path.** All content leaves the server through the projection layer (`domain::visibility`), which takes a `Viewer` and produces view DTOs. Handlers can only return projected DTOs — storage/domain structs are never returned directly (enforce with types, e.g. a response helper that only accepts `Projected<T>`). DM responses use the same path, so there is exactly one code path.
- **INV-3 Narrow-only.** Effective audience = intersection of an element's own audience with all its containers: universe → page → section/field → secret block; relation = own ∩ both endpoint pages; universe → map → floor/overlay and pin group → pin. A child can never widen its parent. Wherever the effective audience differs from the one that was set, the editor shows it.
- **INV-4 Hidden = nonexistent.** For a viewer, a hidden object is indistinguishable from one that doesn't exist: 404 (never 403) for hidden pages, maps, layers, tiles and assets. No title, id, slug, count, timestamp, snippet, thumbnail or error message may reveal hidden content — in search, autocomplete, backlinks, navigation tree, breadcrumbs, child lists, relation lists, map pins and popovers, asset URLs, the "what's new" feed, ETags or `updatedAt`. Never sent to players at all: audience metadata (who else can see something), page `version`/revision counters, and tags that aren't marked player-visible.
- **INV-5 Graceful references.** A mention of a page the viewer can't see renders as the plain-text label stored in the mention — no id, no href, no preview. Relations involving a hidden page are omitted entirely. A pin linked to a hidden page shows only the pin's own label and description and doesn't navigate.
- **INV-6 Safe defaults.** New pages, maps, layers, pin groups and pins default to `Dm`. Publishing is an explicit action. The "DM" section group of every sheet is always DM-only and not configurable.
- **INV-7 Content is data, not HTML.** Rich text is TipTap/ProseMirror JSON, validated server-side against an allowlist of node types, marks and attributes; anything else → 422. Never store or render raw HTML from content (no `dangerouslySetInnerHTML` for content). External links: `http`, `https`, `mailto` only.
- **INV-8 Derived data is per viewer.** Search results, snippets, backlinks, change tracking and counts are computed from that viewer's projection, never from raw content.

DM tools built on the same machinery:
- **View as player:** DM requests may carry `X-View-As: <playerId>`; the server then projects for that player and rejects mutations. A non-DM sending the header gets a 400. The UI has a switcher in the header and a persistent banner while it's active.
- **Reveal:** one-click "Reveal to all players" / "Reveal to…" on any section, field, secret block, relation, pin, pin group or layer, plus a DM-only "Still hidden" list per page and per map.

## Conventions

**Responses**
- Handlers return only `Reply<T>` built from a `Projected<T>` (file bytes only as `AssetFile`, built from a domain-issued `AccessGrant`). Every `/api` route is registered with `api_routes!` (in `server::http::routing`), which records the OpenAPI entry and type-checks the reply; `tests/route_registration.rs` enforces it.
- `axum::Json` and `Html` are clippy-banned outside `http::`.
- Non-content responses use the pinned `NonContent` list.
- Session-protected operations declare `security(("session" = []))` in `utoipa::path` (the actor matrix checks it). Error codes are listed in `http::error::ERROR_CODES`, with a message in both locale files.
- Mutations open their transaction with `begin_dm_write` / `begin_account_write`, which re-check the actor under the write lock.

**Hidden things**
- Look them up with one `find_visible(viewer, id)` query carrying the whole effective-audience predicate. A hidden object then gets the same 404 as a missing one.
- Never return 403 for hidden things, and never touch the filesystem before the check.
- Hidden and empty serialize identically: the slot is omitted.
- Players never receive:
  - audience data
  - `version` or revisions
  - createdAt/createdBy/updatedBy, or the raw updatedAt
  - tags that aren't player-visible

**Derived tables** (page_refs, asset_refs, viewer_page_state, search)
- They store only slot-local audiences.
- Every read joins the owner's *live* visibility.
- Narrowing happens inside the write transaction; jobs only refresh or widen.

**Storage**
- STRICT tables. UUIDv7 ids are BLOBs, with `id as "id: Uuid"` overrides.
- Timestamps are INTEGER unix ms. JSON is TEXT with `CHECK(json_valid(...))`.
- Audience = `audience_kind` + a sorted JSON array of player-id strings. `Players(∅)` normalizes to `Dm`.
- Writes go through the single writer connection (`BEGIN IMMEDIATE`); write functions take `&mut SqliteConnection`.
- Dynamic SQL only via `AssertSqlSafe`, with allowlisted identifiers.

**Library versions**
- sqlx 0.9, tower-http 0.7, argon2 0.6, rand 0.10, TipTap 3 and Vitest 5 all differ from older tutorials. Check the docs for the pinned version.
- TypeScript is pinned to 6.0.x.

**Rich text and UI**
- Rich text is TipTap JSON, validated server-side per profile (`Full`, `PinDescription`).
- Never render content as HTML: ESLint `no-restricted-syntax` rejects `dangerouslySetInnerHTML`, `innerHTML`/`outerHTML` writes and `insertAdjacentHTML`.
- `<Trans>` is self-closing with only `i18nKey`, `t` and `components`: react-i18next parses interpolated values as markup, so content (titles, labels) goes in as a React child of a component (ESLint enforces it).
- A write's reply is cached under the viewer scope it was sent as (capture it in `onMutate`), never the scope at the time the reply arrives.
- All `@tiptap/*` packages are exact-pinned to one version. Never add `@tiptap-pro`.
- All UI copy lives in `web/src/i18n/locales/{en,de}`, in sentence case with plain active verbs. en and de must have identical keys.
- New pages, maps, layers, pin groups, pins, relations and universes default to a `Dm` audience. Publishing is explicit.
- No inline `<script>` or `style=` attributes in markup. The CSP is `script-src 'self'; style-src 'self' 'nonce-…'` (per-request nonce handed to Radix via `get-nonce`), and e2e fails on any violation.

**Process**
- Conventional commits.
- Keep `docs/PROGRESS.md` current, and add an ADR to `docs/DECISIONS.md` for every non-obvious choice.

## How to add a page kind

1. **Domain module.** Create `crates/domain/src/kinds/<kind>.rs` with:
   - a sheet struct made of sections holding `Gated<T>` fields (the DM group uses the fixed DM-only section type)
   - `FieldMeta` for every field: key, type, group, defaultAudience, relationRule, options
   - `validate`, and `project` (conditional sections such as Divine are decided here, never in the UI)
   - the allowed parents
2. **Registry.** Register the kind in `crates/domain/src/kinds/mod.rs`. Add relation kinds and rules in `crates/domain/src/relations/` if needed, and record them in the field → relation-kind table in `docs/DECISIONS.md`.
3. **Migration.** Only if new tables or columns are needed. `pages.kind` is TEXT with no CHECK constraint.
4. **Generate.** Run `cargo xtask openapi` to regenerate `schema.gen.ts` and `meta.gen.ts`.
5. **Web module.** The shared `SheetView`/`SheetEditor` render every kind from `meta.gen.ts`. Add `web/src/kinds/<kind>/index.ts` exporting a `KindModule` (icon, infobox group, optional `Subtitle` and `primaryGroups`) and register it in `web/src/kinds/registry.ts`.
6. **Locale keys.** Add `web/src/i18n/locales/{en,de}/kinds/<kind>.json` (name, plural, groups, and for each field its label, prompt, options and option groups) in **both** languages; new relation kinds go in `relations.json`. Write original guiding questions. `kinds/meta.test.ts` fails on any missing key.
7. **Leak canary.** Add hand-written entitlement rows and sentinels for every new hideable slot in `crates/server/tests/` fixtures.
8. **Tests.**
   - domain: unit tests + proptests (projection, hidden = empty, non-interference)
   - integration: actor matrix (DM, player A, player B, view-as, anonymous)
   - Vitest for the views; Playwright if a user flow changes
   - finish with `cargo xtask ci`
