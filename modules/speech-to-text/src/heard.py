"""What a speech model hands back. Apart from the model, so that nothing else needs PyTorch."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Word:
    text: str
    start_ms: int
    end_ms: int


@dataclass(frozen=True)
class Heard:
    """What was said in one piece of a recording, and when, counted from the piece's start.
    `words` are those the model could time."""

    text: str
    words: list[Word]


class GpuMemory(Exception):
    """The GPU hasn't enough free memory, not even for one piece at a time."""
