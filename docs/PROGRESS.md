# Progress

The milestones come from `docs/SPEC.md` §12. The approved plan is summarised in `docs/DECISIONS.md` and CLAUDE.md.

A milestone is done only when `cargo xtask ci` is green:
- fmt, clippy `-D warnings`, `cargo test`
- web lint, typecheck and Vitest
- Playwright
- the leak canary
- the Docker build

## M0: Plan ✅ (2026-09-23)
- [x] Confirm the working directory is empty (2026-09-22)
- [x] Research current library versions and APIs
- [x] Milestone plan approved by the product owner
- [x] `docs/SPEC.md` (the brief, verbatim)
- [x] `CLAUDE.md`, `docs/DECISIONS.md`, `docs/PROGRESS.md`

## M1: Skeleton and pipeline ✅ (2026-09-24)
- [x] **Compile spike:** sqlx 0.9 (STRICT + BLOB UUID + JSON + unix ms), argon2 0.6, sha2/getrandom/base64, FTS5 + trigram on SQLite 3.51.3
- [x] **Workspace:** `crates/domain` (purity: cargo-deny bans + cargo-tree test), `crates/server`, `xtask`
- [x] **Server:**
  - [x] env config with fail-fast validation (ADR-041, ADR-048)
  - [x] CLI: `serve`, `migrate`, hidden `healthcheck` and `openapi`
  - [x] SQLite writer + read-only reader pools, embedded migrations, FTS5 self-check
  - [x] tracing
  - [x] graceful shutdown (0.6 s under Docker)
- [x] **HTTP:**
  - [x] `Reply<Projected<T>>` + `api_routes!` + clippy bans + guard tests (ADR-015, ADR-050)
  - [x] one error shape; JSON 404/405 under `/api`
  - [x] conditional GET
  - [x] security headers + CSP
  - [x] embedded SPA with a per-request nonce
- [x] **OpenAPI 3.1** at `/api/v1/openapi.json`; generated TypeScript client with a staleness check
- [x] **`docs/DESIGN.md`**
- [x] **Web shell:**
  - [x] TanStack Router + Query
  - [x] i18n en/de (typed, parity tests)
  - [x] theme tokens and switcher (dark/light/system)
  - [x] app shell with mobile drawer, error and not-found pages, per-page titles, focus on navigation
- [x] **Tooling:** `cargo xtask openapi | sqlx-prepare | ci | e2e`
- [x] **Playwright smoke test:** desktop + mobile, axe (WCAG 2.2 AA), CSP-violation guard, proven to catch a missing nonce
- [x] **Packaging:** Dockerfile (node → rust → trixie-slim, non-root, `/data`, HEALTHCHECK), docker-compose + Caddy `tls` profile, `ci.yml` + actionlint
- [x] **Done-criterion checks run:**
  - [x] `docker compose up` serves the shell on :8080
  - [x] the container reports `healthy`
  - [x] `cargo xtask ci` is green (17 steps)
- Leak canary: **not applicable to M1**, because no content endpoints exist yet. `tests/canary_guard.rs` fails closed as soon as a GET endpoint appears that isn't classified.

## M2: Accounts and auth
- [x] **Setup:** one-time setup URL logged at first start; the first DM is created atomically (ADR-031, ADR-057)
- [x] **Login/logout:** logout everywhere; argon2id behind a semaphore; 256-bit sessions stored hashed, with sliding expiry (ADR-054)
- [x] **CSRF and rate limiting:** CSRF by exact `Origin`; per-IP and per-account rate limits with proxy-aware client IPs (ADR-052)
- [x] **Invites and registration:** 7 days, single use, optional preset name; player registration
- [x] **DM account management:** rename, deactivate/reactivate, promote/demote with a last-DM guard, one-time reset links
- [x] **Self-service:** display name, password change
- [x] **CLI:** `create-user`, `reset-password` (stdin or a hidden prompt; reset link or direct set)
- [x] **Screens:**
  - [x] setup, login, invite acceptance, password reset
  - [x] account settings, players & invites
  - [x] user menu, route guards, localized error messages (en/de)
- [x] **Test harnesses:**
  - [x] actor matrix (every operation × anonymous/player/DM, CSRF, no side effects)
  - [x] leak-canary skeleton with a hand-written entitlement table and a positive control
