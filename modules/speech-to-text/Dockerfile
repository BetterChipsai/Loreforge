# syntax=docker/dockerfile:1
# Loreforge's speech-to-text service.
#
#   test     ruff and pytest, without a network     (docker build --target test)
#   runtime  the service on port 8000               (the default)
#
# The module manager runs it by fixed rules (ADR-163): as user 10001, with a read-only system, and
# with the internet only while `python -m src.fetch` downloads the model into the models volume.
FROM python:3.12-slim-bookworm AS base

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    UV_LINK_MODE=copy \
    UV_COMPILE_BYTECODE=1 \
    UV_PYTHON_DOWNLOADS=never \
    UV_PROJECT_ENVIRONMENT=/app/.venv \
    PATH=/app/.venv/bin:$PATH

RUN pip install --no-cache-dir "uv==0.13.0"

# The user every module of Loreforge runs as.
RUN groupadd -g 10001 app && useradd -m -u 10001 -g 10001 -s /usr/sbin/nologin app

WORKDIR /app

# PyTorch and NVIDIA's libraries stay out (src/gpu_packages.py says why). No test needs them.
COPY pyproject.toml uv.lock README.md ./
COPY src/gpu_packages.py ./src/


FROM base AS test

RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync --frozen $(python src/gpu_packages.py options)

COPY src ./src
COPY contract ./contract
COPY tests ./tests

USER app
CMD ["sh", "-c", "ruff check --no-cache . && ruff format --no-cache --check . && pytest -p no:cacheprovider"]


FROM base AS runtime

# `link` fails the build if a file of NVIDIA got in after all.
RUN --mount=type=cache,target=/root/.cache/uv \
    uv sync --frozen --no-dev $(python src/gpu_packages.py options) \
    && python src/gpu_packages.py link /models

COPY src ./src

ENV HF_HUB_OFFLINE=1 \
    HF_HUB_DISABLE_TELEMETRY=1 \
    HF_HOME=/models/.huggingface

# New volumes take over who owns these folders.
RUN mkdir -p /data/recordings /models && chown app:app /data/recordings /models

USER app
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/health', timeout=4)"]

# It needs MODULE_TOKEN, which the module manager sets.
CMD ["python", "-m", "src"]
