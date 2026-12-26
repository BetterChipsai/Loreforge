# syntax=docker/dockerfile:1.7@sha256:a57df69d0ea827fb7266491f2813635de6f17269be881f696fbfdf2d83dda33e
# The module manager (ADR-152): installs and removes optional modules such as Sourcebooks when a DM
# asks for it. Built from this checkout by docker-compose.yml (it starts with every `up`), from the
# repository root (`Dockerfile.dockerignore` beside this file picks the context):
#
#   docker compose up -d --build
#
# It holds the Docker socket, so it runs nothing but its own fixed commands: the Docker CLI with
# the Compose and Buildx plugins, on the compose file and module sources it was built with (in
# /opt/loreforge/compose), so the services it starts are those of this checkout. Modules that come
# with a release it runs from the signed list only, by the rules built into it (ADR-163).

# --- 1. The manager ----------------------------------------------------------------------------
FROM rust:1.98.1-slim-trixie@sha256:4cd829461bd5c4d511c32e269da9cb8929223b666519d8004e35fc8d1d771ab7 AS build
WORKDIR /src
# Use the image's toolchain instead of downloading the components rust-toolchain.toml lists.
ENV RUSTUP_TOOLCHAIN=1.98.1 \
    CARGO_TERM_COLOR=never
# Cargo reads every workspace member's manifest, so all crates come along; only this one is built.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo .cargo
COPY crates crates
COPY xtask xtask
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=loreforge-modman-target \
    cargo build --release --locked -p loreforge-modman --bin loreforge-modman \
    && install -m 0755 target/release/loreforge-modman /usr/local/bin/loreforge-modman

# --- 2. Runtime --------------------------------------------------------------------------------
FROM debian:trixie-slim AS runtime
# Docker's CLI and plugins from Docker's own apt repository, at fixed versions, checked against
# the committed key (fingerprint 9DC8 5822 9FC7 DD38 854A E2D8 8D81 803C 0EBF CD88).
COPY modules/manager/docker.asc /etc/apt/keyrings/docker.asc
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian trixie stable" \
        > /etc/apt/sources.list.d/docker.list \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        docker-ce-cli=5:29.10.1-1~debian.13~trixie \
        docker-buildx-plugin=0.39.1-1~debian.13~trixie \
        docker-compose-plugin=5.8.1-1~debian.13~trixie \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /run/modman /var/lib/modman
COPY --from=build /usr/local/bin/loreforge-modman /usr/local/bin/loreforge-modman
# What `docker compose` runs: this checkout's compose file and the module sources it builds.
COPY docker-compose.yml /opt/loreforge/compose/docker-compose.yml
COPY modules/dnd-rag /opt/loreforge/compose/modules/dnd-rag
# The root file system is read-only in compose; the Docker CLI keeps its settings in /tmp.
ENV MODMAN_BIND=0.0.0.0:8090 \
    MODMAN_COMPOSE_DIR=/opt/loreforge/compose \
    MODMAN_STATE_DIR=/var/lib/modman \
    MODMAN_TOKEN_FILE=/run/modman/token \
    DOCKER_CONFIG=/tmp/docker \
    HOME=/tmp \
    RUST_LOG=info
VOLUME ["/run/modman", "/var/lib/modman"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=2s --retries=3 \
    CMD ["/usr/local/bin/loreforge-modman", "health"]
# Root, for the Docker socket; compose drops every capability (see docker-compose.yml).
ENTRYPOINT ["/usr/local/bin/loreforge-modman"]
CMD ["serve"]
