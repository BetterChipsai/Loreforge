"""Cuts a recording into pieces the model can take, and leaves the silence out.

The model hears at most `LONGEST` at once. A piece ends at a long pause, or else where it is
quietest. What is as good as silent is skipped, which is most of a track with one player's voice.
"""

from collections.abc import Iterable, Iterator
from dataclasses import dataclass

import numpy as np

from src.audio import RATE

FRAME = RATE // 50
LONGEST = 30 * RATE
# Without a long pause, a piece is cut in the time from here to `LONGEST`.
EARLIEST = 20 * RATE
PAUSE = 2 * RATE
# What is kept around speech. With less, the model takes a click or a knock for a word, such as
# "Thank you." With more, it misses a word that stands alone.
MARGIN = RATE
# -60 dB. A voice in a normal recording is louder than this.
QUIET = 32768 / 1000
# A sound has to stand out this much from the noise, unless the noise is louder than a third of
# `NOISY` (-40 dB): then everything from `NOISY` on is heard.
ABOVE_NOISE, NOISY = 3, 32768 / 100
# How much sound it takes to tell the noise.
NOISE_SHOWS = 10 * RATE
# In a faint recording, sounds below `QUIET` are heard too, but none this much fainter than the
# voices: that is somebody else in the headphones.
BELOW_VOICE = 30
# The shortest sound worth hearing: a click is shorter.
SHORTEST_FRAMES = 5


@dataclass(frozen=True)
class Chunk:
    """A piece that starts at the sample `start` of the recording."""

    start: int
    samples: np.ndarray

    @property
    def end(self) -> int:
        return self.start + len(self.samples)


def chunks(blocks: Iterable[np.ndarray], start: int = 0) -> Iterator[Chunk]:
    """The pieces of a recording from the sample `start` on."""
    blocks = iter(blocks)
    buffer, position, ended = np.empty(0, np.int16), 0, False
    noise = voice = 0.0
    while True:
        waiting = [buffer]
        length = len(buffer)
        while length < LONGEST + FRAME and not ended:
            block = next(blocks, None)
            if block is None:
                ended = True
                break
            if position + len(block) <= start and not length:
                position += len(block)
                continue
            waiting.append(block)
            length += len(block)
        buffer = np.concatenate(waiting)
        if not len(buffer):
            return
        if position < start:
            cut = min(start - position, len(buffer))
        else:
            levels = _levels(buffer[:LONGEST])
            if (sounding := levels[levels >= 1]).size:
                quietest, loudest = np.percentile(sounding, [5, 95])
                # A short sound may be all voice, without a moment of mere noise.
                if sounding.size * FRAME >= NOISE_SHOWS:
                    noise = quietest
                voice = max(voice, loudest)
            loud = levels >= max(
                1, min(noise * ABOVE_NOISE, NOISY), min(voice / BELOW_VOICE, QUIET)
            )
            first = int(loud.argmax()) * FRAME
            if not loud.any():
                # The last moment stays: it may belong to the word that follows.
                cut = min(len(buffer), LONGEST)
                if cut < len(buffer) or not ended:
                    cut -= MARGIN
            elif first > MARGIN:
                cut = first - MARGIN
            else:
                cut = _end(buffer, loud, ended)
                if loud[: cut // FRAME + 1].sum() >= SHORTEST_FRAMES:
                    yield Chunk(position, buffer[:cut])
        buffer = buffer[cut:]
        position += cut


def _levels(samples: np.ndarray) -> np.ndarray:
    """How loud each frame is."""
    whole = np.zeros(-(-len(samples) // FRAME) * FRAME, np.float32)
    whole[: len(samples)] = samples
    return np.sqrt(np.square(whole.reshape(-1, FRAME)).mean(axis=1))


def _end(buffer: np.ndarray, loud: np.ndarray, ended: bool) -> int:
    """Where the piece at the start of `buffer` ends."""
    spoken = np.flatnonzero(loud)
    pauses = np.flatnonzero(np.diff(spoken) > PAUSE // FRAME)
    last = spoken[pauses[0]] if len(pauses) else spoken[-1]
    whole = ended and len(buffer) <= LONGEST
    if len(pauses) or whole or (len(loud) - 1 - last) * FRAME > PAUSE:
        return min((int(last) + 1) * FRAME + MARGIN, len(buffer))
    around = np.ones(10) / 10
    levels = np.convolve(_levels(buffer[EARLIEST:LONGEST]), around, mode="valid")
    return EARLIEST + (int(levels.argmin()) + len(around) // 2) * FRAME
