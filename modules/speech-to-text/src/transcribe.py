"""Transcribes a file by hand, without the service:

python -m src.transcribe recording.mp3 --language de
"""

import argparse
import sys
import time
from pathlib import Path

from src.config import LANGUAGES


def clock(ms: int) -> str:
    seconds = ms // 1000
    return f"{seconds // 3600}:{seconds // 60 % 60:02}:{seconds % 60:02}"


def main() -> None:
    parser = argparse.ArgumentParser(prog="python -m src.transcribe")
    parser.add_argument("file", type=Path)
    parser.add_argument("--language", choices=LANGUAGES, required=True)
    options = parser.parse_args()

    from src.fetch import model_folder
    from src.model import Model
    from src.worker import transcribe

    model = Model(model_folder())
    began, end = time.monotonic(), 0
    for position, lines in transcribe(options.file, options.language, model):
        end = position
        for line in lines:
            print(f"{clock(line['start_ms'])}  {line['text']}", flush=True)
    took = time.monotonic() - began
    print(f"{clock(end)} of sound in {took:.0f} s on the {model.device}", file=sys.stderr)


if __name__ == "__main__":
    main()
