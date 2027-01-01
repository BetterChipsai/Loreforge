"""Reads recordings: what they are, and their sound as the model wants it.

A recording is somebody's upload, and FFmpeg can read formats that name other files or addresses.
So the format is told from the first bytes, only the ones below are read, and nothing but the file
itself can be opened.
"""

import json
import logging
import sys
from collections.abc import Iterator
from pathlib import Path

import av
import numpy as np

RATE = 16_000
HEAD_BYTES = 16
# No session is longer. A damaged file can claim anything.
LONGEST_SECONDS = 24 * 60 * 60
# A jump in the file's own times above this is a gap in the sound, not rounding.
GAP_SECONDS = 0.2

log = logging.getLogger(__name__)


class Unreadable(Exception):
    """This isn't a recording the service can read."""


def sniff(head: bytes) -> tuple[str, str]:
    """FFmpeg's name of the format and its media type, from a file's first bytes."""
    if head[:4] in (b"RIFF", b"RF64") and head[8:12] == b"WAVE":
        return "wav", "audio/wav"
    if head[:4] == b"fLaC":
        return "flac", "audio/flac"
    if head[:4] == b"OggS":
        return "ogg", "audio/ogg"
    if head[4:8] == b"ftyp":
        return "mov", "audio/mp4"
    if head[:4] == b"\x1aE\xdf\xa3":
        return "matroska", "audio/webm"
    if head[:3] == b"ID3":
        return "mp3", "audio/mpeg"
    if len(head) > 1 and head[0] == 0xFF and head[1] & 0xF6 == 0xF0:
        return "aac", "audio/aac"
    if len(head) > 1 and head[0] == 0xFF and head[1] & 0xE0 == 0xE0:
        return "mp3", "audio/mpeg"
    raise Unreadable("unknown format")


def _open(path: Path) -> tuple[av.container.InputContainer, str]:
    with path.open("rb") as file:
        name, media_type = sniff(file.read(HEAD_BYTES))
    try:
        container = av.open(str(path), format=name, options={"protocol_whitelist": "file"})
    except (av.FFmpegError, ValueError) as error:
        raise Unreadable(str(error)) from error
    if not container.streams.audio:
        container.close()
        raise Unreadable("no sound track")
    return container, media_type


def probe(path: Path) -> dict:
    """What the file says about itself, once a first piece of sound has been read from it."""
    container, media_type = _open(path)
    with container:
        stream = container.streams.audio[0]
        seconds = None
        if stream.duration is not None and stream.time_base is not None:
            seconds = float(stream.duration * stream.time_base)
        elif container.duration is not None:
            seconds = container.duration / av.time_base
    if next(samples(path), None) is None:
        raise Unreadable("no sound")
    known = seconds is not None and 0 < seconds <= LONGEST_SECONDS
    return {"media_type": media_type, "duration_ms": round(seconds * 1000) if known else None}


def samples(path: Path) -> Iterator[np.ndarray]:
    """The first sound track as 16-bit mono at `RATE`, in pieces. Where the file's times jump, as
    in a recording that pauses while nobody speaks, silence fills the gap: otherwise the tracks of
    two players would drift apart. A damaged piece is skipped, and a file that breaks off ends
    there."""
    container, _ = _open(path)
    with container:
        stream = container.streams.audio[0]
        resampler = None
        shape = begin = None
        done = 0
        for frame in _frames(container, stream):
            if frame.time is not None:
                begin = frame.time if begin is None else begin
                missing = round((frame.time - begin) * RATE) - done
                if done + missing > LONGEST_SECONDS * RATE:
                    raise Unreadable("too long")
                while missing > GAP_SECONDS * RATE:
                    silence = np.zeros(min(missing, 30 * RATE), np.int16)
                    missing -= len(silence)
                    done += len(silence)
                    yield silence
            if shape != (frame.format.name, frame.layout.name, frame.sample_rate):
                shape = (frame.format.name, frame.layout.name, frame.sample_rate)
                resampler = av.AudioResampler(format="s16", layout="mono", rate=RATE)
            frame.pts = None
            for piece in resampler.resample(frame):
                done += piece.samples
                yield piece.to_ndarray()[0]
        if resampler is not None:
            for piece in resampler.resample(None):
                yield piece.to_ndarray()[0]


def _frames(container, stream) -> Iterator[av.AudioFrame]:
    skipped = 0
    packets = container.demux(stream)
    while True:
        try:
            packet = next(packets, None)
        except av.FFmpegError:
            log.warning("The recording breaks off.")
            packet = None
        if packet is None:
            break
        try:
            yield from packet.decode()
        except av.FFmpegError:
            skipped += 1
    if skipped:
        log.warning("Skipped %d damaged pieces of the recording.", skipped)


if __name__ == "__main__":
    # In a process of its own, so that a file made to crash FFmpeg doesn't take the service along.
    try:
        print(json.dumps(probe(Path(sys.argv[1]))))
    except Unreadable:
        raise SystemExit(3) from None
