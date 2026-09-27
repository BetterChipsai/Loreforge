# Loreforge

A self-hosted, open-source campaign wiki for one tabletop group. The DM documents the world and the campaign, and every player sees exactly what the DM has revealed to them, down to a single paragraph.

> **Status:** in development. See [docs/PROGRESS.md](docs/PROGRESS.md). A full self-hosting guide arrives with the first release (milestone M8).

## Quick start (Docker)

```sh
docker compose up --build
```

On first start the server prints a one-time setup link in `docker compose logs loreforge`. Open it to create the first DM account; only that link can do this. Then invite your players from **Players & invites**.

### Accounts from the command line

If the only DM is locked out, or you prefer a terminal:

```sh
docker compose exec loreforge loreforge reset-password --username <name>     # prints a one-time reset link
docker compose exec -T loreforge loreforge reset-password --username <name> --password-stdin < password.txt
docker compose exec loreforge loreforge create-user --username <name> --role dm
```

A reset ends all of that account's sessions. The first account created this way must be a DM.

## Development

You need:
- Rust (the version is pinned in `rust-toolchain.toml`)
- Node.js 24
- [sqlx-cli](https://github.com/launchbadge/sqlx) 0.9
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny)
- Docker, for the container build

```sh
cargo run -p loreforge-server             # API on http://localhost:8080
PUBLIC_URL=http://localhost:5173 \
  cargo run -p loreforge-server           # …when using the Vite dev server below
npm ci --prefix web
npm run dev --prefix web                  # UI on http://localhost:5173, proxies /api
cargo xtask ci                            # the full check suite (--quick skips e2e, Docker and actionlint)
```

The project conventions and commands are in [CLAUDE.md](CLAUDE.md), and the product brief is in [docs/SPEC.md](docs/SPEC.md).

## License

AGPL-3.0-or-later.
