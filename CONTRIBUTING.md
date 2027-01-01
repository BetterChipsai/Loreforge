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

## Adding or retiring a local model

The models a DM can pick for the Assistant are a list in `crates/domain/src/local_models.rs` (ADR-161). The in-app update brings the list along, and the module manager downloads whichever model Loreforge names, so a model change needs no new image.

- **Add one:** append an entry with a new key, a pinned tag (never `latest`), the download size and memory as Ollama's library page and a test run show them, how much it thinks (a level, if its own default is too much for an answer), and the oldest Ollama that runs it. Try it first: it must call tools.
- **Retire one:** set its status to `Retired` with the key of the model to use instead. Remove the entry a release or more later, and put its tag in `FORMER_TAGS`, so Loreforge may still delete it from DMs' model servers.
- Add a changelog line, and run `cargo test -p loreforge-domain local_models`.

## Modules

`modules/release.json` lists the modules that come with a release (ADR-163): Sourcebooks, the Assistant, the model server they share, and speech to text. The release puts the list, with each image's digest, into its signed file, and the module manager installs nothing else. `cargo xtask release-check --consistency` checks it on every commit.

- **A changed module** (`modules/dnd-rag`, `modules/speech-to-text`) needs a new `version` in its entry, or installs never get it. The new version must be able to use the data of the one before, because an update that fails goes back.
- **A newer Ollama:** change the entry `ollama`: its `version`, and for both targets the `image` by digest (`docker buildx imagetools inspect ollama/ollama:<version>`) and the sizes. Run the tests in `crates/modman` and `cargo test -p loreforge-release`.
- **A new module** also needs its pages in Loreforge, and its key in `LISTED` (`crates/server/src/module_manager/listed.rs`). For its image, add it to both matrices in `.github/workflows/module-images.yml` and its two files to `release.yml`, and write a test `<key>_starts_under_the_rules` in `crates/modman/tests/docker.rs`.
- **What may be in an image:** it is published, so check the licence of everything in it. NVIDIA's libraries and packages that contain them may not be: Sourcebooks and speech to text download them on install (`src/gpu_packages.py` in each).

A pull request that changes a module or the module manager also builds the images on x86-64 and ARM64 and starts them under the manager's rules, as a release does, without publishing anything (`module-images-trial.yml`).

### Trying modules from your checkout

A build of a commit that isn't a release has no signed list, so the install buttons say so. Whoever runs the server can offer the modules on trial instead, with images built there. They run by the same rules. The commands work in a Linux or macOS shell and in PowerShell:

```sh
docker build -t sourcebooks:try modules/dnd-rag
docker build -t speech-to-text:try modules/speech-to-text
cat modules/release.json | docker compose exec -T module-manager loreforge-modman try --image sourcebooks=sourcebooks:try --image speech-to-text=speech-to-text:try
```

Then install them under **Game master → Modules**. `docker compose exec module-manager loreforge-modman try --remove sourcebooks` stops offering one.

**Beside the wiki your group uses.** A second copy in a folder of its own has its own containers and data, so it can't change the first one. Only the GPU and the disk are shared: plan for about 75 GB of free space with every module.

1. Get the copy:
   ```sh
   git clone https://github.com/BetterChipsai/Loreforge.git loreforge-test
   cd loreforge-test
   ```
2. In that folder, create `.env`. To open the copy from another computer, put the server's address in `PUBLIC_URL` instead of `localhost`:
   ```sh
   LOREFORGE_PORT=8081
   PUBLIC_URL=http://localhost:8081
   LOREFORGE_SUBNET=172.29.0.0/24
   ```
3. Build and start it, then open the setup link from the log:
   ```sh
   docker compose -f docker-compose.yml -f docker-compose.build.yml up -d --build
   docker compose logs loreforge
   ```
4. Offer the modules with the three commands above and install them in the copy. Signing in there signs you out of a wiki at the same address with another port, because browsers don't keep their cookies apart.
5. When you're done, uninstall the modules in the copy with every box ticked. Then, in its folder:
   ```sh
   docker compose down -v
   docker image rm loreforge:local sourcebooks:try speech-to-text:try
   ```
   `down -v` deletes the copy's data for good, so check that you are in `loreforge-test`. `docker builder prune` also frees what the builds left behind.

## Making a release

Releases are what installs update to (README, "Upgrades"). Anyone can prepare one in a pull request, but only the owner can publish it: the release key and the GitHub environment that signs with it are theirs (ADR-140, ADR-142). The images on GHCR are the exception: anyone with write access can push them (step 8 of the one-time setup), so the signed manifest names each one by its digest (ADR-143). Versions are SemVer `x.y.z`, tagged `vx.y.z`, and only go up.

