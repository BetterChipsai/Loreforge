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
- **Recovery keys are standing credentials.** Whoever reads a DM's recovery key can set that DM's password once (ADR-157), like someone who reads the password. It is stored only as a hash and shown only when made; a restore keeps it, as it keeps password hashes; demotion and a reset by link or CLI remove it, and the Account page shows its age. Using one shares the account's sign-in rate limit.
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

# Security review: AI agents and the assistant (ADR-144 to ADR-151)

An independent review of everything the AI agent work added: the `/mcp` endpoint and its read, write, publish and map tools, `lf_` tokens, OAuth 2.1 for connectors, the built-in assistant chat, and the DM's chat writes with confirm cards. It ran on 2026-12-03 at commit `eff00cc` (the head of the OAuth work, 81 commits above `origin/main`; two test-only fixes to that work, up to `9a0aee2`, were merged in afterwards) and covers migrations 0012 to 0016. The fixes are in the commits named in the table.

## How it was done

- **Reviewers.** Eight reviewers with fresh context, one per area:
  - MCP read tools and resources
  - MCP write tools
  - publish and map tools
  - tokens and OAuth
  - assistant chat for players and view-as
  - DM chat writes and confirm cards
  - the web client
  - platform and administration

  None had seen the code being written. Each had the rules (SPEC §4 and §11, CLAUDE.md, ADR-144 to ADR-151) and read-only access to the code and tests. Each traced every tool or endpoint in its area from the entry point, through the actor, the services and SQL, to the domain projector. They compared visible, hidden, missing and trashed objects, and they tried odd input.
- **Threat model.** The attacker wants to learn anything hidden, or to change anything they may not. "Anything hidden" covers content, titles, ids, slugs, counts, existence, timing, order, sizes, ETags, `updatedAt` and differences between errors. The attackers considered were:
  - a signed-in player or former player, with or without an `lf_` token or an OAuth grant (read scope only)
  - an anonymous caller
  - a DM viewing as a player, who must get exactly the player's view and be unable to write
  - a malicious site visited by a signed-in user
  - a malicious or prompt-injected model or MCP client, acting with a DM's write-only token or in the DM's assistant chat. Wiki text it reads may try to steer it. It must not change what players see without publish rights or the DM's click.
  - a malicious OAuth client (dynamic registration is open)
  - a stolen or revoked token

  A DM attacking their own instance was out of scope.
- **Verification.** Every finding went to independent skeptics who tried to refute it from the code: two for critical and major findings, one for minor ones. A finding counted only if they couldn't refute it.
- **Fixes.** Every fix has a regression test, and each test was seen failing without its fix, except where the table says "not seen failing". A check pass after the first round found two fixes that stopped short (S4 and S15), and they were fixed again.

## Result

33 findings were raised. 25 were confirmed (two of them are one finding, raised by two reviewers: S10 and S23) and 8 were refuted. **None was critical, and none was a working leak of hidden content to a player.**
- Two were major.
  - S17 was a real gap: a write-only token, or the chat without a click, could move a page that players can't read and so change where players see the pages below it. It revealed nothing hidden. It changed what players see without publish rights.
  - S20 was a test gap: nothing covered a hidden-parent move or what a confirmed card may widen.
- The other 23 were minor: defense-in-depth gaps, test gaps and small availability issues.
- Five findings are only partly fixed (S1, S7, S18, S20, S22). One needed no change and is accepted (S25). The table says what remains.

### Confirmed findings, all fixed

"All fixed" holds except where the last column says what remains: S1, S7, S18, S20 and S22 are partial, and S25 needed no change.

