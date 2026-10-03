# Security review (M8)

An independent review of every player-facing endpoint group against the visibility rules (SPEC §4, INV-1 to INV-8) and the auth and HTTP rules (SPEC §11). It ran on 2026-10-03 at commit `4f71099` and covers everything up to M8, including backups, the export and the settings screen. The fixes are in commits `a5534e0` to `513b693`.

## How it was done

- **Reviewers.** Seven reviewers with fresh context, one per endpoint group:
  - accounts and sessions
  - universes and pages
  - sheets and relations
  - assets and maps
  - search and the home screen
  - the HTTP platform and administration
  - the web client

  None had seen the code being written. Each had the rules, the decisions log (`docs/DECISIONS.md`) and read-only access to the code and tests. Each traced every endpoint in its group from the route, through the extractors, services and SQL, to the domain projector. For every endpoint they compared visible, hidden, missing and trashed objects, and objects whose container narrows them. They also tried odd input: filters, pagination, `If-None-Match`, `X-View-As`, full-text syntax and path tricks.
- **Threat model.** The attacker wants to learn anything hidden, or to change anything. "Anything hidden" covers content, titles, ids, slugs, counts, existence, timing, order, sizes, ETags, `updatedAt` and differences between errors. The attackers considered were:
  - a signed-in player, or a former player
  - an anonymous caller
  - a DM viewing as a player, who must get exactly the player's view and be unable to write
  - a malicious site visited by a signed-in DM

  A DM attacking their own instance was out of scope.
- **Verification.** Every finding went to independent skeptics who tried to refute it from the code: two for major findings, one for minor ones. A finding counted only if they couldn't refute it.
- **Fixes.** Every confirmed finding was fixed with a regression test. The test was seen failing without its fix.

## Result

16 findings: 11 confirmed, 5 refuted. **None was critical, and none was a working leak to players in the shipped code.**
- The only major finding was a test gap: nothing proved that narrowing or deleting a relation, or the sheet section that gates it, takes its text out of players' search indexes at once. The code did this correctly, but a regression would have gone unnoticed.
- The other confirmed findings were defense-in-depth gaps. Each needed an unusual precondition or an attacker the deployment doesn't have.

### Confirmed findings, all fixed

