"""Transcribes, in a process of its own that holds the model.

The service starts it when there is something to do and ends it when there is nothing left, so that
the GPU is free in between. A process also is the one thing that can be stopped at any moment, and
a crash in it costs one transcript, not the service.

It reads one job per line from its input, `{"path", "language", "position_ms"}`, and answers each
with lines of its own: `{"position_ms", "lines"}` for every step, then `{"done": position_ms}` or
`{"error": code}`.
"""

import json
import logging
import os
import sys
from collections.abc import Callable, Iterator
from itertools import batched
from pathlib import Path

import numpy as np

from src.audio import RATE, Unreadable, samples
from src.chunks import MARGIN, chunks
from src.heard import GpuMemory, Word
from src.lines import lines

log = logging.getLogger("worker")


def transcribe(
    path: Path, language: str, model, start_ms: int = 0
) -> Iterator[tuple[int, list[dict]]]:
    """Every step of a transcription: how far it has come, and the lines that are new. The last
    step is the end of the recording."""
    length = 0

    def framed() -> Iterator[np.ndarray]:
        """The recording with silence around it, which `chunks` keeps around speech. Without it, a
        click at the very beginning or end would be taken for a word."""
        nonlocal length
        yield np.zeros(MARGIN, np.int16)
        for block in samples(path):
            length += len(block)
            yield block
        yield np.zeros(MARGIN, np.int16)

    def ms(position: int) -> int:
        """Where a position in the framed recording is in the real one."""
        return _ms(min(max(position - MARGIN, 0), length))

    pieces = chunks(framed(), start_ms * RATE // 1000 + MARGIN if start_ms else 0)
    while batch := next(batched(pieces, model.batch), None):
        found = []
        for piece, heard in zip(
            batch, model.hear([piece.samples for piece in batch], language), strict=True
        ):
            words = [
                Word(
                    word.text,
                    ms(piece.start + word.start_ms * RATE // 1000),
                    ms(piece.start + word.end_ms * RATE // 1000),
                )
                for word in heard.words
            ]
            found += lines(heard.text, words, ms(piece.start), ms(piece.end))
        yield ms(batch[-1].end), found
    if not length:
        raise Unreadable("no sound")
    yield _ms(length), []


def _ms(position: int) -> int:
    return position * 1000 // RATE


def serve(load: Callable[[], object], jobs: Iterator[str], answer: Callable[[dict], None]) -> None:
    """Answers jobs until there are no more. The model is loaded for the first."""
    model = None
    for job in jobs:
        job = json.loads(job)
        try:
            model = model or load()
            position = job["position_ms"]
            for position, found in transcribe(
                Path(job["path"]), job["language"], model, job["position_ms"]
            ):
                answer({"position_ms": position, "lines": found})
            answer({"done": position})
        except Unreadable as error:
            log.warning("The recording can't be read: %s", error)
            answer({"error": "unreadable"})
        except GpuMemory:
            log.warning("The GPU hasn't enough free memory.")
            answer({"error": "gpu_memory"})
            # What was loaded may be half a model, and its memory is needed elsewhere.
            return
        except Exception:
            log.exception("The transcription failed.")
            answer({"error": "internal"})
            return


def main() -> None:
    from src.fetch import model_folder
    from src.model import Model, device

    # Libraries print where they like. Only answers go to the service.
    answers = os.fdopen(os.dup(1), "w", buffering=1, encoding="utf-8")
    os.dup2(2, 1)
    logging.basicConfig(level=logging.WARNING, format="%(levelname)s %(name)s: %(message)s")
    if sys.argv[1:] == ["device"]:
        print(json.dumps({"device": device()}), file=answers)
        return
    # The wiki on the same server comes first.
    os.nice(10)
    serve(
        lambda: Model(model_folder()),
        iter(sys.stdin.readline, ""),
        lambda message: print(json.dumps(message), file=answers),
    )


if __name__ == "__main__":
    main()
