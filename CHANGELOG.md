# Changelog

All notable changes to Loreforge are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A release's entry is what DMs read in Admin → Updates: `cargo xtask release-manifest` puts it,
as plain text, into the signed release manifest. Each release's entry also says, on a line of
its own, how the release reaches existing installs (ADR-142):

- `Update: in-app`: DMs can install it from Admin → Updates.
- `Update: image: <why>`: both builds need the new image (`docker compose pull`), and DMs read
  `<why>`. Required when the Dockerfile's runtime stage or the launcher format changed since the
  previous release; `cargo xtask release-check` refuses `in-app` then.
- `Update: image (base): <why>` or `Update: image (rag): <why>`: only that build needs the new
  image (the base one, or the one with Sourcebooks); the other installs in the app. A change to
  the Sourcebooks service contract needs `Update: image (rag): <why>` (or `image`) after a release
  that lists no modules (0.2.0). After one that does, Sourcebooks has an update of its own.

A list item or paragraph may be wrapped over several lines: the notes join it back into one
line, which the Updates page wraps to its width.

## [Unreleased]

Update: image: modules install in a new way, which needs a new module manager and compose file once: git pull, then docker compose pull loreforge and docker compose up -d --build --remove-orphans (the README's Upgrades section). Install the Assistant's model server and Sourcebooks again after that.

### Added
- A Discord recorder for groups that play over Discord. Make a bot on Discord's developer page,
  paste its token under Game master → Modules and press **Invite to Discord**. Then `/record` in
  Discord records the voice channel you are in, with one file per person, and `/stop` ends it. The
  bot runs inside Loreforge, so the files go straight to your server. DMs listen to them and
  download them under **Recordings**. The bot tells everyone in the channel that it is recording,
  but ask your players first. Recordings aren't part of backups (ADR-165).
- Modules come with the release. The module manager downloads Sourcebooks and the Assistant's model
  server ready-made instead of building them on your server, and installs only what the signed
  release lists. From this version on, a new module or a newer Sourcebooks no longer needs a rebuild
  on the server: when there is a newer version, the card under Game master → Modules offers **Update
  module**, and if the new version doesn't work, the old one comes back by itself. Every module runs
  on its own private network, without internet, and can't touch the server's files. Sourcebooks gets
  PyTorch and NVIDIA's libraries from the Python package index while it installs (ADR-163).
- Transcripts of your sessions: a DM adds one recording for each player, and the new module Speech
  to text writes down who said what, on your own server, in German or English. Click a line's time
  to hear it, correct what it misheard, search it, or save it as a text file. Recordings are
  deleted after a week unless you keep them. Only DMs see transcripts, and no AI can read them.
  Install it under Game master → Modules; it needs about 11 GB of disk space, and a GPU makes it
  much faster (ADR-164).
- The Assistant has a Plothole finder for DMs. Press "Plothole finder" on the Assistant page, pick
  the pages to check (those changed since the last check, or every page), and the Assistant reads
  them one by one, each with the pages connected to it. It lists contradictions, impossible
  timelines, characters who know what they couldn't, and loose ends, with links to the pages. The
  check keeps running on the server, so you can leave the page; dismissed plot holes aren't
  reported again (ADR-162).
- DMs pick the Assistant's local model on its card under Game master → Modules: Inkling 2 Mini (the
  recommended one, about 19 GB), Gemma 4 12B (about 8 GB, the smallest and fastest), Qwen 4
  35B-A3B (about 37 GB, needs about 40 GB of memory) or Muse Glimmer 1.5 (about 19 GB, for a GPU
  with 24 GB). **Install again** downloads the new one. DM suggestions use the same model. The
  list comes with Loreforge, so later updates can add models and retire old ones.
- The model server can run on another computer in your network: enter its IP address or host
  name on the Assistant card. Ollama must run there and accept connections from the network
  (`OLLAMA_HOST=0.0.0.0`), and you download the model there yourself.
- Sourcebooks always uses the Assistant's model, so the model server holds one model. Its service
  no longer names a model of its own: Loreforge sends it with every question. When its model
  server doesn't have that model yet, the Sourcebooks page says so and its card offers **Install
  again**.