| # | Area | Severity | Finding | Fix | Regression test |
|---|---|---|---|---|---|
| 1 | Accounts | minor | A login that read the password hash before a concurrent password change, reset link or CLI reset committed could still issue a session for the old password. | The login re-checks the stored hash under the write lock. | `auth.rs` `a_password_replaced_while_a_login_checks_it_no_longer_signs_in` |
| 2 | Accounts | minor | `X-Forwarded-For` hops that weren't bare addresses (`ip:port`, `[v6]`, `unknown`) were skipped. Behind such a proxy, a client-written entry became the rate-limit key. | Port and bracket forms are parsed. The first hop that isn't an address stops the scan at the last trusted address. The README recommends exact proxy addresses. | `limits.rs` unit tests for ports, brackets and unreadable hops |
| 3 | Pages | minor | A hidden object whose stored content no longer reads back (a session sheet, relation notes, a tree node) turned a visible page's view into a 500. That could tell a player something hidden was attached. | Such rows count as absent for everyone and are logged. A tree node stays as a hidden placeholder. | `relations.rs` `unreadable_hidden_neighbours_leave_a_visible_page_as_it_was`, `content.rs` `an_unreadable_hidden_page_keeps_its_place_in_the_tree` |
| 4, 6 | Sheets, search | major | No test proved that narrowing a relation's audience or a note, deleting it, or narrowing the section that gates it (including Divine) removes its text from players' full-text indexes in the write. | Tests with the derive job paused, checking results, each player's own index and `updatedAt`. | `search.rs` `narrowing_or_deleting_a_relation_takes_its_text_out_at_once`, `narrowing_a_relation_gate_takes_its_text_out_at_once` |
| 5 | Maps | minor | The map's image list for players wasn't filtered by layer audience in SQL. Only the projector kept hidden layers' images out. | The layer predicate is now in the SQL, as for image files. | `predicates.rs` `maps_agree_with_the_visibility_rule` |
| 7 | Platform | minor | A page on another site could make a signed-in DM's browser download a full backup or export, and hold the one download slot. | Both downloads refuse `Sec-Fetch-Site` values other than `same-origin` and `none` with `csrf_rejected`. | `admin.rs` `backups_and_exports_are_never_started_by_another_site` |
| 8 | Platform | minor | A restore revived invites that were revoked after the backup was made. | A restore revokes every invite that was open in the backup and says so. | `admin.rs` `a_downloaded_backup_restores_into_an_identical_instance` |
| 9 | Platform | minor | The export used `SELECT *`, so a credential column added later would have been exported silently. | Explicit column lists per table, checked against the schema. A new column stays out until someone lists it. | `admin.rs` `every_column_of_an_exported_table_is_either_exported_or_skipped`, `a_column_added_later_stays_out_of_the_export_until_it_is_listed` |
| 10 | Web | minor | A DM's save still in flight when the DM switched to view-as was cached under the player's key. The DM projection then showed under the "Viewing as" banner, with DM controls. | Replies are filed under the scope they were sent as. Relation DM tools show only in a DM's own scope. The same fix went into three map writes. | `PageDisplay.test.tsx`, `RelationsPanel.test.tsx`, `BaseImage.test.tsx`, `NewMapButton.test.tsx`, `writes.test.tsx` |
| 11 | Web | minor | The maps list passed a page title as a `<Trans>` value. react-i18next parses values as markup, so a title could add a link (INV-7). Only DMs write titles. | The title is a React child. ESLint allows only self-closing `<Trans>` with `i18nKey`, `t` and `components`. | `MapsIndexPage.test.tsx` "shows the title … never as markup (INV-7)" |

ADR-132 records the behaviour changes.

### Refuted findings

- **Moving a pin out of a group or floor reveals it without an explicit reveal.** Only a DM can do this. The effective audience follows INV-3 exactly (pin ∩ group ∩ floor ∩ map ∩ universe), and the editor shows the effective audience of every pin.
- **A restore brings back invites revoked after the backup.** One verifier refuted this because no documented promise was broken. Another confirmed it (finding 8), and it was fixed.
- **Sign-out leaves the last universe id in local storage** (raised twice). Refuted: no request sends it, and on another account it only fails to match a universe that account can see. It is cleared on sign-out anyway (`session.test.ts`).
- **No test covers the read view's link filter and `rel`.** Refuted as a §4 issue: the server validates and normalizes every link (INV-7). The renderer's filter is a second layer.

## What was checked and found sound

**Accounts and sessions**
- **Tokens.** Session, setup, invite and reset tokens are 256 random bits; only their SHA-256 is stored. Malformed and unknown tokens take the same path.
- **Setup.** The setup token lives only in memory, exists only while no account exists, is single-use and is rate-limited.
- **Sign-in failures.** Unknown, deactivated and credential-less accounts all run argon2 against a dummy hash and get the identical 401. The per-username limit applies whether or not the account exists, so a 429 doesn't show that an account exists.
- **Cookies.** `HttpOnly; SameSite=Lax`; under HTTPS also `Secure` and the `__Host-` prefix. Every sign-in issues a fresh token.
- **Expiry and revocation.** Expiry slides. Sessions end on deactivation, demotion, password reset, password change (except the current one) and "sign out everywhere". Demoting or deactivating an account also voids the reset links and invites it issued.
- **Invites and resets.** Invites expire after 7 days, resets after 24 hours. Both are single-use under the write lock and show only the preset name or the username, and only to the holder of the link.
- **CSRF.** Every unsafe `/api` method needs `Origin` equal to `PUBLIC_URL`, checked before view-as and before any handler runs.
- **DM-only operations** refuse players with the same 403 before any lookup, and anonymous callers with 401. Of two DMs demoting each other at once, exactly one wins.
- **View-as.** A non-DM sending the header gets 400 before the target is looked up, so the header can't be used to probe player ids. The target must be an active player, and every write is refused.
- **Accounts.** Players can't list other accounts, invites or reset links.
- **Input.** Usernames, display names and passwords are validated before hashing. Request bodies reject unknown fields and are size-limited.

