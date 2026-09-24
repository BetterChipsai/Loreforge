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
- [ ] Setup token + first DM
- [ ] Login/logout, sessions
- [ ] CSRF, rate limiting
- [ ] Invites, player registration
- [ ] Deactivate/reset/promote
- [ ] CLI user commands
- [ ] Screens: setup, login, invite acceptance, account settings, player management
- [ ] Actor-matrix harness + canary skeleton
- [ ] JSON body limits per route group (first body-accepting endpoints)
- [ ] Done: integration tests for every flow; e2e has the DM invite a player who logs in

## M3: Visibility core, universes, generic pages
- [ ] Domain:
  - [ ] audiences
  - [ ] rich text (validate/project/extract)
  - [ ] projection, proptests
- [ ] Universes
- [ ] Generic pages: tree, breadcrumbs
- [ ] Editor:
  - [ ] TipTap with mentions, secret blocks, slash menu
  - [ ] link sanitizing
  - [ ] autosave + concurrency
- [ ] Revisions, trash, backlinks
- [ ] View as player, reveal actions, effective-audience indicators
- [ ] Leak canary + differential suites
- [ ] Done: the secret-block e2e for players A/B

## M4: Sheets and relations
- [ ] Character, Region, Site, Session log kinds (en/de prompts)
- [ ] Relations: rules, attitude, notes, relation-backed fields
- [ ] Derived lists
- [ ] `seed-demo`
- [ ] Done: Region → Site → Character chain correct for the DM, A and B; the canary covers every new field

## M5: Assets
- [ ] Upload validation, derivatives with stripped metadata
- [ ] `asset_refs` + access checks
- [ ] Portraits/covers, editor images
- [ ] Done: an image only in a hidden secret block → 404; a visible portrait loads

## M6: Maps
- [ ] Maps CRUD, tiling job, viewer
- [ ] Pins, groups, floors/overlays
- [ ] Drill-down, deep links, "On maps"
- [ ] DM editor
- [ ] Done: the pin visibility e2e; hidden tiles → 404

## M7: Search and "what's new"
- [ ] Per-viewer projection hashes + FTS5
- [ ] Reindex job/CLI
- [ ] Search palette, mention picker
- [ ] Player home, DM dashboard
- [ ] Done: a reveal to A updates A's feed and search, and nothing changes for B

## M8: Hardening and release
- [ ] Security headers
- [ ] `docs/SECURITY_REVIEW.md`, with every finding fixed
- [ ] Backup/restore, JSON export
- [ ] README, CONTRIBUTING, LICENSE
- [ ] Performance check
- [ ] Done: from the README to a running instance with an invited player, on a fresh machine
