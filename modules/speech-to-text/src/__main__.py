"""Starts the service: `python -m src`."""

import logging
import os

import uvicorn

from src import gpu_packages
from src.app import make_app
from src.config import MODELS, RECORDINGS
from src.fetch import model_folder
from src.jobs import Jobs
from src.store import Store


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s: %(message)s")
    gpu_packages.mark_used(gpu_packages.folder(MODELS))
    gpu_packages.mark_used(model_folder())
    store = Store(RECORDINGS)
    app = make_app(store, Jobs(store), os.environ.get("MODULE_TOKEN", ""))
    uvicorn.run(app, host="0.0.0.0", port=8000, access_log=False, server_header=False)


if __name__ == "__main__":
    main()
