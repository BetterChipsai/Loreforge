# CLAUDE.md: modules/speech-to-text

The speech-to-text service: Python 3.12, Starlette, run by the module manager and called only by Loreforge. `README.md` says how it works.

- **The contract** is `contract/README.md` with its example files. Code follows it. A change to it is a commit of its own that also changes `tests/test_contract.py` and Loreforge's side, and one that both sides must have raises `CONTRACT` in `src/app.py`.
- **Independent:** it shares nothing with the other modules, not even code. Don't import from or link to them.
- **Checks:** `uv sync` leaves PyTorch in; `uv sync $(python src/gpu_packages.py options)` is enough for the tests. Then `uv run ruff check . && uv run ruff format --check . && uv run pytest`. In Docker: `cargo xtask speech-ci`. With the real model: `.github/workflows/speech-model.yml`.
- **Tests need no model, GPU or network.** Recordings are made up in `tests/sound.py`, and `tests/fake_worker.py` is the real worker with a stand-in model. Only `src/model.py` imports PyTorch, so keep it out of everything else.
- **Uploads are untrusted.** FFmpeg gets a format told from the first bytes, never its own guess: some formats open other files or addresses (`src/audio.py`).
- **Never log** what was said. A message of the service names no path and no exception.
- **Under the manager's rules** (`crates/modman/src/rules.rs`) it may write only to `/data/recordings`, `/models` and a small `/tmp` in memory, and has no internet but for `python -m src.fetch`.
- **The image is public:** nothing of NVIDIA in it (`src/gpu_packages.py`), and check the licence of any new package.
- After a change to `pyproject.toml`, run `uv lock` and commit both.
