# syntax=docker/dockerfile:1
# ---------------------------------------------------------------------------------------------
# Loreforge Sourcebooks service (the DnD RAG). Linux only (Debian bookworm), non-root uid 10001.
# Loreforge's module manager runs it from modules/release.json by fixed rules (ADR-163): as that
# user, with a read-only system and no way to the internet.
#
#   base     system packages + uv (shared)
#   test     dev dependencies without torch/CUDA; runs ruff + pytest   (docker build --target test)
#   runtime  the service: rag serve on :8000, internal network only    (the default target)
#
# Dependencies come from the committed uv.lock (`uv sync --frozen`; the lock is never
# re-resolved at build time). Source is baked in; nothing is bind-mounted. The runtime is
# offline (HF_HUB_OFFLINE / TRANSFORMERS_OFFLINE): models are fetched once, beforehand, with
# scripts/fetch_models.py — the only step that needs the network.
# ---------------------------------------------------------------------------------------------
FROM python:3.11-slim-bookworm AS base

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PIP_NO_CACHE_DIR=1 \
    UV_LINK_MODE=copy \
    UV_PYTHON_DOWNLOADS=never \
    UV_PROJECT_ENVIRONMENT=/app/.venv \
    PATH=/app/.venv/bin:$PATH \
    HF_HUB_OFFLINE=1 \
    TRANSFORMERS_OFFLINE=1

# OCR (tesseract eng+deu), ghostscript/qpdf (ocrmypdf), poppler (pdftotext cross-check),
# libGL/glib (docling/opencv), tini (PID 1). build-essential: Triton (torch's GPU kernel JIT)
# needs a C compiler at RUNTIME for the granite-docling VLM on the GPU.
RUN apt-get update && apt-get install -y --no-install-recommends \
        tesseract-ocr tesseract-ocr-eng tesseract-ocr-deu \
        ghostscript qpdf poppler-utils \
        libgl1 libglib2.0-0 \
        build-essential \
        ca-certificates tini \
    && rm -rf /var/lib/apt/lists/*

RUN pip install --no-cache-dir "uv==0.13.0"

# The user every module of Loreforge runs as.
ARG APP_UID=10001
ARG APP_GID=10001
RUN groupadd -g ${APP_GID} app && useradd -m -u ${APP_UID} -g ${APP_GID} -s /usr/sbin/nologin app

WORKDIR /app


# --- test: ruff + pytest, offline, no GPU stack ------------------------------------------------
FROM base AS test

COPY pyproject.toml uv.lock README.md ./
# torch and the CUDA stack are several GB and no test needs them (models are never loaded).
RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync --frozen --group dev --no-install-project \
        --no-install-package torch --no-install-package torchvision \
        --no-install-package triton \
        --no-install-package cuda-bindings --no-install-package cuda-pathfinder \
        --no-install-package cuda-toolkit \
        --no-install-package nvidia-cublas --no-install-package nvidia-cuda-cupti \
        --no-install-package nvidia-cuda-nvrtc --no-install-package nvidia-cuda-runtime \
        --no-install-package nvidia-cudnn-cu13 --no-install-package nvidia-cufft \
        --no-install-package nvidia-cufile --no-install-package nvidia-curand \
        --no-install-package nvidia-cusolver --no-install-package nvidia-cusparse \
        --no-install-package nvidia-cusparselt-cu13 --no-install-package nvidia-nccl-cu13 \
        --no-install-package nvidia-nvjitlink --no-install-package nvidia-nvshmem-cu13 \
        --no-install-package nvidia-nvtx

COPY config.yaml aliases.yaml ./
COPY src ./src
COPY scripts ./scripts
COPY contract ./contract
COPY tests ./tests

USER app
# src is imported from /app (the project itself is not installed in this stage); /app is
# read-only for the app user, so neither tool writes a cache there. (-o addopts= drops the
# second -q from pyproject, which would hide the pass/fail counts.)
CMD ["sh", "-c", "ruff check --no-cache src tests && pytest -q -o addopts= -p no:cacheprovider"]


# --- runtime -----------------------------------------------------------------------------------
FROM base AS runtime

COPY pyproject.toml uv.lock README.md ./
RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync --frozen --no-dev --no-install-project

COPY config.yaml aliases.yaml ./
COPY src ./src
COPY scripts ./scripts
RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync --frozen --no-dev

# The container layout (see README): PDFs, index state and models are volumes. The image owns
# their mount points as uid 10001 so fresh named volumes inherit that owner. Nothing else can be
# written to but /tmp, which is small and in memory, so every temporary file and cache goes to the
# state volume (TMPDIR, XDG_CACHE_HOME).
ENV RAG_CONFIG=/app/config.yaml \
    RAG_PDF_DIR=/data/pdfs \
    RAG_INDEX_DIR=/data/state/index \
    RAG_CACHE_DIR=/data/state/index/cache \
    RAG_REPORTS_DIR=/data/state/reports \
    RAG_TMP_DIR=/data/state/tmp \
    TMPDIR=/data/state/tmp \
    XDG_CACHE_HOME=/data/state/.cache \
    RAG_MODELS_DIR=/models \
    RAG_MAX_UPLOAD_MB=1536 \
    OLLAMA_BASE_URL=http://ollama:11434 \
    HF_HOME=/models/hf \
    TORCH_HOME=/models/torch \
    TRITON_CACHE_DIR=/data/state/.triton \
    TORCHINDUCTOR_CACHE_DIR=/data/state/.inductor

RUN mkdir -p /data/pdfs /data/state/index/cache /data/state/index/lancedb \
             /data/state/reports /data/state/tmp /data/state/.triton /data/state/.inductor \
             /data/state/.cache /models \
    && chown -R app:app /data /models

USER app
EXPOSE 8000
# /health answers as soon as the process runs; readiness (index loaded) is in /api/status
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD ["python", "-c", "import sys, urllib.request; sys.exit(0 if urllib.request.urlopen('http://127.0.0.1:8000/health', timeout=4).status == 200 else 1)"]

ENTRYPOINT ["tini", "--"]
# rag serve refuses to start without a token (32+ characters): MODULE_TOKEN, which the module
# manager sets, or RAG_TOKEN
CMD ["rag", "serve", "--host", "0.0.0.0", "--port", "8000"]