| # | Area | Severity | Finding | Fix | Regression test |
|---|---|---|---|---|---|
| S1 | MCP read | minor | The rate limit was per token. Twenty tokens gave twenty times the budget for expensive graph calls. | A per-account limiter (240 a minute, burst 120) is checked after the per-token one (`ecfeebd`). Partial: no in-flight cap and no weighting of graph calls. | `mcp.rs` `many_tokens_of_one_account_share_one_allowance` |
| S2 | MCP read | minor | Wiki text and display names reached a DM's agent with no "this is data, not instructions" guidance. The in-app chat had it. | The server instructions and every prompt say that wiki text, names and tags are data, and that audience changes need the person's own message (`f3c1a60`, ADR-144). Display names are not quoted. | `mcp.rs` `initialize_and_the_tool_list_follow_the_token`, `every_prompt_says_new_content_starts_dm_only` |
| S3 | MCP read | minor | One unreadable neighbour made `explore_links` and `find_connection` fail for the whole walk. | The walk skips such a node, logs it and doesn't offer it again (`f3c1a60`, ADR-145). | `mcp.rs` `a_linked_page_that_does_not_read_back_is_left_out_of_the_graph` |
| S4 | MCP write | minor | `set_sheet_fields` left an agent's text at the kind's default audience. Revealing the page later showed it unreviewed. | On a page players can't read yet, every slot an agent writes is pinned to Dm, also one that already had a wider audience (`ccaa389`, `7d740e1`, ADR-146). On a live page the live-page rule applies instead. | `mcp.rs` `a_first_sheet_value_is_pinned_dm_only_so_a_reveal_shows_nothing_unreviewed`, `an_overwritten_sheet_slot_is_pinned_to_the_dm_so_a_later_reveal_hides_it`; domain `set_fields_dm_only_pins_first_values_to_the_dm` |
| S5 | MCP write | minor | `trash_page` and `delete_relation` on content players can read needed no publish scope. | Both return the publish refusal for any actor without publish rights (`ccaa389`, ADR-146). In the chat that becomes a card. | `mcp.rs` `trash_page_hides_the_page_and_only_a_dm_restores_it`, `deleting_a_relation_players_can_see_needs_the_publish_scope` |
| S6 | MCP write | minor | The right to widen came from the scopes read when the request started, not the live ones read under the write lock. | `begin_agent_write` returns the live scopes and the actor is built from them (`ccaa389`). The test narrows the scopes before the call. It doesn't hold the writer, so the race itself isn't exercised. | `mcp.rs` `a_write_after_the_scopes_narrowed_cannot_widen_with_the_old_ones` |
| S7 | MCP write | minor | Markdown parsing and merging ran while the single writer lock was held. | One `set_sheet_fields` call may carry at most 256 KiB of text, checked before the lock is taken (`ccaa389`). Partial: parsing still runs under the lock, and a page body is limited only by the per-field cap. | `mcp.rs` `one_call_cannot_send_more_sheet_text_than_a_field_may_hold` |
| S8 | MCP write | minor | `update_relation` kept the audience of a note slot that already had text, so a later reveal showed the new text. | An agent's note text always pins the slot to Dm (`ccaa389`, ADR-146). | `mcp.rs` `overwriting_a_relation_note_pins_it_dm_only_so_a_reveal_shows_nothing_unreviewed` |
| S9 | Publish and map | minor | A write-only token could edit a pin or area that only its group, floor or map held back. Revealing the container later showed the edit. | After the live-part check, the edited part's own audience is set to Dm (`3193230`, ADR-148). Parts players can see are still refused. | `mcp.rs` `a_write_only_edit_of_a_part_held_back_by_its_group_is_not_shown_when_the_group_is_revealed` |
| S10, S23 | Tokens, platform | minor (reported major) | A restore brought back an `lf_` token revoked after the backup, with its write and publish scopes. Revoking deletes the row, so nothing marked it as revoked. | A restore deletes every token row, `lf_` tokens and OAuth grants (`4f7d626`, ADR-151). | `oauth.rs` `a_restore_does_not_bring_back_tokens_oauth_grants_or_pending_codes` |
| S11 | Tokens and OAuth | minor | The access token a refresh replaced took the new token's wider scopes during the five-minute overlap. | The grant stores `prev_access_scopes` (migration 0016, edited in place). The replaced token gets the intersection of its own scopes and the new ones (`4f7d626`, ADR-151). | `oauth.rs` `a_narrowed_access_token_stays_narrow_after_a_wider_refresh_replaces_it` |
| S12 | Tokens and OAuth | minor | The connected-apps list showed only the first redirect host of a client. A malicious client could list a harmless host first. | The list names every distinct host the client registered (`4f7d626`, ADR-151). The grant doesn't record which URI the code went to. | `oauth.rs` `the_connected_apps_list_names_every_host_the_client_registered` |
| S13 | Chat, DM writes | minor | A confirm re-resolved the player names of a `set_audience` call, so the click could reach other people than the card named. | The card stores the call with the players resolved to ids. Confirm runs by id, and the tool refuses ids that are no longer active players (`3fac584`, ADR-150). | `chat_writes.rs` `a_card_naming_players_reaches_those_players_even_if_names_change_before_the_click` |
| S14 | Chat, DM writes | minor | Cards for `update_page`, `set_sheet_fields` and `restore_revision` showed no content, so the DM confirmed blind. | A card shows a capped excerpt (60 characters each) of the text the call would write. The model's confirm notice doesn't get it (`3fac584`, ADR-150). | `chat_writes.rs` `a_refused_edit_of_a_live_page_becomes_a_card_that_changes_nothing_until_confirmed`; domain `a_card_shows_a_capped_excerpt_of_what_would_be_written`; `chat_write_sweep.rs` |
| S15 | Chat | minor | The waiting event gave a player the global queue position, so a player could tell whether the DM or anyone else had a turn running. The first fix attempt called this by design. | A player's waiting event carries no position (always 0), and the chat says only "Waiting for the assistant." Players pass a one-at-a-time gate before the model queue, so the DM waits behind at most one waiting player (`550cc6a`, ADR-149). A player can still tell the slot is busy. | `chat.rs` `a_players_waiting_event_does_not_show_other_peoples_turns`, `a_dm_turn_goes_before_the_second_player_in_line` |
| S16 | Chat | minor | No test hid a page between two tool rounds of one turn. | A scripted-model test holds a round, hides the page, and checks that the second read finds nothing and the step has no link (`71b01ef`). The code was already correct. | `canary_chat.rs` `hiding_a_page_between_two_tool_rounds_of_one_turn_hides_it_from_the_second_read` |
| S17 | Chat, DM writes | major | Moving a page no player can read changed the tree players see, because its readable children move under the nearest visible ancestor. It needed no publish scope and no card. | A parent change on such a page counts as a live change when a page below it is readable by players. A write-only token is refused, and the chat makes a card (`02257cc`, ADR-150). | `chat_writes.rs` `moving_a_hidden_page_that_players_read_below_waits_for_the_click`; `mcp.rs` `a_write_only_token_cannot_move_a_hidden_page_that_has_pages_players_read_below_it` |
| S18 | Chat, DM writes | minor (reported major) | A confirmed `update_page`, `set_sheet_fields` or `set_tags` runs with publish rights, while the card only said "It touches: text". | The card says that the click applies the whole change as written, including any text, tags or fields it sets for players (`02257cc`, ADR-150). Partial: no per-kind reveal facts, and confirm doesn't fail if the widening differs from the card. The excerpt (S14) and the DM's click are the control. | domain `refusal_descriptions_use_fixed_phrases` (updated; not seen failing) |
| S19 | Chat, DM writes | minor | The `[Wiki notice]` line, which the prompt tells the model to trust, carried a wiki-authored title. | The notice carries only the tool phrase and the verdict (`02257cc`). | domain `a_notice_never_carries_the_wiki_label_of_its_card` (not seen failing), `chat_writes.rs` notice assertions |
| S20 | Chat, DM writes | major (test gap) | Nothing proved that a hidden-parent move is refused or turned into a card, or that a confirmed card can't widen beyond its text. | Tests for the hidden-parent move through the chat and through a token (`02257cc`). Partial: no `chat_write_sweep.rs` row for `parentId`, and no test that a confirm with a different widening set fails, because that check was not built. The players' tree and breadcrumbs aren't compared directly. | the two S17 tests |
| S21 | Web | minor | The router's search codec quoted numeric-looking strings and turned repeated keys into JSON arrays. | Strings are written raw and repeated keys stay repeated keys. Reading keeps the lossless rule for single values (`35e9a72`). | `searchCodec.test.ts` "writes numeric-looking strings raw, without quotes", "passes a repeated key on as it came" |
| S22 | Web | minor | No test that a view-as switch aborts a streaming turn, or that its refresh uses the scope the turn was sent as. | Tests for both (`e3602f0`, `cbbe798`). Partial: the abort test was seen failing. The scope-capture tests were not, because react-query binds the callback when `mutate` is called, so they pass either way and are weak guards. | `useTurn.test.tsx` "aborts the stream on a view switch and refreshes the scope the turn was sent as"; `ConfirmCard.test.tsx` "refreshes the conversation of the view the click was made in…" |
| S24 | Platform | minor | The model server's error lines were logged in full, and may quote the model's raw output, which can hold DM-only wiki text. | The logs carry the status and the length only (`e1fca78`, ADR-149). | `chat_ollama.rs` `the_models_error_text_never_reaches_the_logs` |
| S25 | Platform | minor | The sign-in page also drops cross-origin isolation (COOP `unsafe-none`, no referrer) when reached from the consent flow. | No change. The relaxation is limited to `/login?redirect=/oauth/authorize` and the consent page. The popup must keep its opener for the claude.ai flow, `same-origin-allow-popups` would break that, and the page holds no secrets. Accepted, see below. | `oauth_routes.rs` `the_authorize_page_is_the_spa_with_the_opener_kept_and_no_referrer` (existing) |

