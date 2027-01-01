# CLAUDE.md — modules/dnd-rag

The Sourcebooks service: a Python 3.11 FastAPI app (`src/api/app.py`) that Loreforge's DM-only
gateway calls over an internal Docker network. See `README.md`; history in `UPSTREAM.md`.

## The contract rule
- `contract/README.md` + the fixtures next to it ARE the interface. Change the code to fit
  them, never the other way round silently; a contract change is its own reviewed commit that
  updates the fixtures, `tests/test_api_contract.py`, the Rust gateway and the e2e fake together.
- Every error is `{"error": code, "message": sentence}`; hidden internals never reach a message.

## Commands (cwd `modules/dnd-rag`)
- Windows venv (the main checkout's `.venv`, gitignored; synced `--no-install-project`, no torch):
  `$env:PYTHONUTF8='1'; & <main>\modules\dnd-rag\.venv\Scripts\python.exe -m pytest -q -p no:cacheprovider`
  and `...\.venv\Scripts\ruff.exe check src tests`. `src` imports from the cwd.
- Linux, offline: `docker build --target test -t loreforge-rag:test modules/dnd-rag` then
  `docker run --rm --network none loreforge-rag:test` (ruff + pytest).
- The image itself: `cargo xtask rag-ci --full`, or `docker build -t sourcebooks:try modules/dnd-rag`.
- Dependencies: `uv.lock` is committed; builds use `uv sync --frozen`. After editing deps run
  `uv lock` and commit both files.

## Rules
- No text from real books in tests, fixtures or docs — the corpus is commercial. Invent content
  (see `tests/_api.py`, `tests/_library.py`).
- Tests need no models, GPU, network, Ollama or real PDFs: fake embedders, synthetic indexes,
  PDFs drawn with PyMuPDF. Keep it that way.
- The service runs on Linux only (paths in `config.yaml` are POSIX); the Windows venv is only
  for running the tests. Open files in binary mode, never rely on `os.open` text defaults.
- Never write into `reports/` from the API (exports go to `RAG_TMP_DIR`); never build a file
  path from a request (books resolve through the index's `files` table).
- `rag serve` must keep refusing to start without `RAG_TOKEN` or `MODULE_TOKEN` (32+ chars).
- The image runs under the module manager's rules (ADR-163, `crates/modman/src/rules.rs`): user
  10001, a read-only system, 1 GB of `/tmp` in memory without exec, no internet. Write only under
  `/data` and `/models`.
- The image is published, so nothing of NVIDIA may be in it, and no package that contains its files
  (`torch`, `torchvision`, `triton`, `nvidia-*`, `cuda-*`): `src/gpu_packages.py` downloads them on
  install, and its `link` fails the build on a file of NVIDIA. Check the licence of any new dependency.
- Conventional commits (`feat(rag): …`); append every adaptation to `UPSTREAM.md`.
