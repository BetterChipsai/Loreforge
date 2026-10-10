# syntax=docker/dockerfile:1
# ---------------------------------------------------------------------------
# D&D 5e Homebrew RAG — Linux-only (Debian bookworm). CPU by default; GPU via
# docker-compose.gpu.yml override. Non-root, UID/GID-mappable at runtime.
# ---------------------------------------------------------------------------
FROM python:3.11-slim-bookworm

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PIP_NO_CACHE_DIR=1 \
    UV_LINK_MODE=copy \
    UV_PROJECT_ENVIRONMENT=/app/.venv \
    # auto-downloaded weights land in the mounted ./models volume (survive offline)
    HF_HOME=/app/models/hf \
    TORCH_HOME=/app/models/torch \
    PATH=/app/.venv/bin:$PATH

# System deps: OCR (tesseract eng+deu), ghostscript/qpdf (ocrmypdf), poppler
# (pdftotext cross-check), libGL/glib (docling/opencv), git/curl.
# build-essential: required at RUNTIME by Triton (torch's GPU kernel JIT) so the
# granite-docling VLM runs on the GPU. Without a C compiler the VLM pipeline fails.
RUN apt-get update && apt-get install -y --no-install-recommends \
        tesseract-ocr tesseract-ocr-eng tesseract-ocr-deu \
        ghostscript qpdf poppler-utils \
        libgl1 libglib2.0-0 \
        build-essential \
        git curl ca-certificates tini \
    && rm -rf /var/lib/apt/lists/*

RUN pip install --no-cache-dir uv

WORKDIR /app

# Optional heavy extras (e.g. "--extra marker --extra qdrant"). Default is core-only (Docling).
ARG EXTRAS=""
# Layer-cache dependency install separately from source.
COPY pyproject.toml README.md ./
COPY uv.lock* ./
# `uv lock` re-resolves from pyproject (picks up newly-added deps); then sync installs.
RUN --mount=type=cache,target=/root/.cache/uv \
    uv lock && uv sync --no-install-project $EXTRAS

COPY src ./src
COPY config.yaml ./config.yaml
COPY scripts ./scripts
COPY tests ./tests
RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync $EXTRAS

# Non-root user (UID/GID overridable at runtime via compose `user:`).
ARG APP_UID=1000
ARG APP_GID=1000
# Only the directories the app writes need its ownership: a recursive chown of /app rewrote
# every file of the ~7 GB virtualenv into a duplicate layer, doubling the image size.
# data/index/lancedb must exist app-owned so the named vector volume inherits that owner.
RUN groupadd -g ${APP_GID} app && useradd -m -u ${APP_UID} -g ${APP_GID} -s /bin/bash app \
    && mkdir -p /app/data/index/lancedb /app/models /app/reports \
    && chown app:app /app /app/data /app/data/index /app/data/index/lancedb \
                     /app/models /app/reports
USER app

# Offline by default at runtime; `make fetch-models` sets ALLOW_NETWORK=1 explicitly.
ENV HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1

ENTRYPOINT ["tini", "--"]
CMD ["rag", "--help"]