1. **Update the TLS roots.** Every install reaches GitHub with the root certificates compiled into it, so each release takes the newest. Then look for advisories:
   ```sh
   cargo update -p webpki-roots -p rustls
   cargo deny check advisories
   ```
2. **Write the CHANGELOG entry.** Move the notes under `## [Unreleased]` in `CHANGELOG.md` into a new `## [x.y.z] - YYYY-MM-DD`. DMs read this entry on the Updates page as plain text (at most 16 KiB), so write it for them. On a line of its own, say how the release reaches installs:
   - `Update: in-app`: both builds install it from the app.
   - `Update: image: <why>`: both builds need the new image. Required when the Dockerfile's runtime stage or `version::LAUNCHER_FORMAT` changed since the last release. `<why>` is one line, which DMs read on the Updates page.
   - `Update: image (rag): <why>`: only the build with Sourcebooks needs the new image; the base build installs from the app. Required when `rag::CONTRACT_VERSION` changed since a release that lists no modules (0.2.0). After a release that does, a changed contract needs no image: Sourcebooks pauses until a DM updates the module. `Update: image (base): <why>` is the other way round.

   `release-check` refuses `in-app` when one of those changed, and a changed runtime stage whose `version::RUNTIME` didn't count up: every later release names that runtime, which keeps it off older images. Independently of the marker, a release never rewrites, moves or deletes a file under `assets/` or `maps/` that the version before reads, since a rollback restores only the database (expand, then contract: ADR-142).
3. **Set the version everywhere**: in `Cargo.toml` (`[workspace.package]`), then the rest follows:
   ```sh
   cargo update --workspace                                  # Cargo.lock
   npm version x.y.z --no-git-tag-version --prefix web       # web/package.json and package-lock.json
   cargo xtask openapi                                       # the version in both openapi.json files
   cargo xtask release-check --consistency                   # they all agree
   ```
4. **Check and merge.** Run the full `cargo xtask ci`, open a pull request, and merge it into `main` when CI is green. Merge on github.com only with "Keep my email addresses private" on (the one-time setup, step 1): GitHub writes the merge commit with the address that setting chooses, and that commit is public the moment it exists.
5. **Check the tag.** On an up-to-date `main` (`git switch main`, then `git pull`), run `cargo xtask release-check vx.y.z`. It checks the versions, that the tag is newer than every other `v*` tag, that the commit is on `origin/main`, the release keys, the CHANGELOG entry and its marker against the previous release, the runtime generation, every commit's emails, and the address a tag made with `git tag -a` would record. It lists every problem before it fails. The previous release is the newest `vX.Y.Z` tag below; if that one was never published, name the release installs run: `--since vX.Y.Z` (the workflow passes GitHub's latest release that way).
6. **Tag and push** a lightweight tag, which records no name or address:
   ```sh
   git tag vx.y.z
   git push origin vx.y.z
   ```
7. **Approve the release.** The tag starts the Release workflow. Once its `check`, `ci`, `build` and `modules` jobs are green, `publish` waits for the owner: open the run, choose **Review deployments**, tick `release`, and approve. The approval has to come within 30 days.

