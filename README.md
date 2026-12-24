# Loreforge

A self-hosted, open-source campaign wiki for one tabletop group. The DM documents the world and the campaign, and every player sees exactly what the DM has revealed to them, down to a single paragraph.

- **Pages** for characters, regions, sites, session logs and free-form articles. They have structured sheets, relations, mentions, revisions and a trash.
- **Secrets at any level.** You can hide a whole universe, a page, a section, a single field, a paragraph, a relation, or a map pin or area. Reveal it to all players or to some of them with one click.
- **Maps** with floors, overlays, pin groups, areas and deep links. Large maps are tiled.
- **Search and a "New for you" feed** for each player, built only from what that player can see.
- **View as player**, so you can check what someone sees before the session.
- **English and German**, dark and light themes, and phone-friendly.
- **Updates from the app.** A DM installs a new release with one click. It is verified against its signature, tested on a copy of the database, and rolled back by itself if it doesn't start.
- **Optional: Sourcebooks**, a DM-only assistant for your own D&D PDF library (see below).

The server checks every visibility rule before anything leaves it. A player's browser never receives text that player isn't allowed to read.

**User guide:** how to play, run a campaign and host Loreforge, with screenshots, is in the [wiki](https://github.com/BetterChipsai/Loreforge/wiki). Its pages live in [`docs/wiki`](docs/wiki/Home.md), and [`docs/user-guide.html`](docs/user-guide.html) is the same guide as one file to read offline.

## What you need

- A machine with Docker and Docker Compose. A small VPS or a home server is enough.
- About 1 GB of RAM, because tiling a large map image is the most memory-hungry task. Plus disk space for your images and maps.
- For access over the internet, a domain name pointing at the machine. The bundled Caddy setup gets the TLS certificate for you.

Loreforge is built for one group: a few DMs and up to about 12 players per instance.

## Try it on your computer

```sh
git clone https://github.com/BetterChipsai/Loreforge.git loreforge
cd loreforge
docker compose up -d
docker compose logs loreforge
```

Docker pulls the published image for your machine, x86-64 or ARM64 (see [Images and versions](#images-and-versions)). If it answers "denied" or "manifest unknown", no release is published yet: build from your checkout instead, with `docker compose -f docker-compose.yml -f docker-compose.build.yml up -d --build`. The logs show a one-time setup link like `http://localhost:8080/setup#token=…`. Open it, then create the first DM account. Only that link can create the first account, and a restart prints a new one until an account exists.

The first `up` also builds the module manager from your checkout, which takes a few minutes once. It is a small helper that lets a DM install Sourcebooks and the Assistant's model server with one click each, under **Game master → Modules** (see [AI assistant](#ai-assistant) and [Sourcebooks](#optional-sourcebooks-the-dd-library-assistant)). There is nothing to add to `.env` for either, and nothing else runs until a DM clicks. To not run the manager, set `MODULE_MANAGER_SCALE=0` in `.env`.

Then go to **Admin → Players & invites**, create an invite and send the link to a player. They open it, choose a username and password, and they're in. New pages start out visible only to DMs; publish them with the audience control or **Reveal to all players**.

## Run it on a server with HTTPS

The compose file includes a `tls` profile that puts [Caddy](https://caddyserver.com/) in front of Loreforge. Caddy gets and renews a certificate automatically.

1. Point your domain's DNS record (A or AAAA) at the server, and open ports 80 and 443.
2. Next to `docker-compose.yml`, create a file named `.env`:

   ```sh
   LOREFORGE_DOMAIN=wiki.example.com
   PUBLIC_URL=https://wiki.example.com
   # Trust X-Forwarded-For only from the Caddy container (its fixed address in the compose network).
   TRUSTED_PROXIES=172.28.0.10
   # Keep the plain-http port reachable only from the server itself.
   LOREFORGE_PORT=127.0.0.1:8080
   ```

3. Start both containers:

   ```sh
   docker compose --profile tls up -d
   docker compose logs loreforge      # the setup link, now with your domain
   ```

With an `https` `PUBLIC_URL`, session cookies are marked `Secure` and the server sends HSTS.

**Another reverse proxy** works too. Keep these points in mind:
- Forward requests to port 8080.
- Set `PUBLIC_URL` to the address people type.
- Set `TRUSTED_PROXIES` to the proxy's address, so rate limits see real client addresses. List the proxy's exact address, not a whole network such as `10.0.0.0/8`: the server believes the `X-Forwarded-For` header from every address you list, so a client inside a trusted network could choose its own address and get around the sign-in limits.
- Allow request bodies as large as `MAX_MAP_UPLOAD_MB`. For example, nginx needs `client_max_body_size 200m;`.
- The server rejects changes whose `Origin` doesn't match `PUBLIC_URL`. If saving fails with "The request was blocked because it didn't come from this site", check this setting first.

## Connect an AI agent

Loreforge has an MCP server, so AI agents (Claude Code, other MCP clients, local models) can read your wiki, and DMs can let an agent help write it. A token can only read unless a DM gives it the write scope (and, to show or hide things, the publish scope). An agent sees exactly what the person whose token it uses sees, and no more.

1. A DM turns it on in Admin → Modules → AI agent access. It is off until then, and `/mcp` doesn't exist while it is off.
2. Each person who wants to connect an agent opens Account → AI agents, names a token, picks how long it lasts (30, 90 or 365 days), a tool set and, for DMs, what the token may do (read, write, publish), and copies the token. It is shown once. Each person can hold up to 20 tokens.
3. The address is `<PUBLIC_URL>/mcp`, for example `https://wiki.example.com/mcp`. The token goes in an `Authorization: Bearer <token>` header.

**Claude Code:**

```sh
claude mcp add --transport http loreforge <PUBLIC_URL>/mcp --header "Authorization: Bearer <token>"
```

**Any other MCP client** that speaks Streamable HTTP and lets you set headers takes the same two things. Many clients read a JSON file like this one (the exact keys differ a little between clients):

```json
{
  "mcpServers": {
    "loreforge": {
      "url": "https://wiki.example.com/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

**Local models.** A model running in Ollama can use the wiki through a client that supports MCP, such as LM Studio, Open WebUI or Goose. Check each client's documentation for how it adds a remote MCP server with headers, as this differs. Small models cope badly with long tool lists: choose "Fewer tools" as the tool set when you create the token, and the agent gets four tools (`search`, `get_page`, `explore_links` and `whats_new`) instead of all of them.

**What an agent can see.** The same as its token's owner: a player's agent sees only what has been revealed to that player, and a DM's agent sees everything the DM sees, including secret blocks. A DM's agent can also read as one of the players (`viewAs`), to check what a player would see. A page the owner can't see doesn't exist for the agent. A token that can only read can't write, reveal or delete anything.

**What an agent can change.** Only a DM's token can have the write scope (a token made by a player can only read). An agent with it can create pages, edit a page's text and sheet fields, set tags, add and edit relations, move a page to the trash and restore an earlier revision. It writes text as Markdown; the server checks it like anything typed in the editor. It can also add and edit pins and areas on a map that already has its image (`create_pin`, `update_pin`, `create_area`, `update_area`), with descriptions in Markdown. Everything an agent creates starts DM-only, and write alone can't reveal anything: a change that would show something to players (a secret block's audience, an existing visible tag, a restore that reveals text, a pin or area moved onto something players see) needs the publish scope as well. It can't change users, tokens, settings, backups or universes, can't delete a page, pin or area for good and can't upload images. A token without the publish scope also can't change anything players can already see: on a page players can read it can't edit the title, summary, parent, text or fields they see, or a relation they see. It can still add or edit DM-only secret blocks and fields there. Only a token with publish can edit what players read, so give that scope only to agents you trust and review what they did.

**Publish.** A DM token with the publish scope (which includes write) also gets `set_audience`, which shows or hides a page, a section or field of its sheet, a secret block, a relation or one of its notes, a map, a floor or overlay, a pin group, pins or areas, and `list_still_hidden`, which lists what players still can't see on a page or map. Players are named by display name or username. Nothing can become wider than what contains it (a pin in a DM-only group stays hidden), and the agent's reply says who can really see it. `set_audience` is marked as a destructive tool, so well-behaved MCP clients ask you to confirm before every call: leave that confirmation on, and read what it says before you approve. A client set to approve tools automatically will reveal things without asking you. Maps keep no history, so a pin or area edit can't be undone from the wiki.

**Undo.** Each change an agent makes is a revision of the page, shown in its revision history as "via <token name>". Restore the revision before it to undo. An agent's edits never merge into yours, so each one stays a separate step. Trashed pages come back from the trash. A deleted relation does not.

**Sourcebooks.** If your server has the Sourcebooks module and it is switched on, a DM token with the read scope also gets `lookup_rules`, `get_rules_entity` and `ask_sourcebooks`, which read your rulebook library, not the wiki. They disappear from the tool list when the module is off (a client sees that the next time it asks for the list) and players' tokens never get them. `ask_sourcebooks` starts a new conversation on every call, can take a few minutes, and only one answer is written at a time across the server (a busy answer means try again; one token may ask six times a minute). What they return is text from your books and from a language model that read them; the agent is told to treat it as data. A token that holds both the read and a write scope can still be steered by text in your books, like by any other text it reads, so give a token only the scopes its job needs.

**Prompts.** Clients that support MCP prompts offer "Draft a session recap from my notes", "Flesh out this NPC" and "Check this page for contradictions with linked pages" to DM tokens.

**Be careful with the content.** What an agent reads goes to the model behind it, so a cloud model receives your campaign text. Use a local model if that matters to you.

**Revoking.** Delete a token in Account → AI agents, and it stops working at once (apps connected with OAuth are listed there too, see [Connect claude.ai](#connect-claudeai-and-other-oauth-clients)). DMs can revoke anyone's token in Admin → Modules. A token also stops when it expires, when its person is deactivated or demoted, and whenever its person's password is reset or changed. Turning AI agent access off in Admin → Modules stops every token until it is turned on again.

**Behind a proxy.** Requests to `/mcp` must reach Loreforge. The bundled Caddy setup (`deploy/Caddyfile`) forwards every path to Loreforge, so it needs nothing more. Another proxy needs the same: forward `/mcp` like everything else (and `/.well-known/` and `/oauth/` for claude.ai), don't strip the `Authorization` header, and keep `PUBLIC_URL` equal to the address people use (Loreforge answers only to that host). A token is a bearer secret: anyone who has it reads what its person reads, so serve Loreforge over HTTPS when it is reachable from the internet, and don't paste tokens into chats or commit them to files.

### Connect claude.ai (and other OAuth clients)

claude.ai and the Claude mobile apps connect to custom connectors through OAuth, not a pasted token. Loreforge handles that itself (ADR-151); there is nothing to install.

**What you need.**
- Loreforge on HTTPS at the address in `PUBLIC_URL` (the [Caddy setup](#run-it-on-a-server-with-https) gives you that). claude.ai calls your server from Anthropic's servers, so an instance reachable only on your home network can't connect. With an `http://` `PUBLIC_URL` (other than localhost) the OAuth endpoints are off; use a token as above.
- A DM has turned on Admin → Modules → AI agent access.

**Connect.**
1. In Claude, open Settings → Connectors → Add custom connector, and enter `https://<your host>/mcp`.
2. Claude opens Loreforge. Sign in if you aren't. The screen shows the app's name, the address it will return to (check that host) and what it asks for. Anyone can register an app with any name, so Loreforge marks every app as unverified: approve only apps you just started connecting yourself.
3. Tick what the app may do and press Allow. Players can grant read only. DMs can also grant write and publish; only read is ticked, and publish is for apps you trust to show or hide content. Deny ends it.

The connector sees exactly what you see, like a token does, and its changes appear in page history as "via <app name>".

**Revoke.** Account → AI agents → Connected apps lists your apps; Revoke stops one at once. DMs can also revoke any grant in Admin → Modules. An access token lasts an hour and is renewed in the background; a connection that goes 90 days unused ends. A grant also ends when you are deactivated or demoted, or your password changes or is reset, and turning AI agent access off stops all of them until it is back on. A new access token replaces the old one, which keeps working for five more minutes so that several workers of one app don't trip over each other. If a client keeps a refresh token that was already used, Loreforge ends that connection as a precaution, and you connect again (this can also happen after a network failure at the wrong moment). Restoring a backup also ends every connected app.

**Behind a proxy.** Forward `/.well-known/` and `/oauth/` to Loreforge as well as `/mcp`, and don't strip `Authorization`. The bundled Caddyfile forwards every path already.

**Verify with a live connector.** The redirect addresses claude.ai registers, and whether its connection window needs the sign-in page to keep a reference to it, were not checked against a live claude.ai when this was written. If a connection fails, report what the consent screen or Claude shows.

## Images and versions

`docker-compose.yml` runs the image published with each [release](https://github.com/BetterChipsai/Loreforge/releases) on GitHub's container registry. Each one is built for x86-64 and ARM64, and Docker picks the one for your machine.

| Image | What it is |
|---|---|
| `ghcr.io/betterchipsai/loreforge:latest-rag` | The newest release, with the code for Sourcebooks. This is what `docker-compose.yml` runs by default. Sourcebooks stays off until a DM installs it. |
| `…:0.2.0-rag` | One release, the same way. |
| `…:latest`, `…:0.2.0` | The image without Sourcebooks. |

To stay on one release, set `LOREFORGE_TAG=0.2.0` in `.env`. Compose adds the `-rag` for you. For the image without Sourcebooks, put `LOREFORGE_FEATURES=` (empty) in `.env`; the Assistant's model server can still be installed from the app with it. The tag only picks the image: a DM can still install a newer release from the app (see [Upgrades](#upgrades)).

A tag is only the registry's name for an image, and whoever can push to the registry can move it. Each release's signed files name its images by digest, which nobody can move: to run only an image the release key signed, pin it by that digest (see [Verifying a release by hand](#verifying-a-release-by-hand)).

**Build from source instead.** `docker-compose.build.yml` builds Loreforge from your checkout. It compiles the server and the web app inside Docker, which takes a while the first time. The build compiles Sourcebooks in by default; put `LOREFORGE_FEATURES=` (empty) in `.env` to build the base image instead.

```sh
git checkout v0.2.0          # a release; stay on main for the newest code
docker compose -f docker-compose.yml -f docker-compose.build.yml up -d --build
```

To leave out the `-f` options, add `COMPOSE_FILE=docker-compose.yml;docker-compose.build.yml` to `.env` (on Linux and macOS, use `:` instead of `;`). The profiles work the same way. Your build is called `loreforge:local`, so `docker compose pull` never replaces it, and `LOREFORGE_TAG` plays no part.

## Configuration

All settings are environment variables. In Docker, set them in `.env` or in `docker-compose.yml`. **Admin → Settings** shows the values in use.

| Variable | Default | Meaning |
|---|---|---|
| `PUBLIC_URL` | `http://localhost:8080` | The address people open. It's used for links and for the CSRF check. |
| `DATA_DIR` | `./data` (`/data` in Docker) | Where the database, images and maps live. Keep it on a local disk, not a network share: the database and the lock that keeps a second server away need a local file system. |
| `BIND_ADDR` | `127.0.0.1:8080` (`0.0.0.0:8080` in Docker) | The address and port the server listens on. |
| `MAX_UPLOAD_MB` | `20` | Largest image upload. |
| `MAX_MAP_UPLOAD_MB` | `200` | Largest map image upload. |
| `SESSION_TTL_DAYS` | `30` | How long someone stays signed in without visiting. |
| `TRUSTED_PROXIES` | (none) | Comma-separated addresses of reverse proxies whose `X-Forwarded-For` is trusted. Prefer exact addresses to networks. |
| `LOG_FORMAT` | `pretty` | `json` for machine-readable logs. |
| `RUST_LOG` | `info` | Log level, e.g. `warn` or `info,loreforge_server=debug`. |
| `UPDATE_CHECK` | `manual` | Whether the server may ask GitHub for a newer release: `manual` only when a DM chooses **Check for updates**, `daily` also once a day by itself, `off` never. GitHub then sees the server's address and nothing else (see [Upgrades](#upgrades)). |
| `LOREFORGE_FEATURES` | `rag` in `docker-compose.yml` | Which image compose runs: `rag` (the default) is the `-rag` image with the code for Sourcebooks, which stays off until a DM installs it. Empty (`LOREFORGE_FEATURES=`) runs the image without it. See [Images and versions](#images-and-versions). |
| `MODMAN_URL` | `http://module-manager:8090` in this compose file | Where Loreforge reaches the module manager, which installs Sourcebooks and the Assistant's model server. Without it, the Modules cards say Loreforge can't reach the manager. |
| `MODULE_MANAGER_SCALE` | `1` | `0` keeps the module manager from running; `1` runs it. Use only 0 or 1: compose refuses the file with any other value. Without the manager, DMs can't install modules from the app. |
| `OLLAMA_URL` | (none) | The Ollama server the AI assistant uses, for example `http://host.docker.internal:11434`. A value set here always wins. Unset (or empty), a DM can install one from Game master → Modules, which then answers at `http://ollama:11434`; otherwise the assistant is off unless a DM turns the cloud model on, and its menu entry is hidden (see [AI assistant](#ai-assistant)). If you set `http://ollama:11434` yourself, Sourcebooks' Uninstall refuses to delete the models, because the assistant uses them. |
| `ASSISTANT_MODEL` | the DM's pick, `inkling-2-mini:26b-a5b` until then | The model the assistant and DM suggestions ask for, instead of the one a DM picks on the Assistant card (which then shows this one and no list). It must support tool calling. The default, Inkling 2 Mini, needs Ollama 0.40.18 or later and about 20 GB of memory. |
| `ASSISTANT_THINK` | `true` for the default model | Whether the model thinks before it answers: `true` (the model's own amount, `high` for Inkling 2 Mini), `false`, `default` (send nothing), or a level the model names, such as `low` or `medium`. Unset, Inkling 2 Mini thinks and another model set with `ASSISTANT_MODEL` gets `default`, because Ollama refuses `true` for a model that can't think. Thinking makes answers better at rules and judgement but slower, much slower on a CPU: if answers run out of time, try `low` or `false`, or raise `ASSISTANT_TURN_TIMEOUT_SECS`. A model that always thinks still plans briefly with `false`. |
| `ASSISTANT_CONCURRENCY` | `1` | How many answers the model writes at once (1 to 8). Others wait in line. |
| `ASSISTANT_TURN_TIMEOUT_SECS` | `300` | The most time one answer may take (10 to 1800). |
| `ASSISTANT_MAX_TOOL_CALLS` | `8` | How many wiki lookups one answer may make (1 to 20). |
| `ASSISTANT_CLOUD` | `allowed` | `off` stops a DM from turning on the cloud model (the Claude API) under Game master → Modules. The cloud model sends the assistant's chats to Anthropic (see [AI assistant](#ai-assistant)). |
| `ASSISTANT_NUM_CTX` | `16384` | The context window requested from Ollama (12288 to 131072; a smaller value stops the server at start, because the DM's prompt and write tools need the room). The DM's own-view chat offers the write tools too, whose schemas need the room (ADR-150). Sourcebooks asks for 16384 as well, so the model they share stays loaded between them; another value here makes Ollama reload it when you switch. |

When the server is asked to stop (`SIGTERM` or Ctrl+C), requests in flight get up to 10 seconds to finish, and closing takes up to 10 seconds more. `docker-compose.yml` therefore gives the container 30 seconds (`stop_grace_period`) before Docker kills it. With plain `docker run`, add `--stop-timeout 30`.

## Backups

A backup is one `.tar` file holding a consistent snapshot of the database and every image and map tile. You can make one while the server runs.

- **From the browser:** go to **Admin → Backup & export** and choose **Download backup**.
- **From the command line**, the backup is written into the data volume:

  ```sh
  docker compose exec loreforge loreforge backup
  # Backup written to /data/backups/loreforge-backup-20261003-201500.tar
  docker compose cp loreforge:/data/backups/loreforge-backup-20261003-201500.tar .
  docker compose exec loreforge rm /data/backups/loreforge-backup-20261003-201500.tar
  ```

  On Linux and macOS you can also stream it straight to a file. This is handy for a nightly cron job:

  ```sh
  docker compose exec -T loreforge loreforge backup --output - > loreforge-backup-$(date +%F).tar
  ```

  Don't use the streaming form in Windows PowerShell 5: its `>` redirection rewrites binary data.

Keep backups somewhere other than the server. Treat them like the server itself: they contain the whole campaign, every secret included, and the accounts' password hashes.

Before an update from the app, Loreforge makes a backup of its own in the same folder (see [Upgrades](#upgrades)).

### Restore

A restore needs an empty data directory: no database, no `assets/` or `maps/`, and no `updates/`, where updates from the app live, since the launcher would start such an update on the restored data. A backup is restored by the version that made it or a newer one: an older version refuses it. On a new machine:

```sh
docker compose pull
docker compose run --rm -v "$PWD/loreforge-backup.tar:/backup.tar:ro" loreforge restore /backup.tar
docker compose up -d
```

To replace an existing instance, stop it and remove its data volume first. `docker volume ls` shows the volume's exact name:

```sh
docker compose down
docker volume rm loreforge_loreforge-data
```

The restore checks the archive and brings the database up to the current version. It ends every session, so everyone signs in again, and it voids invite and password-reset links from before the backup, so a link you revoked after the backup can't come back. Create new invites if you need them. Without Docker, run `loreforge restore <file>` with `DATA_DIR` pointing at an empty directory.

### Export

**Admin → Backup & export → Download export** gives you the whole campaign as one JSON document. You can read it or move it to another tool. It contains every universe, page (with revisions), relation, tag, map, layer, pin group, pin and area as stored, plus the accounts' names and roles. Passwords, sessions and invite links are left out. Images and tiles are only in the backup.

## Upgrades

Most releases install from the app: a DM chooses **Install update**, and Loreforge does the rest. A release that changes what's around Loreforge in the image (its operating system, the launcher that starts updates, or what the Sourcebooks service expects) needs the new image instead, and the app says so.

Installs on 0.1.0 have no Updates page. Move them to the published image once: run `git pull`, then follow [With a new image](#with-a-new-image).

### From the app

1. A DM opens **Admin → Updates** and chooses **Check for updates**. If a newer release is out, the page shows its version, what's new, a link to its release page, and how much free disk space the install needs.
2. **Install update** asks for confirmation. From then on Loreforge works by itself, and the page shows each step:
   1. It downloads the new version into the data volume and checks it against the release's signature.
   2. It tests the new version on a copy of the database: the migration must succeed, and every page and map must still read.
   3. It makes a backup in the data volume, `backups/loreforge-pre-update-<version>-<date>-<time>.tar`, named after the version it updates from.
   4. It waits up to 5 minutes for map images that are still being processed.
   5. It restarts into the new version. The wiki is offline for about a minute.
3. The page reloads and says "Updated from 0.2.0 to 0.2.1." Other open tabs show "Loreforge was updated. Reload to continue." They never reload by themselves, so nobody loses text they were typing.

If something fails before the restart, nothing changes: the current version keeps running, and the page says what went wrong. While an update installs, backups and exports have to wait.

The new version lives in the data volume (`/data/updates`), so it survives restarts and new containers of the same image. Of its pre-update backups, Loreforge keeps the newest for each of the last two versions it updated from, and deletes the others. Backups you made yourself are never touched.

**If the new version fails, the old one comes back by itself.** The new version starts on trial. Before it accepts a single request, it migrates the database and checks itself. If it crashes, fails that check, or hasn't got that far within its time limit (5 minutes, longer when the migration takes long), it exits, and Docker starts the container again. After two failed starts, Loreforge puts the database back exactly as it was at the restart, and the version before runs again. No edit is lost, since nobody could make one in between. The Updates page then tells DMs that the update was rolled back, and why.

**This relies on the restart policy.** `docker-compose.yml` sets `restart: unless-stopped`, so Docker starts the container again whenever the new version exits. With plain `docker run`, add `--restart unless-stopped`. Without a restart policy, a failed start leaves the container stopped. `docker compose up -d` (or `docker start`) then carries on where it stopped.

**Where it works.** Installing from the app works in the Docker image on Linux, on x86-64 or ARM64. Docker Desktop, on Windows too, runs that image in a Linux VM, so it works there as well. It also needs `UPDATE_CHECK` set to `manual` or `daily`, and a data volume that isn't mounted `noexec`. Otherwise the Updates page says why it can't install; update with a new image then.

### Update checks (`UPDATE_CHECK`)

| Value | What happens |
|---|---|
| `manual` (default) | Loreforge asks GitHub only when a DM chooses **Check for updates** or **Install update**. |
| `daily` | Also once a day by itself, but never right after a start (at the soonest 10 to 70 minutes later). When a new release is out, DMs see a mark next to **Updates** in the sidebar. Nothing is installed without a DM. |
| `off` | Loreforge never connects. The Updates page says that checks are off, and new versions come with the image. |

Set it in `.env`, then run `docker compose up -d`. (`docker compose restart` keeps the old value.)

**What GitHub sees** is the server's IP address, the user agent `Loreforge-updater` and, from the second check on, the `ETag` of GitHub's last answer, which Loreforge sends back so an unchanged answer comes without its body: no campaign data, no cookies, no token. Loreforge asks `api.github.com` for the latest release. Only when that release is newer does it fetch the release's signed files from `github.com`, so GitHub can tell that the server runs an older version. An install also downloads the program for the server's platform and build, which tells GitHub the processor type and whether Sourcebooks runs. GitHub serves the files from `objects.githubusercontent.com` or `release-assets.githubusercontent.com`. A firewall that allows only some hosts must let those four through on port 443. Loreforge asks at most once a minute, well within GitHub's limit of 60 requests an hour per address.

The version, the notes and the sizes DMs see come from the signed release. GitHub's release text, which anyone with write access can edit, is never shown.

### With a new image

1. Make a backup (see [Backups](#backups)). Unlike an update from the app, a new image makes none by itself.
2. Pull the image and restart:

   ```sh
   docker compose pull
   docker compose up -d        # add --profile tls if you use it
   ```

The database is migrated automatically on start. `docker compose pull` trusts the registry's tag; to run only the image the release key signed, pin it by its digest instead (see [Verifying a release by hand](#verifying-a-release-by-hand)). Pull a new image when:
- the Updates page says the release needs a new image. Its notes say why.
- `UPDATE_CHECK` is `off`, or the Updates page says this server can't install from the app.
- the install runs 0.1.0, which has no Updates page (`git pull` first, since the old compose file builds from source).
- you pinned a release with `LOREFORGE_TAG`. Set it to the new version first.

You can pull a new image at any time, also after updates from the app. An image at least as new as the version the app installed takes over, and the app's copy is removed as it starts. An older image doesn't undo an update from the app: while that version is newer than the image, it keeps running.

**With Sourcebooks installed**, the service is built from your checkout, since no image of it is published, and `LOREFORGE_TAG` pins Loreforge to the same release (see below). When a release says that Sourcebooks needs the new image, move both to that release, then pull and rebuild:

```sh
git fetch --tags
git checkout v0.2.1
# in .env: LOREFORGE_TAG=0.2.1
docker compose pull loreforge
docker compose --profile rag up -d --build
```

**An install from before modules came with `up`.** If you set `LOREFORGE_FEATURES=rag` or `COMPOSE_PROFILES=modules` in `.env`, or ran `--profile modules`, run `git pull` and then `docker compose up -d --build` once. The module manager now starts with every `up` and the `-rag` image is the default, so you can remove those two lines; they do no harm. An install that ran the image without Sourcebooks moves to the `-rag` image on its next `docker compose pull`, then `docker compose up -d` (put `LOREFORGE_FEATURES=` in `.env` to stay on the other one).

**A source build** is updated the same way it was built: `git pull` (or `git checkout` the new release's tag), then `docker compose -f docker-compose.yml -f docker-compose.build.yml up -d --build`. Updates from the app work for it too.

### Going back to an older version

There are no downgrades. A newer version may have changed the database, and an older one refuses to start on it. To go back, restore a backup made before the update, with the older image:

1. Copy the backup out of the data volume. Pre-update backups are named after the version they were made with:

   ```sh
   docker compose exec loreforge ls /data/backups
   docker compose cp loreforge:/data/backups/loreforge-pre-update-0.2.0-20270105-201500.tar .
   ```

   Copy anything else you want to keep from `/data/backups` too: the next step deletes the data volume.
2. Remove the instance: run `docker compose down`, then `docker volume rm loreforge_loreforge-data` (`docker volume ls` shows the exact name).
3. In `.env`, set `LOREFORGE_TAG` to the version in the backup's name, here `LOREFORGE_TAG=0.2.0`.
4. Restore and start, as under [Restore](#restore):

   ```sh
   docker compose pull
   docker compose run --rm -v "$PWD/loreforge-pre-update-0.2.0-20270105-201500.tar:/backup.tar:ro" loreforge restore /backup.tar
   docker compose up -d
   ```

Everything changed after the backup is lost, and everyone signs in again. The Updates page still offers the newer release: don't install it, or set `UPDATE_CHECK=off`. A rollback the app makes by itself needs none of this.

### Verifying a release by hand

Loreforge checks every release itself before it installs it. To check one yourself, download its files from the [releases page](https://github.com/BetterChipsai/Loreforge/releases):
- `loreforge-<version>-<platform>-<build>.gz`: the program, for `x86_64-linux-gnu` or `aarch64-linux-gnu`, and `base` or `rag` (with Sourcebooks).
- `loreforge-release.json`: what Loreforge reads, with the notes and each file's size and SHA-256. `notes.txt` has the same notes.
- `SHA256SUMS`: the SHA-256 of each file above.
- `loreforge-release.json.minisig` and `SHA256SUMS.minisig`: their signatures.

You need [minisign](https://jedisct1.github.io/minisign/) and the release key's public key. It is in [`docs/release-key.pub`](docs/release-key.pub), on the line `key <key ID> <public key>`. Take it from a copy of the repository you trust, not from the release you're checking.

```sh
minisign -Vm loreforge-release.json -P <public key>
minisign -Vm SHA256SUMS -P <public key>
sha256sum --check --ignore-missing SHA256SUMS
```

Both signatures must verify, and their trusted comments must name the version you expect: `loreforge-release 0.2.1` and `loreforge-sha256sums 0.2.1`. `--ignore-missing` checks only the files you downloaded.

**Images.** Each release's signed manifest names the image of every platform and build by its digest: `image`, beside the program's `binarySha256`. The signature covers that digest, not a tag such as `0.2.1` or `latest`, which whoever can push to the registry can move. Comparing only the program inside an image with `binarySha256` isn't enough: the image holds more than the program, such as the system libraries it runs with and its settings. Compare the image's digest instead:

```sh
docker buildx imagetools inspect ghcr.io/betterchipsai/loreforge:0.2.1-rag
jq -r '.assets[] | select(.target == "x86_64-linux-gnu" and .variant == "rag") | .image' loreforge-release.json
```

The first command lists one `Name: …@sha256:…` for each `Platform:`. The one for `linux/amd64` must end in the digest the second prints. On ARM64, use `aarch64-linux-gnu` and `linux/arm64`. This is the image with Sourcebooks, which compose runs by default. If you set `LOREFORGE_FEATURES=` (empty) in `.env`, check the base image instead: use the tag `0.2.1` and `.variant == "base"`.

**To run only the signed image**, pin it by that digest in a file named `docker-compose.override.yml` next to `docker-compose.yml`:

```yaml
services:
  loreforge:
    image: ghcr.io/betterchipsai/loreforge@sha256:<the digest from the manifest>
```

Docker then pulls exactly that image and checks it against the digest. `LOREFORGE_TAG` and `LOREFORGE_FEATURES` no longer choose the image: for each new image, put its digest into that file. Updates from the app don't change: Loreforge verifies them itself.

### Behind a proxy

Loreforge reaches GitHub through the proxy named in the container's environment: `HTTPS_PROXY` (or `https_proxy` or `ALL_PROXY`), with `NO_PROXY` for exceptions, as curl reads them. Compose doesn't pass these on from `.env`, so add them to the service in a file named `docker-compose.override.yml` next to `docker-compose.yml`:

```yaml
services:
  loreforge:
    environment:
      HTTPS_PROXY: http://proxy.example.com:3128
```

Then run `docker compose up -d`. Compose reads that file by itself. If you name the files with `-f` or `COMPOSE_FILE`, add it to the list. To pull images, Docker needs proxy settings of its own.

The proxy must pass HTTPS through unchanged (`CONNECT`). **A proxy that inspects TLS isn't supported.** Loreforge trusts only the public root certificates built into it, and you can't add another, so a proxy that re-signs connections with its own certificate makes every check fail with "GitHub couldn't be reached". Let the four GitHub hosts above through without inspection, or set `UPDATE_CHECK=off` and update with new images.

The cloud model of the assistant (below) uses the same proxy settings and reaches `api.anthropic.com`. Unlike the update check, that request carries your API key in a header, so whoever runs the proxy can read it unless the proxy only tunnels the connection. The same rule applies: a proxy that re-signs TLS makes the cloud model fail, and `api.anthropic.com` must be let through without inspection.

### Without internet access

Set `UPDATE_CHECK=off`: Loreforge then never connects. Bring new images over by hand. On a machine with internet access, verify the release's files and take the digest it signed for the server's platform (see [Verifying a release by hand](#verifying-a-release-by-hand)). Pull the image by that digest, which Docker checks, name it, and save it to a file:

```sh
docker pull --platform linux/amd64 ghcr.io/betterchipsai/loreforge@sha256:<the digest of the rag image>
docker tag ghcr.io/betterchipsai/loreforge@sha256:<the digest of the rag image> ghcr.io/betterchipsai/loreforge:0.2.1-rag
docker save -o loreforge-0.2.1-rag.tar ghcr.io/betterchipsai/loreforge:0.2.1-rag
```

For an ARM64 server, use the `aarch64-linux-gnu` digest and `linux/arm64`. If you set `LOREFORGE_FEATURES=` (empty) in `.env`, use the `base` digest and the name `0.2.1` instead. On the server, make a backup, then load the image and start it:

```sh
docker load -i loreforge-0.2.1-rag.tar
```

Set `LOREFORGE_TAG=0.2.1` in `.env` (compose adds the `-rag`), then run `docker compose up -d`. Don't run `docker compose pull` there.

### Docker Desktop on Windows

- Updates from the app work: Docker Desktop runs the Linux image, on x86-64, or on ARM64 on Windows on Arm.
- Keep the data in the named volume that `docker-compose.yml` uses. A Windows folder mounted as `/data` isn't a local disk for the container (see `DATA_DIR` under [Configuration](#configuration)).
- The free space on the Updates page is the space in Docker Desktop's virtual disk. Docker Desktop's settings, under Resources, set its limit.
- Windows PowerShell 5 doesn't know `&&`. Run commands like `docker compose pull` and `docker compose up -d` one after the other.

## Accounts from the command line

If the only DM is locked out, or you prefer a terminal:

```sh
docker compose exec loreforge loreforge reset-password --username <name>     # prints a one-time reset link
docker compose exec -T loreforge loreforge reset-password --username <name> --password-stdin < password.txt
docker compose exec loreforge loreforge create-user --username <name> --role dm
```

`reset-password` works for every account, DMs and players, active or not; the link needs an active account, `--password-stdin` doesn't. A reset ends all of that account's sessions and agent tokens, and removes a DM's recovery key. The first account created this way must be a DM, and `create-user --role dm` prints the new DM's recovery key. `loreforge --help` lists every command, including `reindex`, which rebuilds search and the "New for you" feed.

**Recovery keys** (ADR-157). Every DM can have a recovery key: first-run setup shows it once, and a DM can create a new one under Account → Recovery key (the old one stops working). A DM who forgot their password chooses **Forgot your password?** on the sign-in page and sets a new one with the key; the key then works no more and a new one is shown. Players ask a DM for a reset link (Admin → Players).

## AI assistant

Loreforge can answer questions about your wiki in a chat, for players and DMs. The **Assistant** entry appears in the menu once a model is set up (a server of your own or the cloud model, both below) and a DM has it switched on under **Game master → Modules**; until then it is hidden. For players it only reads (ADR-149). For a DM in their own view it can also write for you (ADR-150, below), and it can never show anything to players without your click.

**Turn it on.** A DM does this on the **Assistant** card under **Game master → Modules**: one switch for everyone (off, the link is gone and no chat reaches any model) and two ways to give it a model.
- **A model on your server.** With the module manager running (it starts with `docker compose up -d`; see Sourcebooks below for what it is), choose **Install the model server**. It checks the disk and the GPU, uses the one Ollama (the `rag-ollama` service, shared with Sourcebooks, with the models it already has), downloads the assistant's model only if it is missing, and connects Loreforge to it at `http://ollama:11434` with no setting to type. **Uninstall** keeps the model server while Sourcebooks still uses it. The default model, Inkling 2 Mini, needs Ollama 0.40.18 or later: an older model server has to be moved once with the command under "Moving an existing Sourcebooks install" below, and the card shows the command when it is needed. When the card says the model isn't downloaded yet (after you picked another model, or the default changed), **Install again** downloads it and keeps the rest. Without the module manager (`MODULE_MANAGER_SCALE=0`), use the next way.
- **Which model (ADR-161).** The card's **Model** list offers Inkling 2 Mini (recommended, about 19 GB, about 20 GB of memory), Gemma 4 12B (about 8 GB, about 10 GB of memory, the fastest) and Qwen 4 35B-A3B (about 37 GB, about 40 GB of memory, Ollama 0.40.22 or later). Save, then **Install again** downloads it. DM suggestions and Sourcebooks use the same model, so the model server holds one. Once the new model is there, Loreforge deletes the model it replaced from the model server the module manager installed, except anything you pulled by hand, so changing back means downloading again. Updates of Loreforge can add models to the list and retire old ones; a DM using a retired model sees a note asking to pick another. A host's `ASSISTANT_MODEL` wins over the list.
- **A model server on another computer** in your network, such as a desktop with a big GPU: on the card choose **On another computer in your network** and enter its IP address or host name (`192.168.1.50`, or `192.168.1.50:8080` for another port than 11434). On that computer, run Ollama 0.40.18 or later so that it accepts connections from the network (`OLLAMA_HOST=0.0.0.0`, see Ollama's FAQ, and allow port 11434 in its firewall), and pull the model yourself, for example `ollama pull inkling-2-mini:26b-a5b`; the card shows the command and whether the model is there. Loreforge installs and deletes nothing on that computer. Sourcebooks stays on this server and asks its model server for the same model: its card offers **Install again** when that model isn't there. What people ask the assistant, and the wiki text it reads for them, goes to that computer, so use one in your own network. Ollama has no password: anyone who reaches that port can use it.
- **A server you run yourself,** set up by hand with `OLLAMA_URL` (steps 1 to 3 below). A value set there always wins over the module manager's, and the card then has no install buttons.
- **The Claude API in the cloud:** see "The cloud model" below. It is off until a DM turns it on.

Steps for a server you run yourself:
1. Run Ollama 0.40.18 or later (0.8.0 is enough for another model that calls tools) on a machine your Loreforge container can reach, ideally one with a GPU. On the Docker host itself, install Ollama and give the container a route to it: add `extra_hosts: ["host.docker.internal:host-gateway"]` to the `loreforge` service (Docker Desktop has the name already), then set `OLLAMA_URL=http://host.docker.internal:11434` in `.env`. Another way is to put an Ollama container on a network Loreforge shares and use its service name. The Sourcebooks `rag-ollama` service is the one the module manager shares with the assistant: it is on the internal `ollama-gateway` network, as `ollama`, which Loreforge joins. A hand-made `docker compose --profile rag up` gets that alias but no assistant until you set `OLLAMA_URL=http://ollama:11434` yourself.
2. Pull the model there: `ollama pull inkling-2-mini:26b-a5b` (about 19 GB), or the one a DM picks on the Assistant card (the card shows the command), or another model that supports tools and set `ASSISTANT_MODEL`.
3. Make sure `docker-compose.yml` passes the variables on: it names `OLLAMA_URL` and the `ASSISTANT_*` settings under `environment`, and Compose forwards nothing from `.env` that the file doesn't name. An install that was updated from the app keeps its old compose file, so `git pull` it first, or put those lines in a `docker-compose.override.yml`, as for the proxy variables. Then restart Loreforge (`docker compose up -d`). The variables are in [Configuration](#configuration).

**What is sent to the model.** In a chat, only four things: a fixed instruction text with no wiki content, the person's own messages in that conversation, the assistant's earlier replies in that conversation, and what the wiki lookups returned in this answer. Those lookups run as the person asking, so they return only what that person may see. The model is never sent other people's chats, hidden pages, DM secrets, or lookup results from earlier answers. Every answer looks things up again, so hiding a page stops the assistant from using it at once. An earlier reply the person already read stays in their chat and goes back to the model as history; deleting the conversation removes it.

**Only the campaign.** The assistant is told to help only with your campaign and its game: the wiki, the world, the characters, session prep and the rules (game arithmetic such as dice or splitting treasure included). It turns down anything else, such as homework, math problems, puzzles, code or general questions, in one sentence, and it doesn't solve the game's riddles or puzzles for players (a DM can still get help designing one). This is an instruction to the model, not a filter: a determined person may talk a model around it. What bounds use for certain are the limits: only your group's accounts, 20 messages a minute per person, one answer at a time, 2,000 characters per message and 5 minutes per answer, on your own model server.

**Where it goes.** With a model on your server, the text goes to that Ollama server and nowhere else, and it stays on your network. With the cloud model turned on, it goes to Anthropic: see the next paragraphs. Loreforge itself adds no other service.

**The cloud model (ADR-155).** A DM can have the assistant answer with Claude instead, under **Game master → Modules → Assistant → Cloud model**. It is off by default, and turning it on sends text outside your network to Anthropic: every assistant chat (what each person types, and the wiki text the assistant looks up for them, including what a DM can see), the assistant's earlier replies in that conversation, the page suggestions a DM asks for, and the pages a Plothole finder check reads, DM secrets included. It does not send other people's chats, hidden pages the person cannot see, passwords or tokens. Your key needs a confirmation each time it is switched on, and everyone sees a line under the chat box while it is on. Anthropic's terms and your own Anthropic account apply; Loreforge says nothing about how long Anthropic keeps text. Rulebook text from Sourcebooks stays on your server unless a DM also ticks "Also send rulebook text from Sourcebooks to Anthropic" (check your books' licences first); until then the Sourcebooks page keeps its Ask tab. The settings:
- **The key** is typed once into a field that never shows it again. It is stored in a file in Loreforge's data volume (`assistant-cloud.json`), not in the database, so it is not in Loreforge's backups or exports; a restore brings the cloud model back switched off. A copy of the whole data volume (a volume snapshot, a host backup) does contain it, so protect those like a password. **Test key** asks Anthropic whether the key and the model are accepted without spending tokens. A key is only accepted over HTTPS (or on the machine itself).
- **The model** is `claude-opus-5-5` unless you choose another id; use the exact id without a date.
- **Limits** keep a surprise bill small: up to 100 cloud answers per person and day, and a daily token limit for the whole server (2,000,000 by default, which you can change on the card; players may use half of it). The count is kept in memory, so a restart resets it.
- **Switching it off** or **removing the key** stops running answers at once. Chats never move between the cloud and your own model by themselves.
- A host can forbid it with `ASSISTANT_CLOUD=off`.

**Privacy of chats.** A chat belongs to the person who started it. Nobody else, DMs included, can open it in Loreforge. Chats are in backups (a backup is the whole database, so a DM who downloads one can read them) and are not in the JSON export. A chat is deleted when its owner deletes it, and all of a DM's chats are deleted when that DM is demoted.

**View as a player.** A DM who is viewing as a player chats with that player's view, and the chat is kept apart: it shows up only while the DM views as that player. It changes nothing in the wiki.

**What a DM's assistant can do (ADR-150).** In your own view (not while viewing as a player, and never for players) the assistant can also create and edit pages, sheet fields, tags and relations, put pins and areas on maps, move pages to the trash, list a page's revisions and restore one, and list what is still hidden. New pages and map items start hidden from players, like everything else. Changes made this way appear in the page history as "via Assistant". It uses your session, so it can do only what you can, and it stops working the moment you are signed out or no longer a DM. It doesn't need the AI agents switch in Admin → Modules, which is only for `/mcp` tokens.

**The confirm rule.** Nothing the assistant does changes what players see until you click. Any change that would show something to players, hide something from them, or edit something they can already read (a live page), is not made. The chat shows a card instead that says what would change, from which audience to which, and who it reaches, with **Confirm** and **Decline**. Confirming makes that one change once; a card can't be used twice. A card expires after 15 minutes, or when you send your next message in that conversation, and then nothing happens. The card says which: "Replaced by a newer message" or "Not confirmed in time" (it also switches to that on screen when its time passes). If the server stops right after you click Confirm, the card says the result is unknown: check the page before asking again. Every `set_audience` that would change something shows a card, even when it only narrows; a call that changes nothing, or is invalid, gets a plain answer. The assistant is told afterwards whether you confirmed, declined or let it expire, and doesn't repeat it. Cards live only in your own chat; players never see them.

**The Plothole finder (ADR-162).** In their own view a DM also gets a **Plothole finder** button on the Assistant page. It checks the pages of a universe that changed since the last check, or every page (up to 100), one at a time in the background: the model gets each page with up to eight connected pages, as a DM sees them (DM secrets and players' display names included), and reports contradictions, impossible timelines, characters who know what they couldn't, and loose ends. Only DMs see checks and what they found. One check runs at a time, and chats wait for the model between its pages. It changes nothing in the wiki. Checks are in backups, not in the JSON export.

**Memory cost.** The default model, Inkling 2 Mini (ADR-159), is a 26-billion-parameter mixture of experts of which about 3.4 billion work on each word, so it writes faster than its size suggests but needs about 20 GB of memory: GPU memory, or RAM for the part that doesn't fit on the GPU. It thinks before it answers (`ASSISTANT_THINK`), which helps with rules and judgement but adds to every answer. On a processor alone it answers, but slowly (a long answer can take minutes). The write tools take room in the model's context, so `ASSISTANT_NUM_CTX` defaults to 16384, as does Sourcebooks, which shares the model; the lowest allowed value is `ASSISTANT_NUM_CTX=12288` (smaller values are refused at start, the DM's tools need that room). Models can be unreliable at tool calls, so read what the assistant says it did, and check the history. Inkling 2 Mini writes English best; German answers are weaker. Gemma 4 12B, in the card's list, needs about half the memory and answers faster. Any other model that calls tools works too: set `ASSISTANT_MODEL`, for example `qwen2.5:14b-instruct-q4_K_M`, and pull it.

**Sourcebooks in the Assistant (ADR-154).** With Sourcebooks on, a DM's Assistant (own view only, never for players) can also look things up in your library, ask its rulebook model, and roll on tables. The result shows as a card in the chat: a statblock, a cited answer, suggestions or a roll, with buttons such as **Roll again** that send that command as your next message. The Sourcebooks page then points to the Assistant instead of showing its own Ask tab, as long as the Assistant can answer and may read your books; it keeps the Ask tab while the Assistant is off, can't be reached, or (with the cloud model) is kept from the rulebook text. The cards are stored in the chat, so they hold text from your books and are in backups (not in the JSON export); deleting the conversation deletes them, and switching Sourcebooks off keeps them. After the Assistant has read rulebook text it cannot change the wiki for the rest of that answer: it tells you what it would change, and you ask for it in your next message. The model reads the result as data, and the card is only for you.

**One GPU, many people.** Answers line up in order and the chat says when it is waiting. By default one answer is written at a time (`ASSISTANT_CONCURRENCY`), each person can have one answer running, an answer may take five minutes and eight lookups, a message may have 2,000 characters, and each person can send about 20 messages a minute. A closed tab or sleeping phone doesn't cancel an answer; **Stop** does.

## DM suggestions

An optional module for the table (ADR-156). Turn it on under **Game master → Modules → DM suggestions**. It needs the Assistant's language model ([AI assistant](#ai-assistant)); without one the switch stays off.

- **Suggest skill and DC.** Highlight the passage a player wants to learn, choose the player and say how they try to find out ("she studies the carvings by torchlight"). You get one to three fitting checks, such as Investigation or Arcana, each with DC steps and what the player would learn at each step.
- **Suggest knowledge after roll.** Enter the skill and the total the player rolled. You get the text the player learns, which you can edit. **Reveal** puts it on the page right after the highlighted passage, in a secret block that only that player (and DMs) can see. The block's label ("Arcana check: 17") is for DMs only.
- **What the model reads:** the highlighted text, your note, the roll, and what that player can already see: their view of the page and of their own character. Nothing else from your notes is sent, so a suggestion can only repeat what you highlighted. Each suggestion is one call to the same model and queue as the Assistant.
- **The player must see the page.** If they can't, you still get suggestions, but Reveal waits until you share the page with them.
- Highlighting works with a mouse or touch; the **DM suggestions** button in the page tools opens the same dialog with your last highlight, or empty to paste the text.

## Optional: Sourcebooks, the D&D library assistant

Sourcebooks lets DMs search their own D&D PDF library from inside Loreforge:
- **Ask** answers rules questions with page citations.
- **Look up** shows statblocks and other entries, with a picture of the source page.
- **Suggest and roll** picks monsters or items that fit a scene, and rolls on the books' random tables.
- **Foundry VTT export** downloads one entry or the whole library.

Players never see any of it. Sourcebooks is an optional module. The default image holds its code, but it is off (its API answers 404) and nothing extra runs until a DM installs it (ADR-133, ADR-158). The service behind it lives in [`modules/dnd-rag`](modules/dnd-rag/README.md).

**What it needs** is far more than Loreforge alone:
- **Disk:** about 45 GB for the service image, the model server and its models (the language model, Inkling 2 Mini, is about 19 GB), plus your PDFs and an index of about 5 % of their size.
- **Memory:** 32 GB of RAM, because the language model alone takes about 20 GB when it doesn't fit on a GPU.
- **GPU (optional):** an NVIDIA GPU makes answers much faster. With 24 GB the whole model fits; with less (8 GB or more), Ollama keeps the rest in RAM, which is slower but still faster than the processor alone. On a CPU, answers can take several minutes, while lookups and rolls stay quick. The GPU needs the NVIDIA Container Toolkit; Docker Desktop on Windows with WSL2 includes it.

**Turn it on with one click (ADR-153, ADR-158).** A small helper container, the module manager, builds and starts the service, downloads its models with progress, and removes it again, all from **Game master → Modules**. It starts with `docker compose up -d`, so there is nothing to add to `.env`.
1. Start Loreforge from a checkout, as under "Try it on your computer". After you update your checkout, run `docker compose up -d --build` again. No image of the service is published, so the manager builds it from this checkout, and the service and Loreforge must speak the same version of their contract.
2. Sign in as a DM, open **Game master → Modules** and choose **Install Sourcebooks**. It first checks the server: the free space, whether there is a GPU, and what is already there to keep. Then it builds the service, downloads its search models and the language model, and starts it. The first install takes a while, and you can leave the page meanwhile. Sourcebooks switches on when it has finished, and **Sourcebooks** appears in the sidebar. If a step fails, the card says which one and why, with what Docker printed, and installing again carries on where it stopped.

With the image without Sourcebooks (`LOREFORGE_FEATURES=` in `.env`) there is no Sourcebooks card; the Assistant's model server can still be installed.

About the module manager:
- It works in the same compose project as Loreforge, with the same settings, so an install made by hand (below) is taken over as it is, with its library.
- Loreforge talks to it over an internal network, with a token the manager keeps in its own volume (`MODMAN_URL`, `MODMAN_TOKEN_FILE`). Loreforge makes the service's token itself and keeps it in its data directory, so you don't set `RAG_URL` or `RAG_TOKEN`. If you have set them, Loreforge keeps using them and hands `RAG_TOKEN` to the manager.
- **Uninstall** keeps the PDFs, the index and the models unless you tick them. Folders set with `RAG_PDF_DIR` or `RAG_MODELS_DIR` are never deleted. It removes the service's image; Docker's build cache stays, so installing again is quicker.
- A GPU is found from Docker (the NVIDIA runtime). Set `MODMAN_GPU=on` or `off` in `.env` to decide yourself. `RAG_PDF_DIR` and `RAG_MODELS_DIR` must be absolute paths on the host for it.
- With nothing there yet, an install needs about 50 GB free where Docker keeps its data, and refuses to start with less.
- It is the only container with the Docker socket, which gives full control of the host. It runs only its own fixed commands for the Sourcebooks and Assistant services, publishes no port, sits on an internal network, has every capability dropped and a read-only file system, and answers only requests with its token. If Loreforge were taken over, an attacker could ask it to install or remove those modules, not to run other Docker commands. It runs on every install. To not run it, set `MODULE_MANAGER_SCALE=0` in `.env` and run `docker compose up -d`, or stop it for a while with `docker compose stop module-manager`. Sourcebooks keeps running; only installing and removing need the manager.
- After updating your checkout, run `docker compose up -d --build` again, so the manager starts the services of that release. Every `up` rebuilds the manager from Docker's cache.
- After an install from the app, don't start the service with `--profile rag` by hand: it would start without the token Loreforge made. If you restore a backup onto a server where the service still runs, uninstall and install it again (keeping the library), because the restored Loreforge makes a new token.
- The same steps work from a terminal: `docker compose exec module-manager loreforge-modman preflight|install|status|uninstall sourcebooks` (`uninstall` takes `--delete-library` and `--delete-models`).
- Docker Desktop works. Podman and rootless Docker aren't supported.
- The manager also installs the Assistant's model server (`install assistant` from a terminal, or **Install the model server** on the Assistant's card), in every image. It shares Sourcebooks' Ollama instead of starting a second one. An existing Ollama is adopted as it is: its volume and models are never moved, and the install downloads the assistant's model only if it is missing. The card needs a manager built from this checkout (`docker compose up -d --build`), because an older manager does not know the Assistant.

**Moving an existing Sourcebooks install onto the shared model server (once).** An install from before the Assistant module runs an older Ollama (0.5.4) that the assistant cannot use, and it has no `ollama` alias for Loreforge to reach. One from before Inkling 2 Mini runs Ollama 0.40.17, which can't load the new default model; the same command moves it (then see "Moving to Inkling 2 Mini" below). The manager does not recreate a model server that already exists (it can't know whether you started it with the GPU file), so you do it once by hand. After `git pull` (and `docker compose pull loreforge` for the new image), run, in the folder with your compose file:

```sh
docker compose --profile rag up -d --build --no-deps module-manager rag-ollama loreforge
```

If you use the GPU file, name it first, or the model server comes back on the CPU:

```sh
docker compose -f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml --profile rag up -d --build --no-deps module-manager rag-ollama loreforge
```

This rebuilds the module manager, recreates `rag-ollama` (new image, the `ollama` alias, the new network; its volume and models are kept) and recreates Loreforge so it joins the network. Sourcebooks answers pause for the few minutes the model server takes to come back, and the new Ollama image needs about 4 GB of free disk space; the old image stays until you remove it (`docker image rm ollama/ollama:0.5.4`). The command names its services on purpose: **do not run a bare `docker compose up -d` for this.** It would recreate the `rag` service, and for an install made from the app its token is kept in Loreforge's data folder, not in `.env`, so the service would restart without it and refuse to start. `--no-deps` keeps compose from recreating `rag` as a dependent. After the command, ask Sourcebooks a question to check it still answers, then choose **Install the model server** on the Assistant's card. Going back to Ollama 0.5.4 is not supported: whether the old version can still read models a newer one downloaded into the same volume has not been checked.

**Moving to Inkling 2 Mini (once, ADR-159).** Sourcebooks, the assistant and DM suggestions used Qwen 2.5 14B before; they now use Inkling 2 Mini (`inkling-2-mini:26b-a5b`). After the update the assistant and Sourcebooks ask for the new model at once (each card says when it isn't downloaded yet); Sourcebooks needs its service rebuilt for this release too. To move:
1. Run the command above (the Assistant's card shows it too). It moves the model server to Ollama 0.40.22 and keeps the models it has.
2. On the Sourcebooks card choose **Uninstall**, leave both boxes unticked, then **Install**. This rebuilds the service for this release, downloads the Assistant's model (Inkling 2 Mini, about 19 GB, so keep that much free) and starts it again; the library and the index stay. Set up by hand, pull the model with the commands under "The language model" below instead, then run `docker compose --profile rag up -d --build`.
3. If the Assistant's card then says the model isn't downloaded yet, choose **Install again** there. Without Sourcebooks, this is the only step after the first.
4. Loreforge deletes Qwen (about 9 GB) from the model server the manager installed once Inkling 2 Mini is there and the rebuilt Sourcebooks asks for it too (ADR-161). On a model server you set up by hand, free the space yourself: `docker compose --profile rag exec rag-ollama ollama rm qwen2.5:14b-instruct-q4_K_M`.

To keep Qwen instead, set `ASSISTANT_MODEL=qwen2.5:14b-instruct-q4_K_M` in `.env`: the assistant, DM suggestions and Sourcebooks all keep using it, and nothing is deleted.

**Or set it up by hand.**
1. Add to `.env` next to `docker-compose.yml` (the default image already has the module):

   ```sh
   LOREFORGE_TAG=0.2.1             # the release you check out in step 2
   RAG_URL=http://rag:8000
   RAG_TOKEN=<64 random hex characters, e.g. from: openssl rand -hex 32>
   ```

2. Build and start both, from a checkout of the release you run (as above):

   ```sh
   docker compose pull loreforge
   docker compose --profile rag up -d --build
   # with an NVIDIA GPU:
   docker compose -f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml --profile rag up -d --build
   ```

   To avoid typing the flags each time, add `COMPOSE_PROFILES=rag` and `COMPOSE_FILE=docker-compose.yml;modules/dnd-rag/compose.gpu.yml` to `.env`. On Linux and macOS, use `:` instead of `;`.
3. Fill the library the first time (below), then sign in as a DM. **Sourcebooks** appears in the sidebar, with a status card that says what is missing. Under **Game master → Modules** a DM can switch the module off and on again at any time, without touching `.env` or the containers.

**Fill the library the first time.**
The service and its model server have no internet access on purpose, so the two downloads below run in temporary containers. The module manager does both for you; set up by hand, run them yourself. Volume names start with your compose project name, which is the folder name (`docker volume ls` shows them); the examples use `loreforge`.

- **The search models** (once):

  ```sh
  docker run --rm -e ALLOW_NETWORK=1 -e HF_HUB_OFFLINE=0 -e TRANSFORMERS_OFFLINE=0 \
    -v loreforge_rag-models:/models loreforge-rag:local python -m scripts.fetch_models
  ```

- **The language model** (once): the one the Assistant uses, which Sourcebooks asks for too (ADR-161; Inkling 2 Mini unless a DM picked another on the Assistant's card, or `ASSISTANT_MODEL` names one). The service has no model of its own: Loreforge names it with every question, and the Sourcebooks page says when the model server doesn't have it.

  ```sh
  docker run -d --name rag-pull -v loreforge_rag-ollama:/root/.ollama ollama/ollama:0.40.22
  docker exec rag-pull ollama pull inkling-2-mini:26b-a5b
  docker rm -f rag-pull
  ```

- **Your books.** Upload PDFs under **Sourcebooks → Library**. Files can be up to `RAG_MAX_UPLOAD_MB`, 1536 MB by default. Each one is indexed in the background; a scanned book goes through OCR and can take a while.
  - For many books at once, copy them into the `rag-pdfs` volume, run `docker compose --profile rag run --rm rag rag ingest`, then `docker compose restart rag`.
  - `rag ingest --help` lists the other options (`--prune`, `--rebuild`, `--file`).

**Settings.**

| Variable | Default | Meaning |
|---|---|---|
| `LOREFORGE_FEATURES` | `rag` | The default runs the image tagged `-rag`, which holds the code for Sourcebooks. Empty runs the image without it. |
| `MODULE_MANAGER_SCALE` | `1` | `0` keeps the module manager from running (0 or 1 only). |
| `RAG_URL` | (none) | Set up by hand: where Loreforge reaches the service, `http://rag:8000` in this compose file. |
| `RAG_TOKEN` | (none) | Set up by hand: the shared secret, at least 32 characters. Loreforge sends it, and the service refuses to start without it. |
| `MODMAN_URL` | `http://module-manager:8090` in this compose file | Where Loreforge reaches the module manager. Without it (and without `RAG_URL`), Sourcebooks isn't set up. |
| `MODMAN_TOKEN_FILE` | `/run/modman/token` | The manager's token, on the `modman-auth` volume both containers mount. |
| `MODMAN_GPU` | `auto` | `on` or `off` decides whether the manager gives the service the GPU. |
| `RAG_MAX_UPLOAD_MB` | `1536` | Largest PDF upload. A reverse proxy in front needs a body limit at least this big. |
| `RAG_CHAT_TIMEOUT_SECS` | `330` | How long Loreforge waits for an answer. |
| `RAG_PDF_DIR`, `RAG_MODELS_DIR` | named volumes | Host folders to use instead of the `rag-pdfs` and `rag-models` volumes. |

**What it can and can't reach.**
- Only DMs can use it. Players get 403, and while you view as a player the page is hidden.
- The service publishes no port, and it and its model server sit on internal networks with no route out. Only Loreforge reaches the service, and it sends its token with every request (`RAG_TOKEN`, or the one it made in `sourcebooks.token` in its data directory). The `rag-gateway` and `ollama-gateway` networks stay empty until a module is installed (or the `rag` or `assistant` profile runs). The `modman` network holds Loreforge and the module manager; it is empty only with `MODULE_MANAGER_SCALE=0`. `ollama-gateway` is internal too: its only members are Loreforge and the model server, which the assistant shares (and the Assistant's marker service, which has no network at all).
- The PDFs, the index and every exported file contain your books in full. Treat the volumes like the books themselves.

**Backups.** `loreforge backup` covers the campaign, not Sourcebooks (nor the token Loreforge made for it). The PDFs are what matters: the index can be rebuilt from them with `rag ingest --rebuild`, which takes hours. To keep a copy of the PDFs:

```sh
docker run --rm -v loreforge_rag-pdfs:/v:ro -v "$PWD":/backup debian:trixie-slim tar -cf /backup/rag-pdfs.tar -C /v .
```

**Switch it off for a while.** Under **Game master → Modules**, turn off **Use Sourcebooks**. The page and its link disappear for every DM and its API answers 404, as in a build without the module, while the service, the library and the settings stay as they are. Turning it on again brings everything back. It can be turned on while `RAG_URL` and `RAG_TOKEN` are set, or once the module manager has installed it.

**Remove it.** Installed from the app, choose **Uninstall** under **Game master → Modules** and tick the library and the models if you want them gone too. Nothing in `.env` has to change. Set up by hand:
1. Run `docker compose --profile rag --profile assistant stop rag rag-ollama assistant`. This stops the model server the assistant shares too; if you use the assistant, switch it to another model first or leave `rag-ollama` running.
2. Remove the Sourcebooks lines you added to `.env` (`RAG_URL`, `RAG_TOKEN`), including `COMPOSE_PROFILES` and `COMPOSE_FILE` if you added them. Otherwise the next `up` starts the service again, and without its token it restarts in a loop.
3. To also leave out the Sourcebooks code, put `LOREFORGE_FEATURES=` (empty) in `.env`, run `docker compose pull loreforge`, then `docker compose up -d`. The pull gets the image without Sourcebooks, which must also be at least as new as any update installed from the app. Without that line the `-rag` image stays, and Sourcebooks is only off. The campaign is untouched: the module keeps only its on/off switch in Loreforge's database. The Sourcebooks volumes stay until you delete them.

**Good to know.**
- Sourcebooks and the assistant share one model server and one model (the one picked on the Assistant's card, `inkling-2-mini:26b-a5b` by default), with the same context size (16384), so Ollama keeps it loaded between them. Don't run another copy of the DnD RAG on the same GPU at the same time: the model alone is larger than an 8 GB GPU.
- On Windows, Docker Desktop's disk image doesn't shrink by itself when you delete volumes.

## Troubleshooting

- **`docker compose pull` or `up` says the image isn't found, or access is denied.** Either no release has been published yet, or its image isn't public yet. Until then, build from source (see [Images and versions](#images-and-versions)).
- **The setup link is gone from the logs.** Restart the container (`docker compose restart loreforge`). The server prints a new link as long as no account exists.
- **Saving fails with "The request was blocked because it didn't come from this site".** `PUBLIC_URL` doesn't match the address in the browser. Use exactly the scheme, host and port people type.
- **The log warns about plain http.** Without HTTPS on an address other than `localhost`, session cookies can't be marked `Secure`, and anyone on the network path can read them. Serve over HTTPS (see above).
- **On Windows, `docker compose exec loreforge rm /data/…` or the restore can't find the file.** Git Bash turns arguments that look like paths into Windows paths. Run the commands in PowerShell, or put `MSYS_NO_PATHCONV=1` in front of them.
- **A big map upload fails.** Raise `MAX_MAP_UPLOAD_MB`, and also your proxy's body limit. Make sure the server has about 1 GB of free memory.
- **The server stops with "another … server is already using the data directory".** Two servers, such as two containers on one volume, use the same `DATA_DIR`, and only one may at a time. Stop the other one, or give each its own data directory. Commands such as `loreforge backup` run beside the server and aren't affected, but `loreforge restore` refuses while a server uses the data directory.
- **The wiki doesn't come back after an update.** Read the log with `docker compose logs loreforge` (add `--tail 100` for the latest lines). Lines that start with `Loreforge updates:` come from the launcher that starts a new version or rolls it back, such as `starting the update 0.2.1 on trial (attempt 1 of 2)` or `rolling the update 0.2.1 back to the image's version: …`. A new version that doesn't get through its start in time ends with `the update 0.2.1 on trial did not confirm within 300 seconds; stopping`, and Docker starts the container again. If the container stays stopped, it has no restart policy: start it with `docker compose up -d`.
- **The Modules cards say Loreforge can't reach the module manager, and `docker compose up -d --build` changes nothing.** The manager may run and still be unusable. Read `docker compose logs --tail 40 module-manager loreforge`: Loreforge's lines say what failed. "The module manager's token can't be read from /run/modman/token: Permission denied" means your compose file is from 0.2.0 or earlier, where Loreforge wasn't in the token file's group. Run `git pull`, then `docker compose up -d`. (Without the pull, a `docker-compose.override.yml` next to `docker-compose.yml` with `services: loreforge: group_add: ["10001"]` does the same; delete it after the pull.)
- **A command says "An update is being installed. Try again in a minute."** A new version is on trial. Wait until the Updates page shows how the update ended, then run the command again.
- **The log says "a command still has the database open, so the update can't be rolled back yet".** A command such as `loreforge reindex` still runs. The next start, once it has finished, rolls the update back.
- **The server stops with "the database was migrated by a newer version of Loreforge" or "the database was opened by version … of Loreforge, which is newer than this version".** The image is older than the version that last ran on this data: for example, `LOREFORGE_TAG` was set back below a version that ran as an image, Sourcebooks was switched on or off with an image older than an update from the app, or an update from the app can no longer be started (its files were damaged; the lines starting with `Loreforge updates:` say why). Older code never runs on data a newer version used, even when that version changed no table. Run an image of that version or newer (`docker compose pull`), or go back with a backup (see [Going back to an older version](#going-back-to-an-older-version)).
- **A command or the server stops with "… was written by a newer launcher …: pull the current image".** A newer image ran on this data. Run `docker compose pull`, then `docker compose up -d`.
- **The Updates page can't install.**
  - "There isn't enough free space": free some disk space where the data volume lives. On Docker Desktop, raise its disk limit (see [Docker Desktop on Windows](#docker-desktop-on-windows)).
  - "Not while the data directory is mounted noexec": mount the data volume without `noexec`, or update with new images.
  - "The server isn't running the update it installed last": restart it (`docker compose restart loreforge`), then try again.
  - "GitHub couldn't be reached": check the server's internet connection and proxy (see [Behind a proxy](#behind-a-proxy)). "GitHub asked us to wait": GitHub limits requests per address, and other machines behind the same address count too; try again later.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md). The product brief is [docs/SPEC.md](docs/SPEC.md), the design decisions are in [docs/DECISIONS.md](docs/DECISIONS.md), and the security review is [docs/SECURITY_REVIEW.md](docs/SECURITY_REVIEW.md).

## License

[AGPL-3.0-or-later](LICENSE). If you run a modified version for others, you must offer them its source code.
