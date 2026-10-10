# syntax=docker/dockerfile:1.7
# One image: the web app is built with Node, embedded into the Rust binary, and shipped on a slim
# Debian base with a non-root user. Data lives in the /data volume (SPEC §2).
#
# LOREFORGE_FEATURES compiles optional modules into the image (ADR-133). Empty (the default) is
# the base build; "rag" adds Sourcebooks, the DM-only gateway to the RAG service in
# modules/dnd-rag. Only those two values are accepted, so dev-tools never reach a release image.

# --- 1. Web app --------------------------------------------------------------------------------
FROM node:24-trixie-slim AS web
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
FROM rust:1.98.1-slim-trixie AS build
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

# --- 3. Runtime --------------------------------------------------------------------------------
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