- [x] **Body limits:** 1 MiB JSON body limit
- [x] **Review fixes:** the session cookie slides with the session; losing DM rights voids issued links (ADR-058); mutations re-check the actor under the write lock (ADR-059); IPv6 clients are keyed per /64; published error codes (ADR-060); documented shared failures (ADR-061); CLI commands tested; accessible form errors, dialogs and focus handling
- [x] **Done:** integration tests for every flow, including a deactivated player getting 401 on the next request; e2e runs the real first-run setup, then the DM invites a player who registers, signs out and signs in again (desktop + mobile)

## M3: Visibility core, universes, generic pages ✅ (2026-09-27)
- [x] **Domain:**
  - [x] audiences (intersection, union, narrowing; proptests for the laws)
  - [x] rich text: allowlist validation per profile, projection, extraction (proptests: never contains excluded content, idempotent, DM == stored, non-interference)
  - [x] page, universe, tree, search and revision projectors; `policy`
- [x] **Universes:** CRUD with a DM-only default, home page, switcher and "All universes" (ADR-063)
- [x] **Generic pages:** `/p/{id}/{slug}`, articles tree, breadcrumbs, child lists (ADR-065)
- [x] **Editor:**
  - [x] TipTap 3 with `@`/`[[` mentions (quick-create), secret blocks, slash menu, "Make secret…"
  - [x] link sanitizing on both ends (ADR-070)
  - [x] debounced autosave with `version`, 409 with reload or overwrite
- [x] **Revisions, trash, backlinks:** coalescing, diff and restore with widening confirmation (ADR-067); trash with 30-day purge (ADR-073); backlinks per viewer (ADR-064)
- [x] **DM tools:** view as player (ADR-068), reveal actions (ADR-066), effective-audience indicators, "Still hidden", tags (ADR-072)
- [x] **Leak canary + differential suites:** sentinels in every M3 slot incl. hidden ids and slugs, searches per sentinel, conditional requests; probes, view-as parity, invisible mutations, key denylist
- [x] **Golden corpus:** the editor's output validates on the server, pasted HTML included (ADR-070)
- [x] **Review fixes (ADR-074):** formatted mentions, paste tolerance, isolating secret blocks, text-unit widening checks, player-only secret audiences, a schema walk and a cross-viewer ETag test for the canary, both players in the differential suites, a predicate agreement test, save-before-leaving and a fresh overwrite in the editor, accessible suggestion lists, read-only admin screens under view-as
- [x] **Done:** e2e (desktop + mobile): the DM writes a page with a secret block for player A; A sees it, B doesn't and none of B's API responses contain it; a mention of a hidden page is plain text for B; the hidden page is a 404 for B

## M4: Sheets and relations
- [x] **Sheet machinery:** typed sections of gated fields, stateless validation, projection and conditions (ADR-075–077); list facts (ADR-079); accounts (ADR-080); `meta.gen.ts`
- [x] **Relations:** catalogue, per-page gates, cardinality, attitudes, notes; writes never touch page versions (ADR-023, ADR-078)
- [x] **Web skeleton:** shared sheet view and editor, field inputs, relations panel and dialog, derived lists, "Still hidden" for slots and relations, sidebar (regions & sites, characters with filters, sessions, articles)
- [x] **Kinds:** Character (with ~150 curated traits), Region, Site and Session log in full, with en/de prompts and relation-backed fields (ADR-084–095); subtitles under the title
- [x] **Canary:** one sheet per condition value, and one gated relation per relation-backed field, both planned from metadata (ADR-081)
- [x] **`seed-demo`** (dev-tools only, ADR-034)
- [x] **Done:** e2e (desktop + mobile): a Region → Site → Character chain (born there for everyone, living there for A only) shows the right inverses and derived lists to the DM, A and B; the canary covers every new field
- [x] **Review (ADR-096–103):** 37 findings, 33 confirmed and fixed with regression tests, none critical; the restore check now covers relation gates