**What the workflow does** (`.github/workflows/release.yml`, ADR-142):
- `check` runs `release-check` on the tag, against GitHub's latest published release, and builds the release tooling `publish` runs.
- `ci` runs `ci.yml`, the whole definition of done, on the tagged commit.
- `build` runs beside it, on native x86-64 and ARM64 runners, for both builds. The Dockerfile's `artifact` stage gives the program. The runtime image is pushed to `ghcr.io/betterchipsai/loreforge` by digest only, without a tag, labelled with the commit, the version and the build; then it is pulled back, and its program must equal the artifact byte for byte.
- `modules` builds the image of every module in `modules/release.json`, on the same runners, pushes it by digest like the others, and starts it under the module manager's rules, with the libraries it downloads on install (`module-images.yml`, ADR-163).
- `publish` runs in the protected `release` environment, after the owner's approval. It runs the tooling `check` built (only with the SHA-256 `check` reported), and takes each program out of its image again, checking the image's labels and architecture and that the program is the artifact `build` uploaded. It checks each module's image the same way. It writes the release's files (`release-manifest`: the four programs gzipped, `loreforge-release.json` with each program's image digest beside it and the modules with theirs, `notes.txt` from the CHANGELOG entry and `SHA256SUMS`), signs them with the release key (`release-sign`; the key is on disk for that one step only), verifies them as installs will (`release-verify`, also with the keys of the latest published release) and uploads them to a draft release. Then it tags the images `x.y.z` and `x.y.z-rag`, and the modules' `x.y.z-module-<key>`, and publishes the release. Only when the version is above every published release does the release become GitHub's latest, with `:latest` and `:latest-rag` moved to it: a newer tag whose run failed or was never approved doesn't count. From then on, installs see it.

**If a run fails**, fix what failed outside the code (a secret, the environment, a runner) and re-run the failed jobs: a draft left by an earlier attempt is replaced. Never move or reuse a tag. A fix in the code needs a new version, and so does a release that was already published, which is never made again: its files and images would differ. So once `publish` got past "Publish the release", don't re-run it: it stops at once, as the release is out. If only "Move the latest image tags" failed, move them by hand:
```sh
docker buildx imagetools create --tag ghcr.io/betterchipsai/loreforge:latest ghcr.io/betterchipsai/loreforge:x.y.z
docker buildx imagetools create --tag ghcr.io/betterchipsai/loreforge:latest-rag ghcr.io/betterchipsai/loreforge:x.y.z-rag
```

### The owner's one-time setup

Before the first release, and step 1 before you merge anything on github.com:

1. **Keep your address private.** Under your account's Settings → Emails, turn on "Keep my email addresses private" and "Block command line pushes that expose my email". Without the first, GitHub writes your primary address into every merge, squash or edit you make on github.com. Also set `git config --global user.email` to the noreply address shown there.
2. **Create the release key** on a machine you trust, into a directory outside the repository:
   ```sh
   cargo xtask release-keygen --out <directory>
   ```
   It asks for a password of at least 12 characters, writes `loreforge-release.key` (the secret key, encrypted with it) and `loreforge-release.pub`, and prints what comes next:
   - Commit the public key, and nothing else: in `TRUSTED_KEYS` in `crates/release/src/keys.rs`, and as a `key <key ID> <public key>` line in `docs/release-key.pub`, where it replaces the paragraph that says there is no release key yet. A test checks that the two agree.
   - Keep the secret key and its password offline too, for example in a password manager and on a medium kept apart. A new key reaches installs only through a release signed with the old one (ADR-140), so a lost key can't simply be replaced.

   Until the public key is committed, `release-check` refuses every tag, and every install refuses updates from the app: the Updates page says the build trusts no release key, and the server's log says "no release key configured".
3. **Create the `release` environment** (repository Settings → Environments → New environment, named `release`):
   - Required reviewers: yourself. Leave "Prevent self-review" off, or you can't approve the runs your own tags start.
   - Deployment branches and tags: "Selected branches and tags", with one tag rule, `v*`.
   - Environment secrets: `RELEASE_KEY`, the whole content of `loreforge-release.key` (both lines), and `RELEASE_KEY_PASSWORD`. Only jobs in this environment can read them, and only `publish` runs there.
4. **Add a tag ruleset** (Settings → Rules → Rulesets → New tag ruleset) for the tags `v*`: restrict creations, updates and deletions, and block force pushes, with only yourself (the Repository admin role) in the bypass list. Nobody else can then make a release tag, and no tag moves after its release.
5. **Turn on immutable releases** (Settings → General → Releases). A published release's files and tag can then never change. The workflow fills a draft first, so it works with them.
6. **Close the other doors**: require approval for workflows from outside contributors (Settings → Actions → General), and turn on secret scanning and Dependabot alerts.
7. **After the first release, make the image public.** Open the `loreforge` package (under Packages on your profile or the repository), then Package settings → Change package visibility → Public. Until then, nobody else can pull it. From then on, the untagged images `build` and `modules` pushed can be pulled by digest too, also those of runs that failed or that you didn't approve: no release names or signs them, and you may delete them under the package's versions. Never delete one that a tag lists, `x.y.z-module-<key>` included: installs pull exactly that image.
8. **Treat write access as the power to publish images.** GHCR can't limit pushes to a workflow, branch or environment: any workflow of this repository that asks for `packages: write`, on any branch and without an approval, and anyone with write access and a token with `write:packages`, can push to the `loreforge` package and move its tags, `latest` included. The tag ruleset and the `release` environment don't cover that. Installs that pull by tag (`docker compose pull`) then run whatever was pushed, and that image's launcher judges every later update. The release key does sign each image's digest (the manifest's `image`), so an operator who pins or checks by digest isn't fooled (README, "Verifying a release by hand"). So give write access only to people you would let publish a release. In the package's settings, under "Manage Actions access", keep only this repository.

## Security problems

If you find a way for a player to learn something the DM has not revealed, please report it privately to the maintainers instead of opening a public issue. [docs/SECURITY_REVIEW.md](docs/SECURITY_REVIEW.md) describes what has already been reviewed.

## License

Loreforge is licensed under the GNU Affero General Public License v3.0 or later ([LICENSE](LICENSE)). By contributing, you agree that your contributions are licensed the same way.