**Universes and pages**
- **Lookups.** A page lookup carries universe ∩ page ∩ not-trashed in SQL. Hidden, trashed, missing and malformed ids all get the same 404, and the projector re-checks.
- **The DM block.** Version, audiences, timestamps, authors, secret block audiences, mention statuses, "Still hidden" and relation conflicts are filled only for DMs. Players get only player-visible tags.
- **`updatedAt`** is the viewer's own visible change time. It never moves for changes the viewer can't see (`differential.rs`).
- **Caching.** The ETag is a hash of the exact bytes sent. A 304 is only ever derived from a 200, so a hidden object never gets one. Replies are `private, no-cache` with `Vary: Cookie, X-View-As`.
- **Tree.** Tree, breadcrumbs and child lists show only visible pages, each placed under its nearest visible ancestor. The containment rules keep that placement from implying a hidden page in between.
- **Mentions** of hidden or trashed pages become the stored label, byte-identical to typed text. Previews exist only for visible targets.
- **Backlinks** join the source's live visibility and the slot audience.
- **Derived lists.** Sessions and residents use only what the viewer may see.
- **Lists and filters.** Kind, status and tag filters match only the viewer's projection and player-visible tags.
- **Writes.** Every write is DM-only and re-checks the actor under the write lock. New pages, universes and secret blocks default to DM-only. Audiences may name only player accounts.

**Sheets and relations**
- **Projection.** The DM group is always cleared for players. A field's effective audience is section ∩ condition ∩ page ∩ field. Hidden and empty slots, sections and notes serialize identically.
- **Conditional sections.** Divine and the player-account field are narrowed by their deciding field's own audience, the same way everywhere.
- **Relations.** A relation's effective audience is its own ∩ both pages ∩ both universes ∩ the gates on both ends. A relation with a trashed or hidden end is omitted entirely, and its notes are projected inside its effective audience.
- **Gates** are rewritten in the page's write transaction. A gate change re-derives the related pages at once, which the new tests prove.
- **Account fields** load names only for accounts in the stored sheet, and send them only where the projected sheet shows them.

**Assets and maps**
- **Files.** Asset, thumbnail, image and tile requests run one query carrying the whole visibility chain, then a domain grant check. Hidden, missing, processing and replaced images give the same 404. No disk access happens before the check, and paths are built only from generated ids and checked integers.
- **Pins.** A pin's effective audience is pin ∩ group ∩ floor ∩ map ∩ universe, applied in SQL and re-checked by the projector. A pin linked to a hidden page or map keeps only its own label and description.
- **What players never get.** Audiences, timestamps, processing state, the hidden pages a map depicts, and positions of layers and groups.
- **Uploads** (DM-only). The format is sniffed from the bytes, and SVG is refused. Header limits and a decode memory budget apply before decoding.

**Search and the home screen**
- **Title search** carries the full visibility predicate in SQL and is re-checked by the domain.
- **Full-text search** reads only the viewer's own index. It joins live visibility and applies limits after filtering, so ranking, snippets, counts and the "more" flag come only from the viewer's projection.
- **Query syntax.** Only alphanumeric tokens reach FTS5 (at most 8, each quoted), so no syntax error or column filter is possible.
- **Narrowing is synchronous** for every path that narrows: pages, universes, sections, fields, secret blocks, relations, maps, the trash, purge, deactivation and demotion. The queue stamps the event's own time.
- **The feed, recaps and "Your character"** read only the viewer's state and projection. `POST /home/read` is CSRF-checked and refused under view-as.