ADR-144 to ADR-151 record the behaviour changes as short amendments. No new ADR number was added.

### Refuted findings

- **Tool results have no size cap and no pagination.** Not a security issue. Results come from the viewer's own projection, so their size shows nothing hidden.
- **`narrowedBy` for a secret block in a DM-only group doesn't name the DM group.** The premise was wrong. The section container with `Dm` is already listed.
- **Player names are resolved before the write lock, and deactivation isn't rechecked under it.** The role is rechecked under the lock. Not blocking a deactivated player in an unchanged audience is the rule everywhere (ADR-074).
- **Pruning in `insert_user_message` can delete a pending card.** No path reaches it. A card that can be confirmed is always among the newest rows, because a new message expires pending cards.
- **The model server's HTTP error body is logged raw.** The body (at most 4 KiB) went only to the operator's log and was never returned. The same lens did confirm the NDJSON error line (S24), and the fix covers both.
- **`restore_revision` confirm forces `confirmWidening` without reveal facts.** The card is only made after a refusal, and its text always says the click changes what players see.
- **Cards without a version are confirmed up to 15 minutes later on stale facts.** The stored call names its target and audience, so what runs is what the DM approved. This is staleness, not a gap.
- **A step label stays visible to a viewer who lost access to its target.** The label is a title the same person saw when it happened, and the link is dropped (ADR-149).

