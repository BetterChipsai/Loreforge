"""The recordings and their transcripts on the disk: a folder for each recording, named by its id,
with the file as it was uploaded (`audio`), `recording.json` and `transcript.json`."""

import json
import os
import shutil
import uuid
from pathlib import Path

AUDIO = "audio"
RECORDING = "recording.json"
TRANSCRIPT = "transcript.json"


class Store:
    def __init__(self, root: Path):
        self.root = root
        # Uploads that aren't complete, and what is being deleted: nothing in here counts.
        self.aside = root / ".aside"
        shutil.rmtree(self.aside, ignore_errors=True)
        self.aside.mkdir(parents=True)

    def new_folder(self) -> Path:
        folder = self.aside / uuid.uuid4().hex
        folder.mkdir()
        return folder

    def add(self, recording: dict, folder: Path) -> None:
        """Makes the upload in `folder` a recording, all at once."""
        _write(folder / RECORDING, recording)
        folder.rename(self.root / recording["id"])
        _sync(self.root)

    def recordings(self) -> list[dict]:
        found = [_read(path) for path in self.root.glob(f"*/{RECORDING}")]
        return sorted(filter(None, found), key=lambda recording: recording["received_at"])

    def recording(self, name: str) -> dict | None:
        return _read(self.root / name / RECORDING)

    def audio(self, name: str) -> Path:
        return self.root / name / AUDIO

    def delete(self, name: str) -> None:
        aside = self.aside / uuid.uuid4().hex
        try:
            (self.root / name).rename(aside)
        except FileNotFoundError:
            return
        shutil.rmtree(aside)

    def transcript(self, name: str) -> dict | None:
        return _read(self.root / name / TRANSCRIPT)

    def save_transcript(self, name: str, transcript: dict) -> None:
        _write(self.root / name / TRANSCRIPT, transcript)

    def delete_transcript(self, name: str) -> None:
        (self.root / name / TRANSCRIPT).unlink(missing_ok=True)


def _read(path: Path) -> dict | None:
    try:
        return json.loads(path.read_bytes())
    except FileNotFoundError:
        return None


def _write(path: Path, value: dict) -> None:
    part = path.with_suffix(".part")
    with part.open("w", encoding="utf-8") as file:
        json.dump(value, file, ensure_ascii=False)
        file.flush()
        os.fsync(file.fileno())
    part.replace(path)


def _sync(folder: Path) -> None:
    descriptor = os.open(folder, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)
