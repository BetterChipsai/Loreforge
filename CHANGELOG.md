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
  the Sourcebooks service contract alone needs `Update: image (rag): <why>` (or `image`).

A list item or paragraph may be wrapped over several lines: the notes join it back into one
line, which the Updates page wraps to its width.

## [Unreleased]

### Added
- In-app updates. A DM checks for a newer release in Admin → Updates ("Check for updates", or
  once a day with `UPDATE_CHECK=daily`; `UPDATE_CHECK=off` never connects) and installs it with
  one confirmation. Loreforge downloads the signed release into its data volume, verifies it,
  tests the database migration on a copy, makes a backup, and restarts into the new version,
  which rolls back by itself if it doesn't start.
- Releases are signed: the manifest every install verifies lists each binary's size and SHA-256,
  and only a key compiled into Loreforge (or one it endorses) can sign it.
- Release tooling for maintainers: `cargo xtask release-check`, `release-manifest`,
  `release-sign`, `release-verify`, `release-keygen`, and `check-authors`, which keeps every
  commit email a noreply address.

### Changed
- `docker-compose.yml` runs the published image, `ghcr.io/betterchipsai/loreforge`, instead of
  building Loreforge from the checkout: `LOREFORGE_TAG` picks a release (`latest` by default), and
  `LOREFORGE_FEATURES=rag` the build with Sourcebooks. `docker-compose.build.yml` still builds the
  checkout. Installs on 0.1.0 move over once: `git pull`, `docker compose pull`, then
  `docker compose up -d` (the README's "Upgrades" has the details).

[Unreleased]: https://github.com/BetterChipsai/Loreforge/commits/main
