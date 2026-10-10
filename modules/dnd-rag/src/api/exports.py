"""`GET /api/foundry/library.zip`: the whole library as one Foundry JSON per book, zipped.

Built in a temporary directory under the configured tmp dir (RAG_TMP_DIR, default the system
temp), zipped into a temporary file, and streamed from it; the directory goes as soon as the zip
is written, the zip once the response is over — also when the client drops mid-download.
Nothing is written to reports/. One export runs at a time; a second gets 409 `export_running`.
"""
from __future__ import annotations

import os
import tempfile
import threading
import zipfile
from collections.abc import Callable
from pathlib import Path

from starlette.responses import FileResponse
from starlette.types import Receive, Scope, Send

from src.api.errors import ApiError
from src.config import Config
from src.logging_setup import get_logger

log = get_logger(__name__)

ZIP_NAME = "foundry-library.zip"


class CleanupFileResponse(FileResponse):
    """A FileResponse whose cleanup always runs once the response is over. Starlette runs a
    response's `background` only after a complete send, so a client that disconnects
    mid-download would otherwise leave the file — and the export lock — behind."""

    def __init__(self, path: Path, cleanup: Callable[[], None], **kwargs):
        super().__init__(path, **kwargs)
        self._cleanup = cleanup

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        try:
            await super().__call__(scope, receive, send)
        finally:
            self._cleanup()


class LibraryExport:
    def __init__(self, cfg: Config, exporter: Callable | None = None):
        self.cfg = cfg
        self._lock = threading.Lock()
        self._exporter = exporter

    @property
    def running(self) -> bool:
        return self._lock.locked()

    def _export(self, out_dir: Path) -> dict:
        if self._exporter is not None:
            return self._exporter(self.cfg, out_dir)
        from src.export.foundry import export_library

        return export_library(self.cfg, out_dir)

    def response(self) -> CleanupFileResponse:
        if not self._lock.acquire(blocking=False):
            raise ApiError(409, "export_running", "Another library export is in progress.")
        zip_path: Path | None = None
        done = False

        def cleanup() -> None:
            nonlocal done
            if done:
                return
            done = True
            if zip_path is not None:
                try:
                    zip_path.unlink(missing_ok=True)
                except OSError:
                    log.warning("could not remove the export file %s", zip_path)
            self._lock.release()

        try:
            root = self.cfg.tmp_dir
            root.mkdir(parents=True, exist_ok=True)
            fd, name = tempfile.mkstemp(prefix="foundry-", suffix=".zip", dir=root)
            os.close(fd)
            zip_path = Path(name)
            with tempfile.TemporaryDirectory(prefix="foundry-", dir=root) as work:
                summary = self._export(Path(work))
                with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as zf:
                    for fp in summary["files"]:
                        zf.write(fp, arcname=Path(fp).name)
            log.info("foundry export: %s books, %s actors / %s spells / %s items",
                     summary.get("books"), summary.get("actors"), summary.get("spells"),
                     summary.get("items"))
            return CleanupFileResponse(zip_path, cleanup, media_type="application/zip",
                                       filename=ZIP_NAME)
        except BaseException:
            cleanup()
            raise
