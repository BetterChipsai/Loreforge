# Self-hosting

This page is for whoever runs the server. Every detail and setting is in the [README](https://github.com/BetterChipsai/Loreforge#readme); this is the short path.

## What you need

- A machine with Docker and Docker Compose. A small VPS or a home server is enough, with about 1 GB of RAM and disk space for your images and maps.
- For access over the internet, a domain name pointing at the machine.

## Try it

```sh
git clone https://github.com/BetterChipsai/Loreforge.git loreforge
cd loreforge
docker compose up -d
docker compose logs loreforge
```

The log shows a one-time setup link, such as `http://localhost:8080/setup#token=…`. Open it and create the first DM account. From the next release, Loreforge then shows your recovery key once: save it (see [Your recovery key](Running-your-group.md#your-recovery-key)). Then invite your players from **Game master → Players & invites** (see [Running your group](Running-your-group.md)).

![The recovery key, shown once after setup](images/recovery-key-setup.png)

## Put it online with HTTPS

The bundled Caddy gets and renews a certificate for you.

1. Point your domain's DNS at the server, and open ports 80 and 443.
2. Next to `docker-compose.yml`, create `.env`:

   ```sh
   LOREFORGE_DOMAIN=wiki.example.com
   PUBLIC_URL=https://wiki.example.com
   TRUSTED_PROXIES=172.28.0.10
   LOREFORGE_PORT=127.0.0.1:8080
   ```

3. Start it with `docker compose --profile tls up -d`.

`PUBLIC_URL` must be exactly the address people type. If saving fails with "The request was blocked because it didn't come from this site", check it first. Using your own reverse proxy instead? See [the README](https://github.com/BetterChipsai/Loreforge#run-it-on-a-server-with-https).

## Updates

Most releases install from the browser: a DM opens **Game master → Updates** and clicks **Install update**. Loreforge checks the release's signature, tests it on a copy of the database, makes a backup and restarts. If the new version fails to start, the old one comes back by itself. This needs the restart policy in `docker-compose.yml` (`restart: unless-stopped`).

When the Updates page says a release needs a new image, make a backup, then:

```sh
docker compose pull
docker compose up -d        # add --profile tls if you use it
```

`UPDATE_CHECK` decides whether Loreforge looks for releases by itself (`daily`), only when a DM asks (`manual`, the default) or never (`off`).

## Backups

A DM downloads one under **Game master → Backup & export**. From the command line, for a nightly job:

```sh
docker compose exec -T loreforge loreforge backup --output - > loreforge-backup-$(date +%F).tar
```

A backup holds the whole campaign, every secret and the password hashes. Keep it off the server, and treat it like the server. To restore one, follow [Restore](https://github.com/BetterChipsai/Loreforge#restore): it needs an empty data volume.

## Locked out

A DM who saved their [recovery key](Running-your-group.md#your-recovery-key) needs no terminal: **Forgot your password?** on the sign-in page. Another DM can also create a reset link for anyone.

On the server you can reset any account's password, a DM's or a player's. Print a one-time reset link (it works once, for 24 hours, for an active account):

```sh
docker compose exec loreforge loreforge reset-password --username <name>
```

Or set the new password directly, from a file:

```sh
docker compose exec -T loreforge loreforge reset-password --username <name> --password-stdin < password.txt
```

Either way the account is signed out everywhere, and a DM's recovery key stops working; they create a new one under **Account**.

## Optional parts

**Assistant.** A DM sets it up under **Game master → Modules → Assistant** (see [Assistant](Assistant.md#set-up-the-assistant)), and picks the model there. Four ways to give it a model:
- **One click.** The module manager (below) starts with `docker compose up -d`, so a DM can click **Install the model server**. It uses the Ollama that Sourcebooks shares and needs no setting. If you installed Sourcebooks before the Assistant existed, or before the move to Inkling 2 Mini, its model server is older than the model needs (Ollama 0.40.18 or newer), and the oldest ones have no `ollama` name for Loreforge to reach. After `git pull`, run this once in the folder with your compose file (put `-f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml` in front if you use the GPU file):

  ```sh
  docker compose --profile rag up -d --build --no-deps module-manager rag-ollama loreforge
  ```

  Never use a bare `docker compose up -d` for this: it would restart the Sourcebooks service without the token Loreforge made for it. The command keeps your library and models, and Sourcebooks pauses for a few minutes while the model server is recreated. Then, if Sourcebooks is installed, uninstall it (keeping the library and models) and install it again: this release changes how Loreforge and the Sourcebooks service talk, and Sourcebooks now uses the Assistant's model; if the Assistant's card says the model isn't downloaded yet, click **Install again** there. The README's "Moving to Inkling 2 Mini" has the details, and how to keep Qwen instead.
- **Ollama on another computer.** A computer in your network with a big GPU can run the model. Install [Ollama](https://ollama.com) 0.40.18 or newer there and make it listen on the network: set `OLLAMA_HOST=0.0.0.0` for the Ollama service (Ollama's FAQ shows how on each system) and allow port 11434 in its firewall. Pull the model the DM picked (the card shows the command), for example `ollama pull inkling-2-mini:26b-a5b`. The DM then enters that computer's IP address on the card. Ollama has no password, so keep that port inside your network.
- **Your own Ollama.** Run [Ollama](https://ollama.com) where the container can reach it, ideally on a machine with a GPU, and pull a model that can call tools. The default is Inkling 2 Mini (`ollama pull inkling-2-mini:26b-a5b`, about 19 GB, needs Ollama 0.40.18 or newer and about 20 GB of memory); for another model, set `ASSISTANT_MODEL` in `.env` (Ollama 0.8 or newer). Then set `OLLAMA_URL` in `.env`, for example `http://host.docker.internal:11434`, and run `docker compose up -d`. On Linux the container also needs `extra_hosts: ["host.docker.internal:host-gateway"]` to reach the host. A value set here always wins over the one-click install.
- **The Claude API.** Nothing to install: a DM adds an API key on the card. It sends chats to Anthropic, so it is off until a DM confirms it, and you can forbid it with `ASSISTANT_CLOUD=off` in `.env`. Behind a proxy, `api.anthropic.com` must be let through without TLS inspection, and the proxy's operator could read the key. The key is kept in a file in the data volume, so a snapshot of the volume contains it.

Details: [AI assistant](https://github.com/BetterChipsai/Loreforge#ai-assistant).

**Sourcebooks and the module manager.** There is nothing to set up in `.env`. `docker compose up -d` runs the image with the Sourcebooks code (Sourcebooks stays off) and starts the module manager, a small helper that installs Sourcebooks when a DM clicks **Install Sourcebooks** (see [Sourcebooks](Sourcebooks.md)) and the Assistant's model server when a DM clicks **Install the model server**. The first `up` builds the manager from your checkout, which takes a few minutes; run `docker compose up -d --build` again after each `git pull`. No image of the Sourcebooks service is published, so it is built from your checkout too.

The manager is the only container with access to Docker, and it runs only its own fixed commands. If Loreforge were taken over, an attacker could ask it to install or remove those two modules, not to run other Docker commands. You can change two things in `.env`:

```sh
MODULE_MANAGER_SCALE=0   # don't run the module manager (0 or 1 only)
LOREFORGE_FEATURES=      # empty: run the image without Sourcebooks
```

An install that has `LOREFORGE_FEATURES=rag` or `COMPOSE_PROFILES=modules` from earlier can remove those lines. To update such an install, run `git pull` and `docker compose up -d --build` once.

**AI agents** need nothing installed. For claude.ai, Loreforge must be on HTTPS and reachable from the internet. A reverse proxy must pass `/mcp`, `/.well-known/` and `/oauth/` through, with the `Authorization` header; the bundled Caddy does.

## Settings

Everything is an environment variable in `.env`; **Game master → Settings** shows the values in use. The ones you're most likely to change are `PUBLIC_URL`, `MAX_UPLOAD_MB` (images, 20 by default) and `MAX_MAP_UPLOAD_MB` (maps, 200). The full list is in [Configuration](https://github.com/BetterChipsai/Loreforge#configuration). Run `docker compose up -d` after a change; `docker compose restart` keeps the old values.

## When something goes wrong

- **The setup link is gone from the log:** `docker compose restart loreforge` prints a new one, as long as no account exists.
- **A big map upload fails:** raise `MAX_MAP_UPLOAD_MB` and your proxy's body limit, and make sure the server has about 1 GB of free memory.
- **The wiki doesn't come back after an update:** read `docker compose logs --tail 100 loreforge`. Lines starting with `Loreforge updates:` say what happened.
- **The Modules page says Loreforge can't reach the module manager, though you started it:** read `docker compose logs --tail 40 module-manager loreforge`. If Loreforge's lines say the manager's token can't be read ("Permission denied"), your compose file is from 0.2.0 or earlier: run `git pull`, then `docker compose up -d`.

More in [Troubleshooting](https://github.com/BetterChipsai/Loreforge#troubleshooting).
