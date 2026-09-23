# Build brief — "Loreforge": a self-hosted, open-source campaign wiki in the spirit of WorldAnvil

"Loreforge" is a working name. Keep the product name in one constant so renaming is trivial.

You are the lead engineer; I am the product owner. This brief is the source of truth. Read all of it before you start.

---

## 0. How to work

1. **Greenfield.** This is a fresh project: scaffold everything from scratch per §2 and don't reuse code from any earlier attempt. If the working directory contains anything besides this brief, a README, a LICENSE or git metadata, stop and ask me before touching it.
2. **Create and maintain these docs:**
   - `docs/SPEC.md` — this brief, verbatim (if it isn't in the repo already).
   - `CLAUDE.md` — at most ~150 lines: build/test/run commands, repo map, the invariants of §4 verbatim, coding conventions, and a step-by-step recipe "How to add a page kind".
   - `docs/DECISIONS.md` — short ADR-style entries for every non-obvious choice.
   - `docs/PROGRESS.md` — milestone checklist, kept current.
3. **Plan, then build.** Present your plan for the milestones in §12 and wait for my approval before writing code. Afterwards, work through the milestones in order. Stop to ask only when you are blocked or a decision would be expensive to reverse; otherwise decide, log it in DECISIONS.md and keep going.
4. **Current APIs, not memory.** Use current stable versions. TipTap, Tailwind, TanStack, SQLx, Axum and Leaflet/react-leaflet all move quickly — check their current docs/changelogs before relying on an API. Commit lockfiles.
5. **Definition of done for every milestone:** `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`, frontend lint + typecheck + unit tests, the milestone's Playwright tests, the leak-canary suite (§11), and a successful Docker build. Then update PROGRESS.md, commit (conventional commits) and give me a five-line summary plus how to try it.
6. **Scope discipline.** Build only what §12 lists. §13 is out of scope — but don't make choices that would block it.

---

## 1. Product

A self-hostable wiki for one tabletop group: a Dungeon Master (DM) and their players. The DM documents the world and the campaign; every player has their own account and sees exactly what the DM has revealed to them.

Core promises:
- The DM controls visibility down to a single paragraph, sheet field, relationship or map pin — per player if needed.
- Dedicated, typed sheets for **Characters**, **Regions** and **Sites**, plus generic articles and session logs.
- Interactive maps: the DM pins points of interest; clicking a pin takes the player to the linked wiki page if it is available to them.
- Fully self-hosted: one container, SQLite, local file storage, no external services, no telemetry.

Non-goals for v1: public publishing, multi-tenant hosting, monetization, virtual tabletop/combat, real-time co-editing, plugin systems, user-definable schemas, any dependency on email.

License: AGPL-3.0-or-later.

---

## 2. Stack

**Backend** — Rust (stable, edition 2024), Cargo workspace:
- `crates/domain`: pure logic — audiences, viewers, page kinds and sheets, relations, rich-text model, visibility projection, map model. It must not depend on axum, sqlx or tokio (enforced by Cargo).
- `crates/server`: Axum HTTP API, SQLx repositories, services/use cases, background jobs, asset processing, CLI (clap), config.
- Libraries: Axum on Tokio with tower-http (request tracing, compression, security headers, body limits), SQLx on SQLite (WAL, `foreign_keys=ON`, busy timeout, embedded migrations, compile-time-checked queries with committed offline data; make sure the linked SQLite has FTS5), serde (camelCase JSON), UUIDv7 ids, argon2, tracing, thiserror, clap, utoipa + utoipa-axum (OpenAPI 3.1), rust-embed (serves the built SPA with history fallback), `image` for thumbnails and tiles (libvips only if memory demands it — record the decision), tower_governor for rate limiting.
- API: REST/JSON under `/api/v1` — auth, users, invites, universes, pages (+ relations, revisions, backlinks, tree), assets, maps (+ layers, pin groups, pins, tiles), search, feed, admin (backup/export). OpenAPI document at `/api/v1/openapi.json`. One consistent error shape; no internals in error bodies.

**Frontend** — React + TypeScript (strict) + Vite, single-page app:
- Routing: TanStack Router (type-safe search params help with map deep links). React Router is acceptable if you have a strong reason — record it.
- Server state: TanStack Query. API types and client are generated from the backend's OpenAPI (openapi-typescript + openapi-fetch). Never hand-write DTO types; CI fails if generated code is stale. Query keys include the effective viewer (see "view as player" in §4).
- Editor: TipTap (current major) with React node views for custom nodes.
- Maps: Leaflet (latest version react-leaflet supports) + react-leaflet with `CRS.Simple`.
- UI: Tailwind CSS + accessible headless primitives (Radix; shadcn/ui is fine as a base but restyle it to our own tokens, see §10). Icons: Lucide.
- i18n: react-i18next; ship `en` and `de`. All UI copy — including sheet labels and guiding prompts — lives in locale files.
- Tests: Vitest + Testing Library; Playwright for e2e.
- Reserved for §13: React Flow (@xyflow/react) + elkjs, vis-timeline.

**Why React** (record in DECISIONS.md): TipTap's first-party React node views (interactive secret blocks and page chips inside the editor), React Flow for the later family-tree and relationship graphs, a mature react-leaflet, and a static SPA means production needs no Node runtime — one Rust binary serves everything.

**Why Axum** (record in DECISIONS.md): maintained by the Tokio team, and the tower middleware ecosystem covers tracing, compression, security headers, body limits and rate limiting without custom glue.

**Packaging and ops**
- One binary serves the API and the SPA. Multi-stage Dockerfile (node build → cargo build embedding `dist` → slim runtime), non-root user, `/data` volume (SQLite, assets, tiles), healthcheck on `/api/v1/health`.
- `docker-compose.yml` example, optionally with Caddy for TLS.
- Config via env: `DATA_DIR`, `BIND_ADDR`, `PUBLIC_URL`, `MAX_UPLOAD_MB`, `MAX_MAP_UPLOAD_MB`, `SESSION_TTL_DAYS`, `RUST_LOG`.
- CLI subcommands: `serve` (default), `migrate`, `create-user`, `reset-password`, `backup`, `reindex`, and a dev-only `seed-demo`.
- CI: GitHub Actions running the definition-of-done checks plus cargo-deny/cargo-audit and npm audit.

---

## 3. Accounts, roles, universes

- Two roles: `dm` and `player`. More than one DM is allowed (co-DM); a DM can promote or demote.
- **First run:** if no user exists, the server logs a one-time setup URL with a random token; only that URL can create the first DM. This prevents drive-by takeover of a fresh, internet-exposed instance.
- **Players join by invite:** the DM creates a single-use invite link (expires after 7 days, optional preset display name); the player chooses a username and password. Login is by username; no email required.
- DM account management: rename, deactivate/reactivate (deactivation revokes all sessions at once), one-time password-reset link, promote/demote. Players can change their display name and password and log out everywhere.
- **Universes are first-class.** A universe is a top-level container (a world, plane or setting). Every page and map — and later every timeline event — belongs to exactly one universe. Universes have their own audience (§4). The UI has a universe switcher and an "All universes" view; links across universes are allowed; each universe can designate a home page.
- Assumption (document it): groups are small, at most ~12 players. The per-viewer precomputation in §7 relies on this.

---

## 4. Visibility — non-negotiable invariants (copy verbatim into CLAUDE.md)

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

---

## 5. Content model

### 5.1 Pages
- Common fields: id, universe, kind, title, cosmetic slug (URLs look like `/p/{id}/{slug}`; lookup by id only), summary (≤ 300 characters; used in previews and pin hovers; the editor labels it as visible to everyone who can see the page), portrait/cover image, tags, parent, audience, body (rich-text overview), kind-specific sheet data (§6), created/updated metadata, and a `version` for optimistic concurrency (409 on conflict, with a reload/overwrite UI).
- Tags are DM organization by default; each tag can be marked player-visible.
- Revisions: every save stores a snapshot (coalesce autosaves by the same user within 10 minutes). The DM can diff and restore. Players never see revisions.
- Trash: deletion is soft. A deleted page is treated as hidden for everyone (DMs included) outside the trash view, so its mentions degrade to text and its relations and pin links disappear; restoring brings everything back. Purge after 30 days.
- Kinds in v1: Generic article, Character, Region, Site, Session log.
- Containment via `parent`: Region → Region; Site → Region or Site; Generic → Generic; Characters and Session logs have no parent (they connect through relations). Navigation tree and breadcrumbs use `parent`; for a viewer, a page whose ancestors are hidden hangs under its nearest visible ancestor (or the root).

**How kinds are built (important).** Each kind is an explicit, typed Rust module: a serde sheet struct whose fields and sections are wrapped in `Gated<T>` (value + optional audience), plus validation and projection. A matching frontend module (view + editor) is registered in a small registry. The Rust struct is the source of truth and also exports static field metadata (keys, field types, groups, relation rules) so the UI can reuse shared field components; labels and guiding prompts live in the locale files. No runtime-configurable schemas and no plugin system: adding a kind means adding a Rust module (plus a migration if needed) and a frontend module, following the recipe in CLAUDE.md.

### 5.2 Rich text
- Allowed nodes: doc, paragraph, heading (levels 2–4), bulletList, orderedList, listItem, blockquote, horizontalRule, hardBreak, table/tableRow/tableHeader/tableCell, and these custom nodes:
  - `pageMention` (inline): attrs `pageId`, `label`. The label is stored as inserted and is what renders; the target's current title and summary appear only in hover previews for viewers who can see the target.
  - `secretBlock` (block container): attrs `audience`, optional `label`. Secret blocks can't be nested.
  - `image`: attrs `assetId`, `alt`, `caption`, `size`.
- Marks: bold, italic, underline, strike, code, highlight, link (sanitized).
- `domain::richtext` provides `validate`, `project(viewer, ctx)`, `extract_text` and `extract_refs` (page mentions, images), all unit- and property-tested.
- Editor UX: `@` and `[[` open a viewer-filtered page picker that can also quick-create a page; a slash menu (`/secret`, `/image`, headings, lists, table); "Make secret…" on a selection; secret blocks styled distinctly in the DM's view with a lock icon and audience chips; mentions of hidden or deleted pages highlighted for the DM; hover previews on mentions in view mode.

### 5.3 Relations
- Stored in one table: source page, target page, kind, optional descriptor (free text such as "older brother"), attitude in each direction (−3…+3, optional; shown as a small meter), since/until (in-world dates), note fields — nicknames & pet names, reason for the relationship, commonalities & shared interests, shared acquaintances, legal status, shared secrets — each with its own audience (shared secrets default to DM-only), and the relation's audience.
- Shown on both pages with direction-appropriate labels. Kinds (with inverses):
  - Family: parent of ↔ child of; sibling of; spouse of; partner of; relative of (use the descriptor, e.g. "cousin").
  - Social: friend of; ally of; rival of; enemy of; mentor of ↔ student of; employer of ↔ employed by; serves ↔ served by.
  - Groups & power: member of ↔ has member; leader of ↔ led by; rules ↔ ruled by; owns ↔ owned by; founded ↔ founded by.
  - Places: born in ↔ birthplace of; died in ↔ place of death of; resides in ↔ residence of; currently at ↔ current location of; works at ↔ workplace of; capital of ↔ has capital; borders (region ↔ region); preceded by ↔ succeeded by.
  - Faith: worships ↔ worshipped by.
  - Custom: free label plus inverse label.
- Each kind declares allowed source/target page kinds and cardinality (a character has at most one "born in", one "died in", one "currently at"). Relation-backed sheet fields (place of birth, residence, ruler, capital…) read and write this table, so there is one source of truth and both sides stay in sync.

### 5.4 In-world dates
`InWorldDate { sort_key: i64, display: String }`, with optional structured input (year, month, day) that computes `sort_key`; `display` is free text ("3rd of Mirtul, 1492 DR"). Used for births, deaths, foundings, sessions and relations. Full calendar definitions are §13.

---

## 6. Sheets (page kinds)

General rules:
- **View mode:** an infobox (portrait + quick facts) beside the article on wide screens, collapsing to the top on phones; then section groups in order; empty fields and sections are hidden; then derived lists (children, relations, maps, sessions, backlinks).
- **Edit mode:** quick facts as a form; section groups as tabs; every prompt is its own rich-text field with a one-line guiding question in the locale files (write original questions — don't copy WorldAnvil's prompt texts); editors mount lazily; every field and section has an audience control (default: inherit); debounced autosave with a visible save state.
- Field types: text, long text, rich text, number, select (with "Other" + custom value), multi-select/tags, list of strings, in-world date, relation (kind, cardinality, allowed targets), image.

### 6.1 Character
- **Naming & header:** display title, honorific/prefix, given name, middle name(s), family name, birth/maiden name, suffix ("the Third"), epithet ("the White"), other names & aliases (list), pronunciation, epigraph quote, portrait.
- **Quick facts:** character type (NPC | player character → linked player account | deity | creature/companion | sentient object), status (alive, dead, undead, missing, unknown, other), species/race (relation or text), ethnicity/culture, sex, gender, pronouns, age, date of birth, place of birth (rel), date of death, place of death (rel), circumstances of death, current location (rel), residence (rel), occupation/class, level or power rating (text), alignment (text with D&D-style suggestions), titles (list), affiliations (rel: member of / leader of), languages (list), height, weight, build, eyes, hair, skin, distinguishing marks.
- **Section groups:**
  - Overview: overview (the page body).
  - Appearance: general physical condition, body features, facial features, identifying characteristics, physical quirks, special abilities, apparel & accessories, specialized equipment.
  - Personality: motivation, savvies & ineptitudes, likes & dislikes, virtues & personality perks, vices & personality flaws, quirks, hygiene; plus a traits tag list (ship ~150 curated traits in the locale files; custom traits allowed).
  - Mind & history: personal history, education, employment, accomplishments & achievements, failures & embarrassments, mental trauma, intellectual characteristics, morality & philosophy, taboos, gender identity, sexuality.
  - Social: reign (for rulers), contacts & connections, family ties, religious views, social aptitude, mannerisms, hobbies & pets, speech (voice, accent, catchphrases), wealth & financial state.
  - Divine (only when type = deity): divine domains, artifacts, holy books & codes, symbols & sigils, tenets of faith, holidays, divine goals & aspirations, worshippers (rel).
  - Possessions & abilities: notable items & equipment, spells & powers, skills & stats (free text; statblocks are §13).
  - Relationships: the relations panel, grouped as Family / Friends & allies / Rivals & enemies / Groups / Places / Other, with attitude meters.
  - DM (always DM-only): roleplaying notes (voice, table mannerisms, what they want from the party), secrets & plot hooks, DM notes.
- **Derived:** family (parents, siblings, spouses, children), sessions this character appears in, maps, referenced by.

### 6.2 Region
- **Quick facts:** region type (plane, world, continent, island/archipelago, ocean/sea, lake, kingdom/nation, province/duchy/county, wilderness, forest, mountain range, hills, plains, desert, swamp/marsh, valley, coast, river system, underground/underdark, other + custom), located in (parent region), other names, pronunciation, ruler/governing body (rel), capital (rel → site), population, demonym, peoples & cultures, languages, religions, currency, area/size, climate, terrain, danger level (safe, low, moderate, high, deadly), founded, dissolved/ended, preceded by / succeeded by (rel), borders (rel), main map.
- **Section groups:**
  - Overview.
  - Land: geography, climate & seasons, ecosystem, fauna & flora, localized phenomena (weather, magic), natural resources.
  - People: demographics, culture & traditions, religion, languages & dialects.
  - Power: government & politics, law & order, military & defenses, factions & organizations, foreign relations.
  - Economy & travel: industry & trade, infrastructure, roads & travel routes (travel times, dangers on the way).
  - Lore: history, myths & legends, tourism & reputation.
  - At the table: rumors & adventure hooks, current events.
  - DM (always DM-only): the truth behind the rumors, secrets, DM notes.
- **Derived:** sub-regions and sites (tree), notable characters (born, living or currently here, including descendants), maps depicting this region, pins linking here, sessions, referenced by.

### 6.3 Site
- **Site type** (grouped select; the group decides which section groups the editor shows by default — the rest sit under "More prompts"):
  - Settlement: camp, caravan, hamlet, village, town, city, metropolis, capital, district/quarter/ward, outpost, trade post, fortress/citadel.
  - Structure: castle/keep, tower, palace, manor/house, temple/shrine, monastery, tavern/inn, shop, market, guildhall, library/academy, prison, harbor/docks, bridge, monument, street/square, room, other.
  - Adventure site: dungeon, cave, ruin, lair, tomb/crypt, mine, portal/gate, battlefield.
  - Landmark: natural landmark, magical site, other.
- **Quick facts:** site type, located in (parent region or site), other names, pronunciation, current status (thriving, stable, declining, besieged, occupied, abandoned, ruined, destroyed, hidden, unknown), population, demonym, size, ruler/owner (rel), ruling organization (rel), founded + founder (rel), destroyed/abandoned date, government type, services available (inn, tavern, temple, healer, smith, general store, market, stables, moneylender, library, magic shop, guild office, shipyard, other), notable NPCs (rel), factions present (rel), danger level + level range (adventure sites), exploration status as the party knows it (unknown, rumored, visited, cleared), main map / floor plan.
- **Section groups:**
  - Common: overview, sensory impressions (sights, sounds, smells), architecture, history, tourism & reputation, rumors & hooks.
  - Settlement: demographics, government, defences, industry & trade, infrastructure, districts, assets, guilds & factions, points of interest, geography, natural resources.
  - Structure: purpose/function, design & layout, entries & exits, denizens, contents & furnishings, valuables, hazards & traps, special properties, alterations over time.
  - Adventure site: origin & purpose, entries & exits, denizens, encounters, hazards & traps, treasure, special properties.
  - DM (always DM-only): secrets, DM notes.
- **Derived:** sub-sites (districts, buildings, rooms), characters here (living, currently here, working here), maps depicting it, pins linking here, sessions, referenced by.

### 6.4 Session log
Session number, real-world date, in-world date range, attendees (player accounts) and PCs present (rel), recap (player-facing), highlights & quotes, loot & rewards, DM prep & notes (DM-only), open threads for next time (DM-only by default). Derived: pages mentioned in this session; every mentioned page lists the sessions it appears in. The sessions index is ordered by number, and the latest visible recap shows on the player home ("Previously on…").

### 6.5 Generic article
Title, summary, body, tags, parent. For lore, house rules, handouts and campaign documentation.

---

## 7. Search, backlinks and "what's new"

- **Per-viewer precomputation:** on every save, compute the projection for the DM and for each active player and store `viewer_page_state(viewer, page, projection_hash, visible_changed_at)` plus FTS5 `search_docs(viewer, page, title, text)`. Recompute affected pages when audiences, relations or referenced pages change; rebuild everything in a background job when players join or leave (and via the `reindex` CLI).
- The `updatedAt` a player sees is `visible_changed_at` — edits to content they can't see never touch it.
- **Search palette** (Ctrl/Cmd+K): titles first, then full text with snippets; filters by kind and universe. The mention picker uses the same viewer-filtered backend.
- **Backlinks** ("Referenced by") come from extracted refs with effective audiences — a mention inside a secret block the viewer can't see creates no backlink for them.
- **Player home:** "New for you" (pages whose `visible_changed_at` is after the player's last visit, with mark-all-read), the latest session recap, "Your character" (a visible PC page linked to them), the universe home page. **DM home:** DM-only drafts, recent edits, quick create.

---

## 8. Maps

**Model**
- Map: universe, title, description (rich text), audience, base image, pixel dimensions, optional "depicts" page (a region or site, which then lists the map), optional scale (distance per pixel + unit, for a later measuring tool), default view.
- Layers: *floors* (mutually exclusive alternatives to the base image, e.g. dungeon levels) and *overlays* (stackable, opacity 0–1, e.g. political borders). Same aspect ratio as the base, stretched to its bounds. Each has an audience, a default on/off state and an order.
- Pin groups: name, color, icon, default on/off, audience, order — shown as legend toggles.
- Pins: position in base-image pixels (origin top-left), label, "show label on map", icon (Lucide subset) and color (defaults from the group), short description (restricted rich text: paragraphs, emphasis, links, page mentions), link target (page | map | none), optional floor, optional group, audience.
- Effective pin audience = pin ∩ group ∩ floor ∩ map ∩ universe. Hidden layers, groups and pins are never sent.

**Viewer**
- Leaflet `CRS.Simple`, with one tested utility module for pixel ↔ LatLng conversion. Images larger than ~4096 px get a 256 px tile pyramid generated by a background job with progress; smaller ones use an image overlay. Target: 10000 × 10000 px maps without exhausting memory on a small server, and 500+ pins that stay smooth.
- **Pin click:** if the linked page is visible → navigate to it. Otherwise, if the linked map is visible → open that map (drill-down, with a way back to the parent map). Otherwise → a popover with the pin's own label and description. On pointer devices, hovering a pin whose linked page is visible shows a preview card (title, summary, portrait).
- Legend with floor/overlay/group toggles, pin search, deep links (`/maps/{id}?pin={pinId}` centers and highlights the pin).
- Pages list "On maps" (visible pins linking to them) with a "Show on map" action.

**DM editor**
- Upload or replace the base image (replacing keeps pins at their relative positions); add a pin by clicking; drag to move; a side panel with all pin fields and a page picker; "Create page from pin" (title = pin label, kind defaults to Site, parent = the map's depicted page); multi-select pins for bulk group changes and bulk reveal; manage layers and groups; "view as player" toggle.

---

## 9. Assets

- Upload PNG, JPEG, WebP or GIF with magic-byte validation and size limits; no SVG. Only re-encoded derivatives (thumbnail, display size, map tiles) are served, with EXIF/GPS and other metadata stripped; originals are never served to players.
- Stored under `DATA_DIR` with generated ids; never a user-supplied path.
- Access: maintain `asset_refs(asset, owner, effective_audience)` on every save (portraits and covers, images in rich text — including inside secret blocks — map bases and layers). A player may fetch an asset only if at least one referencing object is visible to them; unreferenced assets are DM-only. Hidden → 404.
- Headers: `Cache-Control: private`, `X-Content-Type-Options: nosniff`, correct content type, ETag.

---

## 10. UX and visual design

- Two situations matter: the DM prepping at a desk, and everyone looking things up on phones and laptops at the table. Optimize for reading and quick scanning: comfortable long-form typography (measure ~65–75 characters), a scannable infobox, unmistakable styling for secret/DM-only content in the DM's view, dark and light themes (dark matters in a dim game room), and full usability on a phone.
- Screens: setup, login, invite acceptance; home (player feed / DM dashboard); navigation sidebar (regions & sites tree, characters with filters, sessions, articles tree, maps); page view; page editor; map viewer; map editor; search palette; admin (players & invites, universes, settings, backup/export); view-as-player switcher and banner.
- Before building UI, write `docs/DESIGN.md`: 4–6 named colors with hex values, typefaces and their roles, a type scale, ASCII wireframes for page view, editor and map view, and three design principles. Ground it in the subject — a campaign codex used at the table — and avoid generic defaults: fake-parchment cream with terracotta, near-black with a single neon accent, identical rounded cards with the same soft shadow everywhere, ALL-CAPS eyebrow labels. Let one element be memorable and keep the rest quiet.
- Quality floor: keyboard navigation, visible focus, WCAG AA contrast, `prefers-reduced-motion`, labelled map controls.
- Copy: sentence case and plain active verbs ("Reveal to all players", "Save changes"). Errors say what happened and how to fix it; empty states invite the next action.

---

## 11. Security and testing

**Auth and HTTP**
- argon2id password hashing. Sessions are random 256-bit tokens, stored hashed, sent as `HttpOnly; Secure; SameSite=Lax` cookies, with sliding expiry and server-side revocation.
- CSRF: reject state-changing requests whose `Origin` doesn't match `PUBLIC_URL`. Rate-limit login per IP and per username.
- Headers: strict CSP (`script-src 'self'`; allow only what Leaflet/TipTap need for styles), `frame-ancestors 'none'`, a sensible `Referrer-Policy`, HSTS when served over TLS.

**Testing**
- Domain: unit tests plus property tests (proptest) for audience intersection and projection — a projection never contains an element whose effective audience excludes the viewer; projecting twice changes nothing; the DM projection equals the stored content.
- API integration tests against a temporary SQLite database for every endpoint, as a DM and as two different players (plus view-as, and a player trying to send `X-View-As`).
- **Leak-canary suite (blocks CI):** seed fixtures with unique sentinel strings in every hideable slot — page titles, summaries, bodies, secret blocks, every section and field, relation descriptors and notes, tags, map titles, layer and group names, pin labels and descriptions, asset filenames. For each player, call every GET endpoint available to players (enumerated from the OpenAPI document) and assert that no sentinel the player isn't entitled to appears in any response body or header. Extend the fixtures whenever you add a hideable field or an endpoint.
- Frontend: Vitest for editor extensions and coordinate utilities; Playwright for the milestone flows below.

---

## 12. Milestones

**M0 — Plan** (no product code). Confirm the working directory is empty (§0), write CLAUDE.md, docs/SPEC.md, DECISIONS.md and PROGRESS.md, and present a milestone plan → wait for my approval.

**M1 — Skeleton and pipeline.** Workspace and crates; Axum server with health endpoint, env config, SQLite with migrations on start, tracing, graceful shutdown; React shell with router, query client, i18n (en/de), theme tokens (dark/light); OpenAPI → TypeScript generation with a staleness check; embedded SPA; Dockerfile and compose file; CI.
*Done when* `docker compose up` serves the shell on port 8080, the health check is green and CI passes.

**M2 — Accounts and auth.** Setup token and first DM, login/logout, sessions, CSRF protection, rate limiting, invites, player registration, deactivate/reset/promote, CLI user commands; screens for setup, login, invite acceptance, account settings and DM player management.
*Done when* integration tests cover every flow — including a deactivated player losing access immediately — and an e2e test has the DM invite a player who then logs in.

**M3 — Visibility core, universes, generic pages.** Audience types, rich-text model (validate/project/extract) and visibility projection in `domain`, with unit and property tests; universes; generic pages with tree and breadcrumbs; TipTap editor with mentions, secret blocks, slash menu and link sanitizing; autosave with optimistic concurrency; revisions with diff and restore; trash; backlinks; view as player; reveal actions; effective-audience indicators; the leak-canary harness.
*Done when* an e2e test shows: the DM writes a page with a secret block for player A; A sees it, B doesn't, and none of B's API responses contain it; a mention of a hidden page renders as plain text for B; the hidden page itself is a 404 for B.

**M4 — Sheets and relations.** Character, Region, Site and Session log kinds (typed Rust modules, per-field and per-section audiences, metadata export, views and editors, guiding prompts in en/de); relations with inverse labels, target and cardinality rules, attitude, notes and audiences; relation-backed fields; containment rules; derived lists; `seed-demo` with a small demo world.
*Done when* a Region → Site → Character chain (born there, living there) with mixed audiences shows correct inverse relations and derived lists for the DM and for each of two players, and the canary suite covers every new field.

**M5 — Assets.** Uploads with validation, derivatives with stripped metadata, `asset_refs`, access checks, portraits and covers, images in the editor (paste, drop, upload) with alt text and captions.
*Done when* a player gets a 404 for an image that only appears inside a secret block they can't see, yet can load the portrait of a page they can see.

**M6 — Maps.** Everything in §8: maps CRUD, tiling job, viewer, pins, groups, floors and overlays, click and hover behavior, drill-down, deep links, "On maps" on pages, the DM editor with quick-create and bulk reveal, view as player on maps.
*Done when* an e2e test shows: the DM uploads a map and adds a pin linked to a player-visible Site plus a DM-only pin; the player sees only the first, and clicking it opens the Site page; a pin linked to a hidden page shows only its own label; tiles of hidden maps and layers return 404.

**M7 — Search and "what's new".** Per-viewer projection hashes and FTS5 documents, the reindex job and CLI, search palette, viewer-filtered mention picker, player home ("New for you", latest recap, your character), DM dashboard.
*Done when* revealing a secret block to player A puts that page into A's feed and makes its text findable by A — and changes nothing for B.

**M8 — Hardening and release.** Security headers; an independent review of every player-facing endpoint against §4 (a subagent with fresh context works well for this), written to `docs/SECURITY_REVIEW.md` with every finding fixed; backup/restore and a full JSON export; README with a self-hosting guide (Docker, reverse proxy with TLS, backups, upgrades), CONTRIBUTING and LICENSE; a performance check on seeded data (5,000 pages, 10 players, 3 maps with 500 pins each): p95 server time for a page view under 100 ms and smooth map interaction.
*Done when* someone can go from the README to a running instance with an invited player on a fresh machine.

---

## 13. Later — don't build now, don't design out

- Timelines (vis-timeline) with one lane per universe; events linked to pages; same audience model.
- Family trees and relationship graphs (React Flow + elkjs), filtered server-side.
- More kinds: organization/faction, item, species/culture, deity/religion, event, quest, handout.
- Player contributions: personal notes (only me / me + DM / whole party), DM-granted edit rights on specific pages (e.g. their own PC) limited to fields fully visible to them, a party journal.
- Maps: text labels, paths and journeys, territory areas, fog of war, a measuring tool, a draggable party marker, map embeds inside pages, custom marker icons.
- D&D 5e statblocks on character pages (DM-only by default), with import from Foundry VTT actor JSON exports.
- Fantasy calendar definitions (months, weeks, moons) driving in-world dates.
- Import (WorldAnvil world export, Markdown folders) and Markdown export.
- OIDC login; optional SMTP for invites and password resets.
