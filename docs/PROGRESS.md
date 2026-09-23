# Progress

The milestones come from `docs/SPEC.md` §12. The approved plan is summarised in `docs/DECISIONS.md` and CLAUDE.md.

A milestone is done only when `cargo xtask ci` is green:
- fmt, clippy `-D warnings`, `cargo test`
- web lint, typecheck and Vitest
- Playwright
- the leak canary
- the Docker build

## M0: Plan ✅
- [x] Confirm the working directory is empty (2026-09-22)
- [x] Research current library versions and APIs
- [x] Milestone plan approved by the product owner
- [x] `docs/SPEC.md` (the brief, verbatim)
- [x] `CLAUDE.md`, `docs/DECISIONS.md`, `docs/PROGRESS.md`

## M1: Skeleton and pipeline
- [ ] Compile spike: sqlx 0.9 conventions, argon2 0.6, tower-http 0.7, utoipa-axum route builder, CSP nonce
- [ ] Workspace: domain (purity bans + test), server, xtask
- [ ] Server:
  - [ ] env config
  - [ ] CLI (`serve`, `migrate`, `healthcheck`)
  - [ ] SQLite pools + migrations + FTS5 check
  - [ ] tracing and graceful shutdown
  - [ ] tower-http layers
  - [ ] health endpoint and OpenAPI
  - [ ] embedded SPA
- [ ] `docs/DESIGN.md`
- [ ] Web shell:
  - [ ] router, query client
  - [ ] i18n en/de
  - [ ] theme tokens (dark/light)
  - [ ] generated API client
- [ ] Tooling: `cargo xtask openapi|ci|e2e`, Playwright smoke (desktop + mobile, axe, CSP)
- [ ] Packaging: Dockerfile, docker-compose + Caddy profile, `ci.yml` + actionlint
- [ ] Done: `docker compose up` serves the shell on :8080, the health check is green, CI passes

## M2: Accounts and auth
- [ ] Setup token + first DM
- [ ] Login/logout, sessions
- [ ] CSRF, rate limiting
- [ ] Invites, player registration
- [ ] Deactivate/reset/promote
- [ ] CLI user commands
- [ ] Screens: setup, login, invite acceptance, account settings, player management
- [ ] Actor-matrix harness + canary skeleton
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