- When you change the model, Loreforge deletes the one it replaced from the model server it
  installed, once the new one is downloaded, so old models don't fill the disk. It keeps anything
  you pulled by hand, and never deletes on another computer.

### Changed
- Sourcebooks and the Assistant's model server have to be installed again once, under Game master →
  Modules. They start empty: upload your books again. The old books and models stay on the
  server's disk until the host deletes them (the README's "With a new image" has the command).
- The `rag` and `assistant` profiles and the file `modules/dnd-rag/compose.gpu.yml` are gone from
  the compose setup. A GPU is found by itself. A Sourcebooks service or an Ollama that the host
  runs by hand still works with `RAG_URL` and `RAG_TOKEN`, or `OLLAMA_URL`. To keep a module's data
  in a folder of the server, `MODULE_FOLDERS` replaces `RAG_PDF_DIR` and `RAG_MODELS_DIR`.
- DM suggestions read more of the player's character: its quick facts (languages, species,
  occupation, level), personality and appearance, besides its story, history, social ties and
  possessions. A long character sheet loses its least telling parts first.
- After **Enter the roll** on a suggested check, the drafted knowledge follows that check's DCs:
  the player gets what the highest DC they reached promises, and nothing from a higher one.
- Sourcebooks, the Assistant and DM suggestions now use Inkling 2 Mini (`inkling-2-mini:26b-a5b`,
  about 19 GB) instead of Qwen 2.5 14B. It needs Ollama 0.40.18 or later and about 20 GB of memory
  (GPU memory, or RAM for what doesn't fit), so Sourcebooks now asks for 45 GB of free disk and 32
  GB of RAM. The model thinks before it answers, which makes answers better but slower (much slower
  on a processor); `ASSISTANT_THINK=low` or `false` makes it think less, and DM suggestions may now
  take up to five minutes. Sourcebooks asks for the same context size as the Assistant (16384), so
  the shared model stays loaded. To keep Qwen for all three, set
  `ASSISTANT_MODEL=qwen2.5:14b-instruct-q4_K_M`.
- The model server moves to Ollama 0.40.26.
- When the Assistant's model isn't downloaded on a model server the app installed, its card
  says so and offers **Install again**, which downloads it and keeps everything else.

### Fixed
- The Assistant no longer shows the words its model writes before it looks something up. A local
  model sometimes wrote that line in another language, such as Thai above an English answer. Only
  the answer after the last lookup is kept (ADR-160).
- Pages and maps named in an Assistant answer are now links you can open, and only while you can
  see them. Before, the model could write a made-up web address that showed as raw text.
- The install buttons under Game master → Modules never appeared: both cards said the module manager
  wasn't running, even while it ran. Loreforge wasn't in the group of the manager's token file, so
  it couldn't read it. The new compose file adds it to that group. The cards now say Loreforge
  can't reach the manager, and also show the command for the logs that say why.

## [0.2.0] - 2026-12-08

Update: image: 0.1.0 can't install updates from the app. Move to 0.2.0 once: git pull, then docker compose pull and docker compose up -d (the README's Upgrades section). From 0.2.0 on, DMs install updates in Admin → Updates.

### Added
- In-app updates. A DM checks for a newer release in Admin → Updates ("Check for updates", or
  once a day with `UPDATE_CHECK=daily`; `UPDATE_CHECK=off` never connects) and installs it with
  one confirmation. Loreforge downloads the signed release into its data volume, verifies it,
  tests the database migration on a copy, makes a backup, and restarts into the new version,
  which rolls back by itself if it doesn't start. Tabs left open say that Loreforge was updated
  and offer to reload. Admin → Settings shows `UPDATE_CHECK` too.
- Releases are signed: the manifest every install verifies lists each binary's size and SHA-256
  and the digest of each image, and only a key compiled into Loreforge (or one it endorses) can
  sign it. The README shows how to check an image, or pin it, by that digest.
- Areas on maps: DMs draw polygons, rectangles and circles, with the mouse or from the keyboard,
  and reveal and link each one like a pin. Players see only the areas revealed to them. A page
  lists its areas with its pins under "On maps", and `?area=` links open a map on one area.
- Region and site pages list up to 10 maps, in the DM's order and the first as the main map;
  each opens on the page's own area or pin.
- "Show on map" in a page's header opens the map at the page's area or pin. DMs see "Not marked
  on a map yet" among the page tools when a page has no place on a map.
