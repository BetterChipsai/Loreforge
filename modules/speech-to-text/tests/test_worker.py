import numpy as np
import pytest

from src.audio import RATE
from src.chunks import MARGIN
from src.worker import transcribe
from tests.fake_worker import FakeModel
from tests.sound import silence, tone, write


class Model(FakeModel):
    def __init__(self):
        self.heard = []

    def hear(self, pieces, language):
        self.heard += pieces
        return super().hear(pieces, language)


@pytest.mark.parametrize("parts", [[tone(2)], [tone(2), silence(5), tone(2)]])
def test_speech_at_the_very_edges_gets_silence_around_it_and_keeps_its_times(tmp_path, parts):
    model, sound = Model(), np.concatenate(parts)
    path = write(tmp_path / "recording.wav", sound, rate=RATE, layout="mono")
    *_, (end, _) = steps = list(transcribe(path, "de", model))
    found = [line for _, lines in steps for line in lines]
    whole = len(sound) * 1000 // RATE
    assert end == whole and (found[0]["start_ms"], found[-1]["end_ms"]) == (0, whole)
    assert not model.heard[0][: MARGIN - RATE // 100].any()
    assert not model.heard[-1][-MARGIN + RATE // 100 :].any()
    assert sum(len(piece) for piece in model.heard) == len(parts[::2]) * (2 * RATE + 2 * MARGIN)
