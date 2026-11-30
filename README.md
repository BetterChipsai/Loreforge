# Loreforge

A self-hosted, open-source campaign wiki for one tabletop group. The DM documents the world and the campaign, and every player sees exactly what the DM has revealed to them, down to a single paragraph.

- **Pages** for characters, regions, sites, session logs and free-form articles. They have structured sheets, relations, mentions, revisions and a trash.
- **Secrets at any level.** You can hide a whole universe, a page, a section, a single field, a paragraph, a relation, or a map pin or area. Reveal it to all players or to some of them with one click.
- **Maps** with floors, overlays, pin groups, areas and deep links. Large maps are tiled.
- **Search and a "New for you" feed** for each player, built only from what that player can see.
- **View as player**, so you can check what someone sees before the session.
- **English and German**, dark and light themes, and phone-friendly.
- **Optional: Sourcebooks**, a DM-only assistant for your own D&D PDF library (see below).

The server checks every visibility rule before anything leaves it. A player's browser never receives text that player isn't allowed to read.

## What you need

- A machine with Docker and Docker Compose. A small VPS or a home server is enough.
- About 1 GB of RAM, because tiling a large map image is the most memory-hungry task. Plus disk space for your images and maps.
- For access over the internet, a domain name pointing at the machine. The bundled Caddy setup gets the TLS certificate for you.

Loreforge is built for one group: a few DMs and up to about 12 players per instance.

## Try it on your computer

```sh
git clone <this repository> loreforge
cd loreforge
docker compose up -d --build
docker compose logs loreforge
```

The logs show a one-time setup link like `http://localhost:8080/setup#token=…`. Open it, then create the first DM account. Only that link can create the first account, and a restart prints a new one until an account exists.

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
   docker compose --profile tls up -d --build
   docker compose logs loreforge      # the setup link, now with your domain
   ```

With an `https` `PUBLIC_URL`, session cookies are marked `Secure` and the server sends HSTS.

**Another reverse proxy** works too. Keep these points in mind:
- Forward requests to port 8080.
- Set `PUBLIC_URL` to the address people type.
- Set `TRUSTED_PROXIES` to the proxy's address, so rate limits see real client addresses. List the proxy's exact address, not a whole network such as `10.0.0.0/8`: the server believes the `X-Forwarded-For` header from every address you list, so a client inside a trusted network could choose its own address and get around the sign-in limits.
- Allow request bodies as large as `MAX_MAP_UPLOAD_MB`. For example, nginx needs `client_max_body_size 200m;`.
- The server rejects changes whose `Origin` doesn't match `PUBLIC_URL`. If saving fails with "The request was blocked because it didn't come from this site", check this setting first.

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
| `UPDATE_CHECK` | `manual` | Whether the server may ask GitHub for a newer release: `manual` only when a DM chooses **Check for updates**, `daily` also once a day by itself, `off` never. GitHub then sees the server's address and nothing else. |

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

### Restore

A restore needs an empty data directory. On a new machine:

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

1. Make a backup (see above).
2. Get the new version, then restart:

   ```sh
   git pull
   docker compose pull
   docker compose up -d --build        # add --profile tls if you use it
   ```

The database is migrated automatically on start. There are no downgrades: to go back, restore the backup with the older version.

## Accounts from the command line

If the only DM is locked out, or you prefer a terminal:

```sh
docker compose exec loreforge loreforge reset-password --username <name>     # prints a one-time reset link
docker compose exec -T loreforge loreforge reset-password --username <name> --password-stdin < password.txt
docker compose exec loreforge loreforge create-user --username <name> --role dm
```

A reset ends all of that account's sessions. The first account created this way must be a DM. `loreforge --help` lists every command, including `reindex`, which rebuilds search and the "New for you" feed.

## Optional: Sourcebooks, the D&D library assistant

Sourcebooks lets DMs search their own D&D PDF library from inside Loreforge:
- **Ask** answers rules questions with page citations.
- **Look up** shows statblocks and other entries, with a picture of the source page.
- **Suggest and roll** picks monsters or items that fit a scene, and rolls on the books' random tables.
- **Foundry VTT export** downloads one entry or the whole library.

Players never see any of it. Sourcebooks is an optional module: the standard build above doesn't contain it, and nothing extra runs until you turn it on (ADR-133). The service behind it lives in [`modules/dnd-rag`](modules/dnd-rag/README.md).

**What it needs** is far more than Loreforge alone:
- **Disk:** about 26 GB for the service image and its models, plus your PDFs and an index of about 5 % of their size.
- **Memory:** 16 GB of RAM is a good start.
- **GPU (optional):** an NVIDIA GPU with 8 GB or more brings answers down to one or two minutes. On a CPU they take much longer, while lookups and rolls stay quick. The GPU needs the NVIDIA Container Toolkit; Docker Desktop on Windows with WSL2 includes it.

**Turn it on.**
1. Add to `.env` next to `docker-compose.yml`:

   ```sh
   LOREFORGE_FEATURES=rag          # run the Loreforge image with the module
   RAG_URL=http://rag:8000
   RAG_TOKEN=<64 random hex characters, e.g. from: openssl rand -hex 32>
   ```

2. Build and start both:

   ```sh
   docker compose --profile rag up -d --build
   # with an NVIDIA GPU:
   docker compose -f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml --profile rag up -d --build
   ```

   To avoid typing the flags each time, add `COMPOSE_PROFILES=rag` and `COMPOSE_FILE=docker-compose.yml;modules/dnd-rag/compose.gpu.yml` to `.env`. On Linux and macOS, use `:` instead of `;`.
3. Sign in as a DM. **Sourcebooks** appears in the sidebar, with a status card that says what is missing.

**Fill the library the first time.**
The service and its model server have no internet access on purpose, so the two downloads below run in temporary containers. Volume names start with your compose project name, which is the folder name (`docker volume ls` shows them); the examples use `loreforge`.

- **The search models** (once):

  ```sh
  docker run --rm -e ALLOW_NETWORK=1 -e HF_HUB_OFFLINE=0 -e TRANSFORMERS_OFFLINE=0 \
    -v loreforge_rag-models:/models loreforge-rag:local python -m scripts.fetch_models
  ```

- **The language model** (once):

  ```sh
  docker run -d --name rag-pull -v loreforge_rag-ollama:/root/.ollama ollama/ollama:0.5.4
  docker exec rag-pull ollama pull qwen2.5:14b-instruct-q4_K_M
  docker rm -f rag-pull
  ```

- **Your books.** Upload PDFs under **Sourcebooks → Library**. Files can be up to `RAG_MAX_UPLOAD_MB`, 1536 MB by default. Each one is indexed in the background; a scanned book goes through OCR and can take a while.
  - For many books at once, copy them into the `rag-pdfs` volume, run `docker compose --profile rag run --rm rag rag ingest`, then `docker compose restart rag`.
  - `rag ingest --help` lists the other options (`--prune`, `--rebuild`, `--file`).

**Settings.**

| Variable | Default | Meaning |
|---|---|---|
| `LOREFORGE_FEATURES` | (empty) | `rag` runs Loreforge with Sourcebooks: the image tagged `-rag`. |
| `RAG_URL` | (none) | Where Loreforge reaches the service: `http://rag:8000` in this compose file. |
| `RAG_TOKEN` | (none) | The shared secret, at least 32 characters. Loreforge sends it, and the service refuses to start without it. |
| `RAG_MAX_UPLOAD_MB` | `1536` | Largest PDF upload. A reverse proxy in front needs a body limit at least this big. |
| `RAG_CHAT_TIMEOUT_SECS` | `330` | How long Loreforge waits for an answer. |
| `RAG_PDF_DIR`, `RAG_MODELS_DIR` | named volumes | Host folders to use instead of the `rag-pdfs` and `rag-models` volumes. |

