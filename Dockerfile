# syntax=docker/dockerfile:1.7@sha256:a57df69d0ea827fb7266491f2813635de6f17269be881f696fbfdf2d83dda33e
# One image: the web app is built with Node, embedded into the Rust binary, and shipped on a slim
# Debian base with a non-root user. Data lives in the /data volume (SPEC §2).
#
# LOREFORGE_FEATURES compiles optional modules into the image (ADR-133). Empty (the default) is
# the base build; "rag" adds Sourcebooks, the DM-only gateway to the RAG service in
# modules/dnd-rag. docker-compose.yml and docker-compose.build.yml default to "rag" (ADR-158);
# the Dockerfile itself stays base. Only those two values are accepted, so dev-tools never reach
# a release image.
#
# The `artifact` stage holds only the release binary, which releases also publish for in-app
# updates (ADR-142). The `runtime` stage is pinned by version::RUNTIME_STAGE_SHA256: changing it
# means a new RUNTIME generation, and releases after it need the new image.
#
# What builds the signed binary (this file's syntax and the web and build stages' images) is
# pinned by digest, with its tag beside it: it changes only with a commit here. Update a digest
# with `docker buildx imagetools inspect <image>:<tag>`. The runtime base stays a tag, so each
# image brings Debian's updates; pinning it would change the runtime stage at every refresh.

# --- 1. Web app --------------------------------------------------------------------------------
FROM node:24-trixie-slim@sha256:4d00acb4bcc42c454c4eb801526f7ad7f772ea3bd4fd168c5cc2e384abcbb9d4 AS web
ARG LOREFORGE_FEATURES=""
WORKDIR /src/web
COPY web/package.json web/package-lock.json web/.npmrc ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit
COPY brand.json /src/brand.json
COPY web/ ./
# vite.config.ts reads LOREFORGE_FEATURES (a build argument is an environment variable here).
RUN case "$LOREFORGE_FEATURES" in ""|rag) ;; \
        *) echo "LOREFORGE_FEATURES must be empty or \"rag\"" >&2; exit 1 ;; esac \
    && npm run build

# --- 2. Server ---------------------------------------------------------------------------------
FROM rust:1.98.1-slim-trixie@sha256:4cd829461bd5c4d511c32e269da9cb8929223b666519d8004e35fc8d1d771ab7 AS build
ARG LOREFORGE_FEATURES=""
WORKDIR /src
# Use the image's toolchain instead of downloading the components rust-toolchain.toml lists.
ENV RUSTUP_TOOLCHAIN=1.98.1 \
    SQLX_OFFLINE=true \
    CARGO_TERM_COLOR=never
COPY . .
COPY --from=web /src/web/dist web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    case "$LOREFORGE_FEATURES" in ""|rag) ;; \
        *) echo "LOREFORGE_FEATURES must be empty or \"rag\"" >&2; exit 1 ;; esac \
    && cargo build --release --locked -p loreforge-server --bin loreforge \
        ${LOREFORGE_FEATURES:+--features "$LOREFORGE_FEATURES"} \
    && install -m 0755 target/release/loreforge /usr/local/bin/loreforge

# --- 3. Release artifact -----------------------------------------------------------------------
# The binary alone, the very file the runtime image gets, for a release's downloads (ADR-142):
#   docker buildx build --target artifact --output type=local,dest=out .
# writes out/loreforge. A plain build skips this stage.
FROM scratch AS artifact
COPY --from=build /usr/local/bin/loreforge /loreforge

# --- 4. Runtime --------------------------------------------------------------------------------
FROM debian:trixie-slim AS runtime
RUN useradd --system --uid 10001 --user-group --home-dir /data --shell /usr/sbin/nologin loreforge \
    && mkdir -p /data \
    && chown loreforge:loreforge /data
COPY --from=build /usr/local/bin/loreforge /usr/local/bin/loreforge
USER loreforge
ENV DATA_DIR=/data \
    BIND_ADDR=0.0.0.0:8080 \
    PUBLIC_URL=http://localhost:8080 \
    RUST_LOG=info
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/loreforge", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/loreforge"]
CMD ["serve"]
