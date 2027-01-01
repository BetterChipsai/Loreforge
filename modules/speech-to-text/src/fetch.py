"""Downloads the speech model, and PyTorch with NVIDIA's libraries, into the models volume.

The only step that needs the internet. The module manager runs it on install, and again when an
update needs something else: `python -m src.fetch`. What is there already is not downloaded again.
"""

import hashlib
import os
from pathlib import Path

from src import gpu_packages
from src.config import MODELS

REPOSITORY = "CohereLabs/cohere-transcribe-2.0"
# One exact state of the repository. Its weights are checked too: they are most of the download.
REVISION = "48365bd792a8542f8a833ee468c261106a9dc80d"
WEIGHTS = "model.safetensors"
WEIGHTS_SHA256 = "fa297096a0ca09110b7d21c89a8987ed5e8bfbd377809221dd45f0da11319e30"


def model_folder(models: Path = MODELS) -> Path:
    return models / "speech" / REVISION[:16]


def fetch_model(models: Path = MODELS) -> None:
    from huggingface_hub import snapshot_download

    target = model_folder(models)
    if target.is_dir():
        return
    part = target.with_suffix(".part")
    part.mkdir(parents=True, exist_ok=True)
    snapshot_download(
        REPOSITORY,
        revision=REVISION,
        local_dir=part,
        allow_patterns=["*.json", "*.jinja", WEIGHTS],
        ignore_patterns=["tests/*", "assets/*"],
    )
    with (part / WEIGHTS).open("rb") as file:
        found = hashlib.file_digest(file, "sha256").hexdigest()
    if found != WEIGHTS_SHA256:
        (part / WEIGHTS).unlink()
        raise SystemExit("The speech model that was downloaded isn't the expected one.")
    part.rename(target)
    gpu_packages.tidy(target)


def main() -> None:
    os.environ["HF_HUB_OFFLINE"] = "0"
    print("PyTorch and NVIDIA's libraries", flush=True)
    gpu_packages.install(MODELS)
    print("The speech model", flush=True)
    fetch_model()
    print("Everything is there.", flush=True)


if __name__ == "__main__":
    main()