- Sourcebooks, an optional DM-only assistant for your own D&D PDF library: answers to rules
  questions with page citations, statblocks with a picture of the source page, suggestions and
  rolls on the books' tables, and a Foundry VTT export. Players never see any of it. It comes
  with the `-rag` images and its own service (the README's "Optional: Sourcebooks").
- A recovery key for DMs (ADR-157). First-run setup shows the new DM a recovery key once. A DM
  who forgets their password chooses **Forgot your password?** on the sign-in page and sets a new
  one with the key, without another DM or a terminal; the key then works no more, and a new one is
  shown. DMs of existing installs, and DMs added later, create one under Account → Recovery key,
  and `create-user --role dm` prints one. A reset by link or from the command line removes the
  account's key.
- Your AI agents and the Assistant can read your Sourcebooks library (ADR-154): `lookup_rules`,
  `get_rules_entity` and `ask_sourcebooks`, for DMs, while Sourcebooks is on. The Assistant shows
  statblocks, answers, suggestions and rolls as cards in the chat, and the Sourcebooks page points to
  the Assistant instead of its Ask tab while the Assistant is set up. After the Assistant reads
  rulebook text it makes no wiki change for the rest of that answer. The README's Sourcebooks and
  assistant sections have the details.
- DM suggestions, an optional module under Game master → Modules (off by default; it needs the
  Assistant's language model). Highlight text on a page and choose **Suggest skill and DC**: pick
  the player and say how they try to find out, and it proposes skills with DC steps and what each
  step reveals. After the roll, **Suggest knowledge after roll** proposes what the player learns;
  edit it and **Reveal** it, and it appears right after the highlighted text, visible to that player
  only. The model reads the highlighted text, your note and what that player can already see,
  nothing else from your notes. The player must already see the page (ADR-156).
- Install Sourcebooks with one click. With the module manager running (it starts with
  `docker compose up -d`, see Changed below), a DM chooses **Install Sourcebooks** under
  Game master → Modules: it checks the free space and the GPU, then builds the service, downloads its
  models and starts it, showing each step, and switches the module on when it is done. A failed step
  says why, with what Docker printed. **Uninstall** removes it again and deletes your books or the
  models only if you tick them. Loreforge makes the service's token itself, so `RAG_URL` and
  `RAG_TOKEN` are no longer needed; a setup made by hand keeps working and is taken over as it is.
  After updating, run `docker compose up -d --build` once so Loreforge joins the manager's network
  (ADR-153).
- A module manager installs and removes Sourcebooks for you (ADR-152). It starts
  with `docker compose up -d --build`; besides the buttons above, it runs from a
  terminal too: `docker compose exec module-manager loreforge-modman install sourcebooks` builds the
  service, downloads its models and starts it, with progress, and `uninstall sourcebooks` removes it
  again, keeping your library unless you ask. An existing install is taken over as it is. It is the
  only container with the Docker socket and runs only its own fixed commands. The README's
  Sourcebooks section has the details.
- claude.ai and the Claude mobile apps can connect to Loreforge as a custom connector. Loreforge now
  signs people in for `/mcp` itself (OAuth 2.1): add `https://<your host>/mcp` as a connector, sign in,
  and approve on a Loreforge screen that names the app and where it returns to. Players grant read
  only; DMs can also grant write and publish, each ticked on purpose. Connected apps are listed in
  Account → AI agents, where Revoke ends one. It needs `PUBLIC_URL` on https and AI agent access
  switched on, and a proxy that forwards `/.well-known/` and `/oauth/` too (the bundled Caddy setup
  does). Adds migration 0016. The README's "Connect claude.ai" has the steps; it has not yet been
  tried against a live claude.ai.
- The assistant can change the wiki for a DM. In their own view, a DM's assistant creates and edits
  pages, tags and relations, places map pins and areas and moves pages to the trash; the history shows
  these as "via Assistant". Nothing it does changes what players see without the DM's click: anything
  that shows or hides content, or edits a page players can already read, appears as a card in the chat
  with **Confirm** and **Decline**, and runs once, only if confirmed in time (15 minutes). Players and a
  DM viewing as a player still get read-only lookups. `ASSISTANT_NUM_CTX` now defaults to 16384 to make
  room for the extra tools, which needs more memory on the Ollama machine; set it to 8192 to share one
  model with Sourcebooks. The README's "AI assistant" explains the confirm rule.
- AI assistant chat. Players and DMs get an Assistant page where they ask questions about the wiki
  and read the answer as it streams in. The assistant looks things up with the same read tools an
  AI agent has, as the person asking, so it can only use what they can see; a DM viewing as a
  player chats with that player's view. Each person's chats are private to them, are in backups but
  not in the JSON export, and a DM's are deleted when they are demoted. It needs an Ollama server
  (0.8.0 or later): set `OLLAMA_URL` (and `ASSISTANT_MODEL`, default `qwen2.5:14b-instruct-q4_K_M`);
  without it the Assistant is hidden. Questions queue for one GPU, one answer at a time per person.
  It helps only with the campaign and its game, and turns down homework, math problems, puzzles,
  code and general questions; players don't get the game's own riddles solved for them.
  The README's "AI assistant" has the steps. An install that updated from the app needs the new
  `docker-compose.yml` (or the variables in an override file) before `OLLAMA_URL` reaches the container.
- DM agents with the publish scope can show or hide content: `set_audience` changes who can see a
  page, a section or field, a secret block, a relation, a map, a floor or overlay, a pin group, pins
  or areas, naming players by name. MCP clients ask the DM to confirm before it runs. Nothing becomes
  wider than what contains it, and the reply says who really sees it. `list_still_hidden` lists what is
  still hidden on a page or map.
- DM agents with the write scope can add and edit pins and areas on a map (`create_pin`, `update_pin`,
  `create_area`, `update_area`). They start DM-only, and without the publish scope an agent can't
  change one players can see.
- AI agents can read your wiki over MCP. A DM turns on Admin → Modules → AI agent access, and
  each person creates tokens in Account → AI agents (shown once; 30, 90 or 365 days; up to 20).
  An agent connects to `<PUBLIC_URL>/mcp` with the token and sees exactly what its person sees.
  It can search and read pages, the page tree and lists, maps, what's new, kinds, links between pages
  and how two pages connect. Pages come back as Markdown. DMs' agents can also read as a player.
  "Fewer tools" suits small local models. The README's "Connect an AI agent" has the steps.
- DMs can give an agent token the write scope (Account → AI agents). Such an agent can create and edit pages, sheet fields, tags and relations, trash pages and restore revisions, writing text as Markdown. Everything it creates starts DM-only, and a change that would show something to players needs the publish scope as well. Each change is a revision marked "via <token name>" that never merges into your own edits, so you can restore the version before it. Agents also get three prompts: draft a session recap, flesh out an NPC and check a page for contradictions.
- Admin → Modules, with the AI agent access switch and every token, which DMs can revoke.
- With Sourcebooks, a DM can switch the module off and on again under Admin → Modules, without
  changing `.env` or the containers. Off, its page and link are gone for every DM, and the
  library stays as it is.
- The Assistant is a module with a card under Game master → Modules (ADR-155). A DM switches it on
  and off for everyone; off, its link is gone and no chat reaches any model. Two ways power it. With
  the module manager running, **Install the model server** checks the disk
  and the GPU, starts the one Ollama that Sourcebooks shares (an Ollama you already run for
  Sourcebooks is used as it is, with its models), downloads the Assistant's model only if it is
  missing, and connects Loreforge to it, with no setting to type. **Uninstall** keeps the model
  server while Sourcebooks still uses it. A host that sets `OLLAMA_URL` by hand keeps that server and
  gets no install buttons. The other way is the Claude API: off by default, with
  your own API key, which is stored in a file on the server (never shown again, not in backups) and
  is tested with **Test key**. Turning it on sends the Assistant's chats and DM suggestions, with the
  wiki text each person may see, to Anthropic, so it asks for a confirmation with a checkbox, and
  everyone sees a line on the chat page while it is on. Sourcebooks text stays on your server unless
  a DM also ticks the box for it. A daily limit on tokens and cloud chats per person caps the cost.
  `ASSISTANT_CLOUD=off` lets a host forbid the cloud model.
  **Upgrading an install that already has Sourcebooks.** An in-app update changes Loreforge only, not
  your compose file or the module manager. To use the one-click Assistant, run `git pull` and then
  this command once, in the folder with your compose file:
  `docker compose --profile rag up -d --build --no-deps module-manager rag-ollama loreforge`
  (with `-f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml` in front if you use the GPU file;
  the Assistant's card prints both forms). It rebuilds the module manager, recreates the Sourcebooks
  model server once on a newer Ollama (0.8.0 or later, which the Assistant needs; its models and
  your library are kept, and Sourcebooks answers pause for a few minutes), and recreates Loreforge
  so it can reach it. It deliberately does not name the Sourcebooks service `rag`, and `--no-deps`
  keeps compose from recreating it: a service installed from the app has its token in the data
  folder, so a bare `docker compose up -d` would restart it without one. Then choose Install on the
  Assistant's card.

### Changed
- `docker-compose.yml` runs the published image, `ghcr.io/betterchipsai/loreforge`, instead of
  building Loreforge from the checkout: `LOREFORGE_TAG` picks a release (`latest` by default), and
  `LOREFORGE_FEATURES=rag` the build with Sourcebooks. `docker-compose.build.yml` still builds the
  checkout. Installs on 0.1.0 move over once: `git pull`, `docker compose pull`, then
  `docker compose up -d` (the README's "Upgrades" has the details).
- Only one server runs on a data directory: a second one, such as a second container on the same
  volume, refuses to start and names `DATA_DIR`.
- A stopping server lets the requests under way finish (for at most 10 seconds) before it closes
  the database.
- An older version refuses to start on a database a newer version has used, also when that
  version changed no table, and says that the newer version has to run again or a backup made
  with the older one has to be restored. A restore likewise refuses a backup a newer version
  made, and a data directory that still holds updates installed from the app.
- Dependencies are updated, among them the bundled SQLite (libsqlite3-sys 0.37 to 0.39),
  sqlx 0.9.1, tokio 1.54.1 and the tools that build the web app.
- Modules install with one click on every install, with nothing in `.env` (ADR-158). `docker compose
  up -d` now also starts the module manager, which builds from your checkout (a few minutes the first
  time, from cache after), and `docker-compose.yml` runs the `-rag` image by default: it holds the
  Sourcebooks code, which stays off (its API answers 404) until a DM installs it. The Assistant's
  model server can be installed in the image without Sourcebooks too. Opt out with
  `LOREFORGE_FEATURES=` (empty, the image without Sourcebooks) or `MODULE_MANAGER_SCALE=0` (no
  manager; use 0 or 1 only). The `LOREFORGE_FEATURES=rag`, `COMPOSE_PROFILES=modules` and
  `--profile modules` lines are no longer needed; they do no harm. To use the one-click installs,
  run `git pull` and `docker compose up -d --build` once. Hand setups (`OLLAMA_URL`, `RAG_URL` and
  `RAG_TOKEN` with `--profile rag`) work as before. The command that moves an existing Sourcebooks
  model server onto the new Ollama loses `--profile modules` (see Added above).
- A step in the Assistant's chat can carry a stored Sourcebooks card, so chats made after this
  update hold library text and their backups do too (deleting the conversation deletes it).
- The chat status says whether the cloud model answers (`cloud`) and whether rulebook text is kept
  from it (`rulebooksWithheld`), and the Sourcebooks page keeps its Ask tab while the Assistant
  cannot read the books. The Assistant's pages say where the model runs. The Ollama image is now
  pinned to 0.40.17. The base API description gains the Assistant module and cloud operations.
- Sourcebooks reads books into the library faster, most of all in a large library, and lookups
  and chat answers take less time.
- Sourcebooks' `config.yaml` lists only settings that do something. Twenty that had no effect are
  gone; a file that still has them works as before.

### Fixed
- Sourcebooks: an upload that fails to be read is moved out of the library also when an earlier
  book of that name was still in the index, so the name is free for a new upload.
- Sourcebooks: the same question shows the same excerpt and citations after a restart.
- Sourcebooks: `rag export` of a roll table no longer ends in an error after writing the file.

### Security
- A token stops when it expires, when its account is deactivated or demoted, and whenever its
  password is reset or changed.

[Unreleased]: https://github.com/BetterChipsai/Loreforge/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/BetterChipsai/Loreforge/releases/tag/v0.2.0
