"""The real model on real voices, which no other test has:

    python -m tests.real_model fetch <folder>   downloads sentences read aloud, German and English
    python -m tests.real_model check <folder>   makes recordings of them and transcribes those

The sentences are the first ones of FLEURS (Google, CC BY 4.0). `.github/workflows/speech-model.yml`
runs both. `check` fails if too many words are wrong, if a line is at the wrong time, or if the
model hears words in noise, clicks and knocks.
"""

import re
import sys
import tarfile
import time
import unicodedata
import urllib.request
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from src.audio import RATE, samples

FLEURS = (
    "https://huggingface.co/datasets/google/fleurs/resolve/"
    "4683b04af03d2d9549064c7d72060a9a94bb6046/data"
)
LANGUAGES = {"de": "de_de", "en": "en_us"}
SENTENCES = 12
# The model's makers measured 2.5 % in German. Numbers it writes as digits count as wrong here.
MOST_WRONG = 0.12
GAP_SECONDS, NOISE_SECONDS = 3, 20


def fetch(folder: Path) -> None:
    for language, name in LANGUAGES.items():
        target = folder / language
        target.mkdir(parents=True, exist_ok=True)
        with urllib.request.urlopen(f"{FLEURS}/{name}/dev.tsv") as answer:
            rows = [line.split("\t") for line in answer.read().decode().splitlines()]
        said = {row[1]: row[2] for row in rows}
        # The archive has hundreds of megabytes. Its beginning is enough.
        with (
            urllib.request.urlopen(f"{FLEURS}/{name}/audio/dev.tar.gz") as answer,
            tarfile.open(fileobj=answer, mode="r|gz") as archive,
        ):
            found = 0
            for member in archive:
                clip = Path(member.name).name
                if clip not in said:
                    continue
                (target / f"{found:02}.wav").write_bytes(archive.extractfile(member).read())
                (target / f"{found:02}.txt").write_text(said[clip], encoding="utf-8")
                found += 1
                if found == SENTENCES:
                    break


def words(text: str) -> list[str]:
    return re.sub(r"[^\w]+", " ", unicodedata.normalize("NFKC", text).casefold()).split()


def wrong(said: list[str], heard: list[str]) -> int:
    """How many words have to change to turn one into the other."""
    row = list(range(len(heard) + 1))
    for at, word in enumerate(said, 1):
        before, row[0] = row[0], at
        for to, other in enumerate(heard, 1):
            before, row[to] = (
                row[to],
                min(row[to] + 1, row[to - 1] + 1, before + (word != other)),
            )
    return row[-1]


def check(folder: Path) -> None:
    from src.fetch import model_folder
    from src.model import Model
    from tests.sound import silence

    model = Model(model_folder())
    good = True
    for language in LANGUAGES:
        voices = [
            (np.concatenate(list(samples(clip))), clip.with_suffix(".txt").read_text("utf-8"))
            for clip in sorted((folder / language).glob("*.wav"))
        ]
        print(f"{language}, every voice in a recording of its own, as loud as it is")
        alone = [_listen(model, language, [voice]) for voice in voices]
        good = _good(alone) and good
        print(f"{language}, a faint noise and then all voices in one recording, equally loud")
        noise = np.random.default_rng(1).normal(0, 60, NOISE_SECONDS * RATE).astype(np.int16)
        together = _listen(model, language, [(_loud(sound), text) for sound, text in voices], noise)
        good = _good([together]) and good
        print(f"{language}, clicks and knocks, which are no words")
        clicks = [part for _ in range(8) for part in (_click(), silence(GAP_SECONDS))]
        good = not _listen(model, language, [], np.concatenate(clicks)).lines and good
    if not good:
        raise SystemExit("The model doesn't hear well enough.")


@dataclass
class Result:
    words: int
    wrong: int
    lines: int
    astray: int
    seconds: float
    took: float


def _listen(model, language: str, voices: list[tuple[np.ndarray, str]], before=None) -> Result:
    """Makes one recording of the voices, with `before` at its beginning, and transcribes it."""
    from src.worker import transcribe
    from tests.sound import silence, write

    parts = [silence(GAP_SECONDS) if before is None else before]
    position, spans, said = len(parts[0]) / RATE, [], []
    for sound, text in voices:
        spans.append((position - 0.5, position + len(sound) / RATE + 0.5))
        said += words(text)
        parts += [sound, silence(GAP_SECONDS)]
        position += len(sound) / RATE + GAP_SECONDS
    path = write(Path("/tmp/recording.ogg"), np.concatenate(parts))
    began = time.monotonic()
    lines = [line for _, found in transcribe(path, language, model) for line in found]
    took = time.monotonic() - began
    for line in lines:
        print(f"{line['start_ms'] / 1000:7.2f} {line['end_ms'] / 1000:7.2f}  {line['text']}")
    astray = [
        line
        for line in lines
        if not any(
            start <= line["start_ms"] / 1000 and line["end_ms"] / 1000 <= end
            for start, end in spans
        )
    ]
    heard = words(" ".join(line["text"] for line in lines))
    return Result(len(said), wrong(said, heard), len(lines), len(astray), position, took)


def _click() -> np.ndarray:
    fading = np.exp(-np.arange(RATE // 5) / RATE / 0.03)
    return (np.random.default_rng(1).normal(0, 3000, RATE // 5) * fading).astype(np.int16)


def _loud(sound: np.ndarray) -> np.ndarray:
    return (sound * (20000 / np.abs(sound.astype(int)).max())).astype(np.int16)


def _good(results: list[Result]) -> bool:
    count = {
        field: sum(getattr(result, field) for result in results)
        for field in ("words", "wrong", "lines", "astray", "seconds", "took")
    }
    share = count["wrong"] / count["words"]
    print(
        f"  {share:.1%} of {count['words']} words wrong, {count['astray']} of {count['lines']} "
        f"lines at a wrong time, {count['seconds'] / count['took']:.1f} times as fast as speech",
        flush=True,
    )
    return share <= MOST_WRONG and not count["astray"]


if __name__ == "__main__":
    {"fetch": fetch, "check": check}[sys.argv[1]](Path(sys.argv[2]))
