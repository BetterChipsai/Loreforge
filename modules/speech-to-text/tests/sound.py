"""Recordings made up for the tests."""

from fractions import Fraction
from pathlib import Path

import av
import numpy as np

from src.audio import RATE

CODECS = {
    "wav": "pcm_s16le",
    "flac": "flac",
    "mp3": "libmp3lame",
    "ogg": "libopus",
    "m4a": "aac",
    "aac": "aac",
    "webm": "libopus",
    "mkv": "aac",
}


def tone(seconds: float, loudness: float = 0.3) -> np.ndarray:
    times = np.arange(round(seconds * RATE)) / RATE
    return (np.sin(times * 440 * 2 * np.pi) * loudness * 32767).astype(np.int16)


def silence(seconds: float) -> np.ndarray:
    return np.zeros(round(seconds * RATE), np.int16)


def write(
    path: Path, sound: np.ndarray, rate: int = 48_000, layout: str = "stereo", jump: float = 0
) -> Path:
    """Writes `sound` in the format of the file's ending. With `jump`, the second half starts that
    many seconds later by the file's own times."""
    with av.open(str(path), "w") as container:
        stream = container.add_stream(CODECS[path.suffix[1:]], rate=rate, layout=layout)
        resampler = av.AudioResampler(stream.cctx.format, layout, rate, frame_size=960)
        frame = av.AudioFrame.from_ndarray(sound[None], format="s16", layout="mono")
        frame.sample_rate = RATE
        written = 0
        for piece in [*resampler.resample(frame), *resampler.resample(None)]:
            late = jump if written >= len(sound) * rate // RATE // 2 else 0
            piece.pts = written + round(late * rate)
            piece.time_base = Fraction(1, rate)
            written += piece.samples
            container.mux(stream.encode(piece))
        container.mux(stream.encode(None))
    return path