**What it can and can't reach.**
- Only DMs can use it. Players get 403, and while you view as a player the page is hidden.
- The service publishes no port, and it and its model server sit on internal networks with no route out. Only Loreforge reaches the service, and it sends `RAG_TOKEN` with every request. In a base install the `rag-gateway` network exists but stays empty.
- The PDFs, the index and every exported file contain your books in full. Treat the volumes like the books themselves.

**Backups.** `loreforge backup` covers the campaign, not Sourcebooks. The PDFs are what matters: the index can be rebuilt from them with `rag ingest --rebuild`, which takes hours. To keep a copy of the PDFs:

```sh
docker run --rm -v loreforge_rag-pdfs:/v:ro -v "$PWD":/backup debian:trixie-slim tar -cf /backup/rag-pdfs.tar -C /v .
```

**Turn it off.**
1. Run `docker compose --profile rag stop rag rag-ollama`.
2. Remove the three lines from `.env`, and `COMPOSE_PROFILES` and `COMPOSE_FILE` if you added them. Otherwise the next `up` starts the service again, and without its token it restarts in a loop.
3. Run `docker compose up -d --build`. The campaign is untouched, because the module stores nothing in Loreforge's database. The Sourcebooks volumes stay until you delete them.

**Good to know.**
- Only one language model fits on an 8 GB GPU. Don't run another copy of the DnD RAG on the same GPU at the same time.
- On Windows, Docker Desktop's disk image doesn't shrink by itself when you delete volumes.

## Troubleshooting

- **The setup link is gone from the logs.** Restart the container (`docker compose restart loreforge`). The server prints a new link as long as no account exists.
- **Saving fails with "The request was blocked because it didn't come from this site".** `PUBLIC_URL` doesn't match the address in the browser. Use exactly the scheme, host and port people type.
- **The log warns about plain http.** Without HTTPS on an address other than `localhost`, session cookies can't be marked `Secure`, and anyone on the network path can read them. Serve over HTTPS (see above).
- **On Windows, `docker compose exec loreforge rm /data/…` or the restore can't find the file.** Git Bash turns arguments that look like paths into Windows paths. Run the commands in PowerShell, or put `MSYS_NO_PATHCONV=1` in front of them.
- **A big map upload fails.** Raise `MAX_MAP_UPLOAD_MB`, and also your proxy's body limit. Make sure the server has about 1 GB of free memory.
- **The server stops with "another … server is already using the data directory".** Two servers, such as two containers on one volume, use the same `DATA_DIR`, and only one may at a time. Stop the other one, or give each its own data directory. Commands such as `loreforge backup` run beside the server and aren't affected, but `loreforge restore` refuses while a server uses the data directory.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md). The product brief is [docs/SPEC.md](docs/SPEC.md), the design decisions are in [docs/DECISIONS.md](docs/DECISIONS.md), and the security review is [docs/SECURITY_REVIEW.md](docs/SECURITY_REVIEW.md).

## License

[AGPL-3.0-or-later](LICENSE). If you run a modified version for others, you must offer them its source code.