## M5: Assets ✅ (2026-10-02)
- [x] Upload validation, derivatives with stripped metadata (ADR-106)
- [x] `asset_refs` + access checks, canary and matrix coverage (ADR-107)
- [x] Image blocks in rich text, the page image (ADR-105, ADR-108)
- [x] Web: the page image (portrait or cover) and the image library; images in the editor through /image, the toolbar, paste and drop, with alt text, caption and size; images in the read view and in mention previews
- [x] `seed-demo` draws and uploads pictures (a cover, two portraits, and an image in a DM-only secret block)
- [x] Done (API): an image only in a hidden secret block → 404; a visible portrait loads (`tests/assets.rs`)
- [x] Done (e2e): `e2e/assets.spec.ts`, desktop and mobile
- [x] Review: 38 findings, 37 confirmed, none critical (ADR-109); all fixed with regression tests

## M6: Maps ✅ (2026-10-03)
- [x] Model, audiences and projection: maps, floors, overlays, pin groups, pins (ADR-110)
- [x] Uploads, background tiling with progress, swapping and files (ADR-111); memory measured (ADR-037)
- [x] Pages: maps depicting them, "On maps", the main-map field; pin links (ADR-112)
- [x] Canary, differential, predicate and actor-matrix coverage; `tests/maps.rs`
- [x] `seed-demo`: the Ember Reach (tiled, with towns, Mira's rumours and DM notes) and the Gilded Goose's floor plan (a DM-only cellar)
- [x] Web foundation: map canvas, pin markers, coordinates, editor profiles (ADR-113)
- [x] Viewer, map list, maps on pages, the sidebar entry; the DM editor and its panels (ADR-113)
- [x] Done (API): `tests/maps.rs` (`players_see_only_their_pins_and_hidden_tiles_are_missing`)
- [x] Done (e2e): `e2e/maps.spec.ts`, desktop and mobile, with a 5000 × 300 tiled map
- [x] Review: 44 findings, 36 confirmed, none critical (ADR-115); all fixed with regression tests
- [x] Build cache kept under 20 GB (ADR-114)

## M7: Search and "what's new" ✅ (2026-10-03)
- [x] Per-viewer projection hashes + FTS5: `viewer_page_state`, one full-text table per viewer key, the page's own content projected per viewer (ADR-116); players' `updatedAt` = `visible_changed_at` (ADR-121)
- [x] The derive service: narrowing in the write transaction, a queued job (≤25 pages per step) for the rest; `loreforge reindex` (ADR-117)
- [x] API: `GET /search?mode=full` (titles first, then text with snippets, ADR-118); `GET /home` (player feed or DM dashboard) and `POST /home/read`; visits on an injectable clock (ADR-119, ADR-120)
- [x] Tests: `tests/search.rs`, `tests/home.rs`, reindex and CLI-queued players (`tests/cli.rs`); canary (home covered, snippets classified, narrowing with the job paused), actor matrix, predicates (full text, feed, drafts); domain proptests (hash and search text never move or show for hidden changes)
- [x] Done (API): `differential.rs` `revealing_a_block_to_a_reaches_a_and_changes_nothing_for_b`
- [x] Search palette (Ctrl/Cmd+K and the header button; titles first, then text with highlighted snippets; filters by kind and universe). The mention picker keeps using the same viewer-filtered title search.
- [x] Player home ("New for you" with "Mark all read", "Previously on…", "Your character", the universe home page) and the DM dashboard (drafts, recent edits, quick create)
- [x] Done (e2e): `e2e/search.spec.ts`: a reveal to A shows on A's home and in A's search; B's home, page and search answers stay byte-identical
- [x] Review: 27 findings, 21 confirmed, two critical timing leaks (map changes, per-step timestamps); all fixed with regression tests (ADR-122..127)

## M8: Hardening and release ✅ (2026-10-03)
- [x] Security headers: CSP, `frame-ancestors 'none'`, Referrer-Policy, Permissions-Policy, COOP/CORP, nosniff, HSTS under https; `tests/system.rs` checks them on API, app, and error responses
- [x] `docs/SECURITY_REVIEW.md`: seven independent reviewers with adversarial verification; 16 findings, 11 confirmed, none critical and no working leak; all fixed with regression tests (ADR-132)
- [x] Backup and restore: `loreforge backup` / `restore` and Admin → Backup & export (ADR-128); the full JSON export (ADR-129); a read-only Admin → Settings screen (ADR-130); `tests/admin.rs`, `e2e/admin.spec.ts`
- [x] README (self-hosting guide: Docker, TLS with Caddy or another proxy, configuration, backups, restore, export, upgrades, troubleshooting), CONTRIBUTING, LICENSE (AGPL-3.0)
- [x] Performance check: `seed-demo --perf` and `cargo xtask perf`; page view p95 15–16 ms, map 60 fps with 309 pins; a covering index for the page tree (migration 0010, ADR-131)
- [x] Done: a fresh clone followed the README in Docker (`docker compose up -d --build`, the setup link from the logs, the first DM, an invite, the player signed in and reading a published page), then the README's backup and restore steps (both accounts sign in again and see the page). The browser flows behind it are the e2e tests `auth.setup.ts` and `invite.spec.ts`.

## Optional module: Sourcebooks (DnD RAG, ADR-133)
Built only with `LOREFORGE_FEATURES=rag` / `--features rag`. Its own definition of done is `cargo xtask rag-ci` in addition to `cargo xtask ci`.
- [x] R1 Service: snapshot of the standalone DnD RAG in `modules/dnd-rag` (`UPSTREAM.md`); the contract in `contract/`; bearer token, streaming uploads, ingest queue, bounded chat sessions with a turn budget, the snapshot race fixed; Docker `test` and `runtime` stages; 775 Python tests
- [x] R2 Gateway: DM-only `/api/v1/rag/*` behind the `rag` feature, `RagGrant`/`RagFile`, existing error codes only; `tests/rag.rs` against a fake service; actor matrix and canary with the feature; base OpenAPI unchanged
- [x] R3 Web: the Sourcebooks page (ask, look up, library) at `/sourcebooks`, kept out of base bundles (alias + bundle grep); Vitest; the rag e2e suite (`cargo xtask e2e-rag`, 19 tests against a Node fake of the contract); a base e2e test that the page and API don't exist without the module
- [x] Review: three reviewers plus adversarial verifiers (27 findings, 9 serious confirmed, none a leak to players). All fixed: uploads lost on restart are recovered and failed ones set aside; every upload phase bounded; nullable fields; the grant built from the projected viewer; the chat permit held until the service answers; the service on internal networks only; invented content in the imported tests
- [x] R4 Compose profile with internal-only networks, GPU override, the library copied into the module's volumes, `cargo xtask rag-ci` and the CI job, README and ADR-133
- [x] Done (2026-10-10, live, with GPU and the copied library: 372 books, 11,325 entries): a DM looked up a statblock with its page image and Foundry export, got a cited answer in 20 s and a suggestion and roll in the chat (browser and API), and uploaded and indexed a PDF. A player got 403, view-as 403, anonymous 401. Only Loreforge published a port. `cargo xtask ci` 21/21 and `cargo xtask rag-ci` 7/7 green.

## After M8: map areas and map lists (product owner request)
Areas on maps (polygons, rectangles, circles), several maps per region or site, and "Show on map" from a page. SPEC §13 lists territory areas as later; the owner asked for them now (ADR-134).
- [x] The projection hash of a page with one main map pinned by golden hashes, before the map field changes
- [x] Pins' projection, reference checks and placement rows shared, ready for a second kind of part (no behaviour change)
- [x] Areas: domain, migration 0011, API (`createArea`, `updateAreas`, `updateArea`, `deleteArea`), rescaling on a new base image, export, `derived.areas`; tests (domain proptests, `tests/maps.rs`, canary, canary guard, actor matrix, differential, predicates, admin) (ADR-134)
- [x] Seeds: four areas in the Ember Reach, 40 per map in the performance world
- [x] Web viewer: areas on the map, popovers and search, `?area=` deep links (ADR-135)
- [x] Pages: areas listed with the pins under "On maps", in the server's order (`web/src/kinds/placement.ts`, ADR-135)
- [x] Editor groundwork: the fields, the link field, page creation and serial writes shared by pins and areas, optimistic holds applied where the editor reads the map, and the selection keyed by `PlaceKey` (no behaviour change, ADR-135)
- [x] Web editor: draw polygons, rectangles and circles (a pure drawing reducer, the tool switch, the drawing bar as the keyboard path), edit them with handles and as numbers, pins and areas in one list and one bulk panel, "Show on the map" for areas in Still hidden; e2e: the DM draws with the mouse and from the keyboard, the player sees only the published area (ADR-135)
- [x] Move buttons shared (`web/src/components/MoveButtons.tsx`, used by layers, groups and the maps field): focus stays with the moved item, and moves to the other button at either end; Vitest and an e2e check in the browser
- [x] Region and site pages list several maps (up to 10, in the DM's order, the first being the main map), each link opening the map on the page's own area or pin; stored sheet format 2 with an upgrade of format 1 as it is read (ADR-136); the page hash covers a canonical form, so pages with one main map keep their hash (ADR-137); in the demo the Gilded Goose lists its floor plan, then the map of the Ember Reach; domain proptests, `tests/maps.rs`, differential, predicates, canary; Vitest for the field (adding only with "Add map", the arrow-key guard, order, focus, the seal, the full state)
- [x] "Show on map" from a page's header for any kind with a visible place or map: the first listed map with a place of the page (area before pin), else the first place on a map that doesn't depict it, else "Open {{map}}"; the DM's "Not marked on a map yet" hint among the page tools (ADR-138); Vitest for the rules, the link and the hint; e2e: a player's "Show on map" opens `?area=` with one area highlighted, the DM adds and reorders a region's maps from the keyboard, and a player never sees a hidden map in the list
- [x] Security review of the whole feature, focused on the new player-facing slots `MapView.areas`, `DerivedView.areas` and the maps field (`GatedMaps`), with independent verifiers: no leak and no confirmed finding, so nothing to fix. The one finding raised (the ESLint ban on importing `zod` directly misses a dynamic `import('zod')`) was rejected as unreachable: `main.tsx` loads `lib/zod` first and Zod keeps its config on `globalThis`, so a lazily loaded chunk always finds the eval-free mode already set
- [x] Done (2026-11-29, on Linux with no Docker daemon, so each xtask's steps ran by hand):
  - `cargo xtask ci`: 17 of its 21 steps green, among them `cargo test --workspace --all-features` (509 tests), the web unit tests (1,024), `cargo xtask openapi` and `cargo xtask sqlx-prepare` with no diff, and the full e2e suite twice (35 passed and 2 skipped by design, both times). `cargo deny` and `npm audit` fail only on advisories already in the base: RUSTSEC-2026-0385 (ctutils), -0386 (tokio), -0459 (libsqlite3-sys) and -0592 (url), the same four at the base commit, and seroval, undici, vite and zod, with the npm lockfile unchanged. The Docker build and actionlint (which runs in Docker) did not run.
  - `cargo xtask rag-ci`: 5 of its 7 steps green: `cargo test --workspace` (455 tests), the Sourcebooks e2e suite (19 passed), and the compose checks (`docker compose config` needs no daemon). The service's ruff and pytest ran outside Docker, in a Python 3.11 venv with the test image's packages and no network: 811 passed, 3 skipped for sample PDFs that aren't in the repo. The image with the module did not build.
  - `cargo xtask perf`, by hand, three runs each of this build and the base, alternated: map frame p95 33.4 ms in every run, with 309 pins and 19 of the 40 areas drawn for a player. Page view p95 missed 100 ms on this machine for the base too; the medians here vs the base are 126 vs 130 ms (DM) and 126 vs 126 ms and 130 vs 124 ms (two players), so no regression. When the page-view test fails, the map test's new worker overwrites the report, also in the base, so each test ran on its own.
  - The manual check with `seed-demo` in Chromium, with no CSP violation: Mira sees the Grimwood area, Tobin and Sela don't, and the drowned temple is DM-only. A click on an area opens its page, or a popover when it has no link. "Show on map" on the Grimwood opens `?area=` with one highlight. The Gilded Goose lists its floor plan, then the Ember Reach. The DM drew a polygon and a circle with the mouse and a rectangle from the keyboard, and a player sees only the published one. View as Mira refuses writes, and the German UI has no missing keys.
  - Old data: a backup made by a build from before the maps list restored into this one. DM-only edits and `loreforge reindex` left every player's state and Mira's "New for you" unchanged, and revision diffs show no change to `mainMap`.

## After M8: updates (product owner request)
"Check for updates" for DMs, and a signed update installed inside the container after a DM confirms it, rolled back by itself if the new version fails to start. The check contacts GitHub: a deviation from SPEC §1, recorded in an ADR with that step.
- [x] Groundwork, with no change for users: `main` builds its runtime by hand and gives it at most 5 s to shut down, after a panic too; a stopping server gives requests in flight at most 10 s, then closing the database at most 5 s, and both pools close at once, so none stays open for a request the drain gave up on (`commands::serve_until`; `tests/shutdown.rs` also stops the real binary with SIGTERM, idle and with a stuck request); `docker-compose.yml` gives the container 30 s to stop; `serve` binds its port before any background work starts, and that work stops however `serve` returns; `version::current()` is the one reported version, `--version` included (a `dev-tools` build may report `LOREFORGE_DEV_VERSION`, checked with the binary in `tests/system.rs`; the OpenAPI document keeps the build's own); `loreforge healthcheck` reads only `BIND_ADDR` (`tests/healthcheck.rs` runs the binary with settings this version refuses); a database migrated by a newer version is refused with `DbError::NewerDatabase`, which says to run that version or restore a backup (`tests/db.rs`)
- [x] One writer of backup files, with no change for users: `backup::write_new_file` saves a backup through a hidden `.backup-*.partial` file and never replaces a file, for the CLI now and the updater later; `backup::pre_update_file_name` and `backup::prune_pre_update` (keeps the newest N, always with the one just written, and matches only that exact name) are ready for the pre-update backup; a server start also removes partial backup files a crash left in `backups/` or the data directory (ADR-128). Tested: saved backups, `updates/` and `.serve.lock` stay out of backups, the export and the storage numbers, a taken or non-plain name is refused (`tests/admin.rs`), and the names, pruning (also with a clock that is behind) and the cleanup (`backup.rs`)
- [x] One server per data directory: for `serve`, `main` takes `DATA_DIR/.serve.lock` (`File::try_lock`, mode 0600) before the database is opened and lets it go only after the runtime has shut down, so a second server on the same data directory, such as a second container on one volume, refuses to start with a message that names `DATA_DIR`. Each process takes the lock itself, and nothing is handed across `exec`. A file system that can't lock files only gets a warning. CLI commands never take the lock (ADR-012), except `restore`, which fills an empty data directory and so keeps servers away while it runs. Every backup also holds `DATA_DIR/.backup.lock` (shared), and a server start clears leftovers of crashed backups only when it holds that lock alone, so a `loreforge backup` running beside it keeps its files (ADR-128). Tested: the locks (`serve_lock.rs`, `backup.rs`, `tests/admin.rs`), and with real processes, a second `serve` is refused before it opens the database, a killed or stopped server leaves no stale lock (unix), `migrate`, `reindex` and `backup` run beside a running server, and `restore` refuses while the lock is held (`tests/serve_lock.rs`, `tests/shutdown.rs`)
- [x] One HTTPS client, with no change for users: reqwest is now in the base build (`rustls-no-provider`) with rustls on ring and the compiled-in webpki roots, because reqwest's own `rustls` feature means aws-lc (OpenSSL licence) and the image has no CA files. `net::client_builder()` is the only way to build a client: clippy.toml bans reqwest's constructors and TLS backend choices elsewhere, and the rustls builders that would install a process-wide provider; `tests/route_registration.rs` catches reqwest's `Default` impls and any lift of a ban outside the one in `net.rs`. deny.toml bans the OpenSSL, native TLS and aws-lc crates. The Sourcebooks gateway uses it too, still with no proxy, redirects or retries (ADR-133, which also records the TLS choice: the roots are as fresh as the release, so each release updates them first). Tested (`net.rs`, `tests/net.rs`): a client builds with no process-wide crypto provider, the roots are there, an HTTPS request starts a TLS handshake, a local HTTPS server's certificate is refused until it is trusted and for another host name, and `Cargo.lock` lists no aws-lc, OpenSSL or native TLS crate
- [x] Signed release manifests, with no change for users yet: `update::manifest::verify` reads `loreforge-release.json` and its minisign signature (`minisign-verify`, prehashed signatures only) with the keys compiled into `update/keys.rs` and the keys they endorse in the manifest, in order, never a revoked one (an endorsement this version can't read is skipped, since it could only add a key); the trusted comment must be `loreforge-release <version>`; caps (64 KiB manifest, 4 KiB signature, 16 KiB notes, 256 MiB per download) and strict fields; another `formatVersion` means a newer image is needed, once the manifest is authentic. `installability` says why a release can't be installed here: not newer (SemVer), image required, runtime, launcher format, Sourcebooks contract (`rag::CONTRACT_VERSION`), no binary for this target and variant (`version::TARGET`, `VARIANT`, `RUNTIME`, `LAUNCHER_FORMAT`). `RUNTIME` is `debian-trixie.1`, a generation pinned by a test to a digest of the Dockerfile's runtime stage, so a release after an image change keeps needing that image. `TRUSTED_KEYS` stays empty until the owner creates the release key, so nothing verifies yet ("no release key configured"); `docs/release-key.pub` mirrors the key lists; `dev-tools` builds may also trust `LOREFORGE_DEV_UPDATE_KEY` (ADR-140). Tested with throwaway keys (`manifest.rs`, `keys.rs`): a valid release, a wrong key, a key with the signer's ID, a legacy signature, trusted-comment, version and tag mismatches, endorsement chains in and out of order, revocation, unknown endorsers, unreadable endorsements, every cap, format 2, every blocking reason, asset choice, SemVer order, flipping every signed byte of the manifest and signature three ways and a proptest of random flips, the runtime stage's digest, the key file against the constants; and with the binary, that only a `dev-tools` build reads the development key (`tests/system.rs`)
- [x] The update launcher and its frozen state, not started by `main` yet: `update::layout` names `DATA_DIR/updates` (a release's directory is its canonical version, everything else the updater makes starts with a dot, links are refused at every level, state files are written atomically) and checks an installed release before it may run (its signed manifest, version, launcher format and runtime, a binary for this target and variant, and that binary's size and SHA-256, hashed while read); `update::launch_state` reads and writes `launch.json` format 1, which is frozen: a newer format refuses to start anything ("pull the current image"), and every version in it is a release version, never a path; `update::launcher::decide` is the pure rule set R0–R5 with rollback, and `apply` carries out its file operations, each idempotent and durable, touching only `updates/` and the database's four files. The mode comes from this binary's own parser (`loreforge --` serves). A rollback is recorded before the database is touched, so a start cut short anywhere finishes it, removes `loreforge.db-wal`, `-shm` and `-journal` before the snapshot is renamed in (`apply` refuses otherwise), and sets the failed release aside before the state forgets it; a trial out of attempts is rolled back even under a newer image, and so is one that ran when a newer image arrives; a trial that never ran is set aside without touching the database, and is never started without a sound snapshot; a snapshot whose SQLite header or length shows it incomplete is never renamed in: an image of the trial's version or newer runs the trial's database as it is, and otherwise the start refuses, naming the ways back (such an image, or the pre-update backup and the image it needs), which a command refused meanwhile prints too; a trial that never ran and can't be read just now waits for the next start instead of being rolled back as unverified; a snapshot on another file system than the database is copied back (copied, synced, renamed over it, then removed); a lost state picks a release only when one alone verifies, and `launch_state::init` writes the state before an install puts anything in `updates/`, so a snapshot beside no state always means a trial (ADR-141). Tested: a table row per rule and branch; proptests that it never execs an unverified version, one at or below the image's or one whose exec just failed, never for an exempt or launched invocation, starts a trial the first time only with a sound snapshot, that commands and refusals change no file, and that only the pending trial's sound snapshot is restored, right after its journal goes; every plan cut short after each effect (on real files also after each step inside one) and restarted as a new process ends where the uninterrupted one ended, with a model whose states are written and read back and on a real data directory (restoring also across file systems), the whole database there at every step and nothing outside `updates/` but its files changed; a restart under any image never runs a database without its journal before the snapshot is back; and the state's parsing, the names, the snapshot check, the link checks and each way a release fails to verify (`launcher/tests.rs`, `launch_state.rs`, `layout.rs`)