## What was checked and found sound

**MCP read tools and resources**
- **Entry.** `/mcp` answers 404 while agent access is off. A missing, malformed, unknown, expired or deactivated token gets the same 401. Each failure counts against the caller's address.
- **Token kinds.** A manual token must have no client and an OAuth token must have one, and an OAuth token is good only for this instance's `/mcp` resource, so one kind's body doesn't work under the other's prefix.
- **Role.** The owner's role is read live. A demoted owner's write scopes fold down to read-only.
- **Viewer.** `viewAs` is for DMs only and the target must be an active player. Tools build the viewer from it and return only projected output.
- **Errors.** A hidden object gives the same `NotFound` as a missing one.
- **Guards.** `canary_mcp.rs` calls every offered tool as each player and as a stranger, and compares what it sees with the REST scan.

**MCP write tools**
- **Write rights.** Write and publish scopes belong to DMs and are checked again under the write lock. Content starts `Dm`.
- **Widening.** Without publish rights, no write widens an audience. The fixes above close the places where a later reveal could expose agent text.
- **Sweeps.** `canary_mcp.rs` runs a write sweep and checks that nothing a player may see changed.

**Publish and map tools**
- **`set_audience`** is the only tool that takes an audience. It needs the publish scope and a DM, and it names players by display name.
- **Map tools** create DM-only parts. Write-only tokens may not touch parts players can see.
- **Sweeps.** The map sweep and the publish sweep show exactly what was revealed and nothing more.

**Tokens and OAuth**
- **Storage.** Token bodies are hashed with SHA-256 before storage.
- **Authorization.** PKCE `S256` is required. Consent is a POST under `/api`, so it carries the CSRF check, and it is refused under view-as.
- **Scopes.** A player can grant only `read`. A person holds at most 20 connected apps.
- **Expired tokens.** An expired access token of a known grant gets the plain challenge and costs the caller nothing against the failure limit.
- **Guards.** The sweeps run again with OAuth tokens, and the OAuth endpoints are checked for content and for secrets from other flows.

**Assistant chat for players and view-as**
- **Viewer.** The chat runs the shared tools in process as the effective viewer. The model sees only the fixed prompt, the person's messages, earlier replies and this turn's tool results.
- **Revocation.** Each tool call is checked again as the viewer, so a page hidden between rounds is gone (S16). Stored steps keep a label but lose the link.
- **View-as.** Chat endpoints refuse view-as, except those named in `writes_only_own_chat`.
- **Guards.** `canary_chat.rs` plants sentinels, runs a scripted model as each viewer, and checks the model's input, the stream and the stored transcript. Its tool guard fails when a read tool isn't covered.