**Platform and administration**
- **Type safety.** Only `Projected<T>`, `NoContent`, `AssetFile` and `Download` can be returned. The non-content list is pinned. Errors have fixed bodies, no ETag and `no-store`, and hidden and missing use the same constant.
- **Headers and CSP.** Security headers are on every response, panics included. The document CSP has a per-request nonce and no inline script.
- **The SPA** never percent-decodes paths and rejects `..`, backslashes and colons. Nothing it serves comes from the filesystem.
- **Logs** record paths only; cookies are marked sensitive.
- **Admin endpoints** check the DM before taking the download slot. Under view-as they refuse as for a player.
- **Backups.** `VACUUM INTO` writes into a private temporary directory. The archive holds only what the snapshot names, and links aren't followed. A restore rejects paths that aren't plain, links and unexpected entries.
- **The container** runs as an unprivileged user and ships only the binary.

**Web client**
- **No HTML sinks.** Rich text renders as React elements, and ESLint forbids the HTML sinks.
- **Links.** Links allow only http, https and mailto, with `rel="noopener noreferrer nofollow"`.
- **Snippets.** Snippet markers are split into text and `<mark>`, never parsed as HTML.
- **Query keys** include the viewer (`dm`, a player id, or `as:<id>`), and the headers come from the same scope. The cache is cleared on sign-in, sign-out, any 401 and an account switch.
- **Tokens.** Setup, invite and reset tokens travel in the URL fragment, are removed from the address bar at once, and are sent only in POST bodies.
- **Storage.** Nothing but preferences is stored in the browser. There are no third-party requests and no service worker.

## Accepted residual risks

These are known and deliberate. None reveals hidden content.

- **Creation times in ids.** UUIDv7 ids reveal when a visible object was created (ADR-021).
- **Two quick changes to one page.** If both wait in the derive queue together, they share the later change's time. A player who may see only the earlier change then sees the later time (ADR-123).
- **Plain-http installs.** Session cookies can't be marked `Secure`, and browsers ignore `Clear-Site-Data`. The server warns at startup, and the README says to serve over HTTPS (ADR-028).
- **Username probing with an invite.** The holder of a valid invite link can tell whether a username is taken: accepting answers `username_taken` and leaves the invite unused. The probe needs a valid 256-bit invite, and it shows neither the account's role nor whether it is active.
- **Login throttling from a shared network.** The per-username sign-in limit is keyed by username and /24 (or /64). A player on the DM's network, for example the same Wi-Fi at the table, can keep the DM's sign-in throttled for a while. That is denial of service only. The DM can sign in from another network, and `loreforge reset-password` always works.
- **Search timing.** Title search and "Previously on…" read the universe's whole page list, so their response time grows slightly with the number of pages, hidden ones included. The full-text path reads only the viewer's own index.
- **Images while viewing as a player.** A browser can't send `X-View-As` with `<img>` requests, so images and tiles load with the DM's rights. Their ids come from the player's projection, so what is shown is the same.
- **A broken page's own view.** A page whose stored content no longer reads back still answers 500 for anyone allowed to open it, and so do changes to an unreadable relation. Only an upgrade or a hand-edited database can cause this.

## How the guarantees are kept

- **Types.** Content can only leave the server as a `Projected<T>`, and only the domain can build one. File bytes need a domain grant (`AccessGrant`, `AdminGrant`). Every route goes through `api_routes!`, and clippy bans the raw alternatives.
- **Tests that block CI.**
  - The leak canary plants a sentinel in every hideable slot and calls every GET in the OpenAPI document as each player and anonymously.
  - `canary_guard.rs` fails when a new GET operation or response property isn't classified.
  - The actor matrix runs every operation as the DM, player A, player B, view-as and anonymous.
  - The differential suites check:
    - hidden and missing objects answer byte-identically
    - view-as matches the player byte for byte
    - changes a player can't see leave all of their responses byte-identical
  - `predicates.rs` checks every hand-written visibility predicate against an independent rule.
  - Domain proptests cover projection, "hidden = empty" and non-interference.
- **A review every milestone.** Each milestone was reviewed the same way before it was finished (ADR-074, ADR-103, ADR-109, ADR-115, ADR-127, ADR-132).
