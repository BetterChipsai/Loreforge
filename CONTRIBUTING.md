# Contributing

Thanks for helping. Loreforge is a campaign wiki whose whole point is that each player sees only what the DM revealed to them, so most of this guide is about keeping that promise.

## Set up

You need:
- Rust (the toolchain is pinned in `rust-toolchain.toml`; rustup installs it on first build)
- Node.js 24 and npm
- [sqlx-cli](https://github.com/launchbadge/sqlx) 0.9, only when you change queries or migrations
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), for the full check suite
- Docker, for the container build and the workflow linter

```sh
npm ci --prefix web
cargo run -p loreforge-server                                    # API on :8080
PUBLIC_URL=http://localhost:5173 cargo run -p loreforge-server   # when you use the Vite dev server
npm run dev --prefix web                                         # UI on :5173, proxies /api
```

The first start prints a one-time setup link for the first DM account. For a populated world, start from an empty `DATA_DIR` and run `cargo run -p loreforge-server --features dev-tools -- seed-demo`, which prints sign-in links for a DM and three players.

## Check your change

`cargo xtask ci` runs everything CI runs: the commit-email check, formatting, clippy with warnings as errors, Rust tests, the generated-code staleness checks, cargo-deny, the web lint, typecheck, unit tests and build, npm audit, the Playwright suite, the compose files (`docker compose config`, with and without `docker-compose.build.yml`), the Docker build (and that its `artifact` stage holds the image's very binary), an in-app update inside that image (`cargo xtask update-smoke --docker`, on Linux only: elsewhere the full run skips it and says so, and GitHub CI runs it) and actionlint. `cargo xtask ci --quick` skips those last five, which need a browser or Docker, while you iterate. A change is done when the full run passes.

The repository is public, and so is every address in its history. Commit with your GitHub noreply address (`git config --global user.email <id>+<name>@users.noreply.github.com`, shown under GitHub → Settings → Emails): `cargo xtask check-authors` refuses any other author, committer, trailer or tagger address, and CI runs it. Before you merge, squash, edit or revert anything on github.com, also turn on "Keep my email addresses private" there: GitHub otherwise writes your primary address into the commit it makes. The check only sees an address once it is in a commit, and by then a merge made on github.com is public.

Single tests:
- `cargo test -p loreforge-server --test <file> -- <name>`
- `npm test --prefix web -- <pattern>`
- `npx playwright test <file>` inside `web/`, after `cargo xtask e2e` has built the test binary once

## Generated files

Never edit these by hand:
- After changing an endpoint or a DTO, run `cargo xtask openapi`. It regenerates `web/src/api/openapi.json`, `schema.gen.ts` and `web/src/kinds/meta.gen.ts`.
- After changing a query or a migration, run `cargo xtask sqlx-prepare` and commit `.sqlx/`.
- After changing the editor's extensions, run `UPDATE_GOLDEN=1 npm test --prefix web -- golden`.

## The rules that keep secrets secret

The full list is the visibility invariants in [docs/SPEC.md](docs/SPEC.md) §4, also copied into [CLAUDE.md](CLAUDE.md). In practice:

- **Authorize on the server only.** Hiding something in the UI protects nothing. The client must never receive data its viewer may not see.
- **Send content only through the projection layer.** Handlers return `Reply<T>` built from a `Projected<T>`, which only `crates/domain` can create, and every route is registered with `api_routes!`. The compiler and `tests/route_registration.rs` enforce this.
- **Treat a hidden thing as a missing thing.** Look it up with one query that carries the whole visibility predicate, and answer 404, never 403. No title, id, count, timestamp or snippet of it may appear anywhere: search, backlinks, trees, maps, feeds, ETags.
- **Keep derived data narrow.** Search, backlinks and feeds are computed from each viewer's own projection. Narrowing happens inside the write transaction; background jobs may only refresh or widen.
- **Default to the DM.** New pages, maps, layers, pins, areas, relations and universes start DM-only. Publishing is an explicit action.
- **Store content as data.** Rich text is validated TipTap JSON. Never render content as HTML.

Every hideable field needs a sentinel in the leak-canary fixtures (`crates/server/tests/`), and every endpoint needs a row for each actor in the actor matrix. Both suites block CI.

## Conventions

- UI copy lives in `web/src/i18n/locales/{en,de}`, in sentence case with plain active verbs. Both languages need the same keys.
- Record every non-obvious decision as an ADR in [docs/DECISIONS.md](docs/DECISIONS.md).
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/): `feat(web): …`, `fix(server): …`, `test: …`, `docs: …`.
- [CLAUDE.md](CLAUDE.md) has the remaining conventions: storage, transactions, library versions, and how to add a page kind step by step.

## Releases

The owner makes releases (ADR-142): the release key and the GitHub environment that signs with it are theirs. Before each release:

1. Update the TLS stack and its compiled-in root certificates, which every install uses to reach GitHub, and look for advisories:
   ```sh
   cargo update -p webpki-roots -p rustls
   cargo deny check advisories
   ```
2. Set the version in `Cargo.toml` and `web/package.json`, update both lock files (`cargo update --workspace`, `npm install --prefix web`), and move the `[Unreleased]` notes of `CHANGELOG.md` into an entry for the version, with its `Update: in-app` or `Update: image: <why>` line (the file's header says which).
3. Run the full `cargo xtask ci`, merge, then `cargo xtask release-check vX.Y.Z` on main.

## Security problems

If you find a way for a player to learn something the DM has not revealed, please report it privately to the maintainers instead of opening a public issue. [docs/SECURITY_REVIEW.md](docs/SECURITY_REVIEW.md) describes what has already been reviewed.

## License

Loreforge is licensed under the GNU Affero General Public License v3.0 or later ([LICENSE](LICENSE)). By contributing, you agree that your contributions are licensed the same way.
