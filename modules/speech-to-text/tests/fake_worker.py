"""The real worker with a model that needs no PyTorch: it hears how long a piece is.

What it should do besides comes from the environment: FAKE_ERROR (`gpu`, `crash`, `exit`),
FAKE_SLOW (seconds for each piece) and FAKE_LOG (a file that gets a line for every start)."""

import json
import os
import sys
import time

from src.audio import RATE
from src.heard import GpuMemory, Heard, Word
from src.worker import serve


class FakeModel:
    batch = 2

    def hear(self, pieces, language):
        time.sleep(float(os.environ.get("FAKE_SLOW", 0)))
        match os.environ.get("FAKE_ERROR"):
            case "gpu":
                raise GpuMemory
            case "crash":
                raise RuntimeError("made up")
            case "exit":
                os._exit(1)
        found = []
        for piece in pieces:
            length = round(len(piece) / RATE)
            end = length * 1000
            found.append(
                Heard(f"{language} {length}", [Word(language, 0, 10), Word(str(length), 10, end)])
            )
        return found


def log(line):
    if path := os.environ.get("FAKE_LOG"):
        with open(path, "a") as file:
            file.write(line + "\n")


if __name__ == "__main__":
    if sys.argv[1:] == ["device"]:
        print(json.dumps({"device": "cpu"}))
    else:
        log("start")
        assert "MODULE_TOKEN" not in os.environ
        serve(FakeModel, iter(sys.stdin.readline, ""), lambda it: print(json.dumps(it), flush=True))
        log("end")
