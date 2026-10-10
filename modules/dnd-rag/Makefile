# D&D 5e Homebrew RAG — everything runs inside Linux containers (Docker Desktop/WSL2).
# Usage: `make <target>`. First run: `make build` then `make fetch-models`.

DC := docker compose
GPU := $(DC) -f docker-compose.yml -f docker-compose.gpu.yml
RUN := $(DC) run --rm app
# fetch-models is the ONLY target allowed network access.
FETCH_ENV := -e HF_HUB_OFFLINE=0 -e TRANSFORMERS_OFFLINE=0 -e ALLOW_NETWORK=1

# Local LLM served by Ollama (must match models.llm.model in config.yaml).
LLM_MODEL ?= qwen2.5:14b-instruct-q4_K_M

.DEFAULT_GOAL := help
.PHONY: help build lock fetch-models ingest ingest-subset rebuild rebuild-gpu resegment resegment-gpu llm \
	    bakeoff serve \
	    up up-gpu down shell test eval eval-offline lint fmt clean-index

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | \
	  awk 'BEGIN{FS=":.*?## "}{printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'

build: ## Build the container image
	$(DC) build

lock: ## Regenerate uv.lock from pyproject (needs network)
	$(DC) run --rm $(FETCH_ENV) app uv lock

fetch-models: ## Download all model weights into ./models (needs network, run ONCE)
	$(DC) run --rm $(FETCH_ENV) app python -m scripts.fetch_models

ingest: ## Ingest all PDFs in data/pdfs (incremental, keyed on sha256)
	$(RUN) rag ingest

ingest-subset: ## Ingest only the bake-off representative subset
	$(RUN) rag ingest --subset

rebuild: ## Clean-slate index rebuild (keeps the parse cache; no re-parse/OCR)
	$(RUN) rag ingest --rebuild

rebuild-gpu: ## Same as rebuild, embedding on the GPU (much faster)
	$(GPU) run --rm app rag ingest --rebuild

resegment: ## Re-segment every book, rebuild entities only (keeps page passages; after segmenter changes)
	$(RUN) rag ingest --resegment

resegment-gpu: ## Same as resegment, embedding on the GPU (~1 h vs ~2.5 h for the full library)
	$(GPU) run --rm app rag ingest --resegment

llm: ## Start the local LLM (Ollama on the GPU) and pull the configured model
	$(GPU) --profile llm up -d ollama
	$(DC) --profile llm exec ollama ollama pull $(LLM_MODEL)

bakeoff: ## Run the parser bake-off and write reports/parser_bakeoff.md
	$(RUN) rag bakeoff

serve up: ## Start the FastAPI server + web UI on :8000
	$(DC) up app

up-gpu: ## Start with GPU passthrough (NVIDIA Container Toolkit required)
	$(GPU) up app

down: ## Stop all services
	$(DC) down

shell: ## Open a bash shell in the app container
	$(RUN) bash

test: ## Run the unit + eval test suite
	$(RUN) pytest

eval: ## Run the eval suite and print metrics (hit@1/hit@5, disambiguation precision)
	$(RUN) rag eval

eval-offline: ## Run the eval suite with NO network (offline enforcement)
	$(DC) -f docker-compose.yml -f docker-compose.offline.yml run --rm --no-deps app rag eval

lint: ## Ruff lint
	$(RUN) ruff check src tests

fmt: ## Ruff format
	$(RUN) ruff format src tests

clean-index: ## Wipe the built index — SQLite rows + vector volume (keeps PDFs, models, parse/OCR cache)
	$(RUN) python -c "from src.config import load_config; from src.index.ingest import reset_index; reset_index(load_config())"