**DM chat writes and confirm cards**
- **Writes.** Chat writes exist only in the DM's own view (`authorize_chat_writes`). The chat actor can't widen, so a publish refusal and every `set_audience` become a stored card.
- **Confirm.** Only `confirm_chat_action` runs the stored call: once, in the DM's own view, for a pending and unexpired card, with the actor checked again under the write lock.
- **Guards.** `chat_write_sweep.rs` drives every refused write of the MCP sweep through the chat and checks that it becomes one card and confirms like a publish.

**Web client**
- **Scope.** A turn is aborted when the view changes, and replies are filed under the scope they were sent as.
- **Rendering.** Chat and card text render as React text, never as HTML (INV-7).

**Platform and administration**
- **Restore.** A restore voids sessions, reset links, authorization codes and now every token.
- **Headers.** The relaxed opener rule applies only to the consent flow, and `frame-ancestors none` still holds.

## Accepted residual risks

These are known and deliberate, or were left by the fixes. None reveals hidden wiki content to a player.

- **The model can still draft hidden content.** A DM's agent or chat reads DM-only text and may copy it into new DM-only text. That is its job. The controls are that new content starts `Dm` and that widening needs publish rights or a click.
- **A confirm is only as informed as its card.** The card shows a capped excerpt, but a confirmed `update_page`, `set_sheet_fields` or `set_tags` applies the whole call. The card doesn't list which parts widen (S18).
- **Prompt injection is bounded, not prevented.** The prompts say wiki text is data (S2). A steered model can still waste a DM's token or chat, and it can propose cards. It can't widen without a publish scope or a click.
- **Per-account limits are coarse.** Many tokens share one allowance (S1), but there is no in-flight cap and no weighting of graph calls. One account can load the server with expensive calls up to that limit.
- **Writer time.** Markdown parsing still runs under the writer lock. The text size of one call is capped (S7).
- **Chat between people of one table.** The model slot is shared. A player can see that it is busy, and a few player accounts can keep it busy for up to the 300 s wait. The DM goes ahead of all but one waiting player (S15). This is denial of service only.
- **Strict refresh rotation.** A client that loses the response of a refresh must connect again. That is what reuse detection costs (ADR-151).
- **Restore voids all tokens.** After a restore, every `lf_` token and connected app must be made again (S10).
- **The replaced access token.** During its five-minute overlap it keeps the narrower of its own and the new scopes (S11).
- **The consent flow's opener.** The consent page and the sign-in page reached from it keep `window.opener`, so a site that opens them keeps the navigate, `postMessage`, `closed` and `length` surface (S25).
- **A live claude.ai connector was not tested.** Its redirect URIs, `resource` and `scope` values, popup behaviour, refresh loss and mobile return are checked against the specs and fakes only.
- **Names in `set_audience`.** Two players with the same display name can't be told apart by a model, so the tool refuses such a name. The card now stores ids (S13).
- **Weak web guards.** The scope-capture tests (S22) pass even if the capture is broken. The abort test is real.
- **Lock-race tests.** The S6 test narrows the scopes before the call. It doesn't hold the writer between two steps.
- **Everything the M8 review accepted** still holds.

## How the guarantees are kept

New since the M8 review:
- **`canary_mcp.rs`** calls every tool an actor is offered, as each player and as a stranger, and compares the scan with the REST scan. It has a write sweep, a map sweep and a publish sweep, and runs them again with OAuth tokens. It also checks that prompts carry no content.
- **The MCP sweep in `mcp.rs`** has a case for each tool and actor (flags `minimal` and `dm_only`, `viewAs`, hidden = missing, scopes and the pinned-to-Dm rules above).
- **`canary_chat.rs`** runs the scripted model as each viewer and checks what reaches the model, the stream and the transcript. A guard enumerates the read tools so a new one can't skip it.
- **`chat_write_sweep.rs`** turns every refused write and every `set_audience` target into a card and checks that it confirms like a publish token.
- **`oauth.rs` and `oauth_routes.rs`** cover registration, PKCE, rotation and reuse, scopes, limits, revocation, restore and the consent screen's headers.
- **`agent_tokens.rs`** covers the token endpoints and their limits.
- **The actor matrix and the route registration test** include the chat, consent and token endpoints.
- **A review of the agent work**, like every milestone (ADR-144 to ADR-151, this document).
