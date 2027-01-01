import numpy as np
import pytest

from src.audio import RATE
from src.chunks import LONGEST, MARGIN, chunks
from tests.sound import silence, tone


def cut(*parts, start=0, block=7001):
    sound = np.concatenate(parts)
    blocks = (sound[at : at + block] for at in range(0, len(sound), block))
    found = list(chunks(blocks, start))
    for chunk in found:
        assert len(chunk.samples) <= LONGEST
        np.testing.assert_array_equal(chunk.samples, sound[chunk.start : chunk.end])
    return [(chunk.start / RATE, chunk.end / RATE) for chunk in found]


def near(*times):
    return tuple(pytest.approx(time, abs=0.05) for time in times)


def test_silence_is_left_out():
    edge = MARGIN / RATE
    found = cut(silence(50), tone(3), silence(100), tone(2), silence(70))
    assert found == [near(50 - edge, 53 + edge), near(153 - edge, 155 + edge)]
    assert cut(silence(100)) == cut(silence(0)) == cut(silence(0.01)) == []


@pytest.mark.parametrize("block", [320, 5000, 40 * RATE, 200 * RATE])
def test_the_size_of_the_blocks_changes_nothing(block):
    parts = [silence(31), tone(3), silence(29), tone(45), silence(3)]
    assert cut(*parts, block=block) == cut(*parts)


def test_a_short_pause_doesnt_end_a_piece():
    assert cut(tone(3), silence(1.5), tone(3)) == [near(0, 7.5)]


def test_without_a_long_pause_it_is_cut_where_it_is_quietest():
    found = cut(tone(10), silence(0.5), tone(13), tone(0.4, 0.01), tone(20))
    [(_, first), (second, end)] = found
    assert 23.5 < first < 23.9 and second == first and end == 43.9


def test_speech_without_any_pause_is_cut_all_the_same():
    found = cut(tone(100))
    assert found[0][0] == 0 and found[-1][1] == 100
    for (_, end), (start, _) in zip(found, found[1:], strict=False):
        assert end == start


def test_a_faint_voice_is_heard_and_a_click_is_not():
    assert len(cut(silence(5), tone(2, 0.004), silence(5))) == 1
    assert cut(silence(5), tone(0.04), silence(5)) == []


def hiss(seconds, loudness):
    noise = np.random.default_rng(1).normal(0, loudness, round(seconds * RATE))
    return noise.round().astype(np.int16)


def test_in_a_faint_recording_the_voice_is_what_stands_out_from_the_noise():
    voice = tone(4, 0.0009) + hiss(4, 3)
    found = cut(hiss(40, 3), voice, hiss(40, 3), voice, hiss(1, 3), voice)
    assert found == [near(39, 45), near(83, 93)]
    assert cut(hiss(100, 10)) == cut(hiss(100, 90)) == []


def test_a_voice_in_loud_noise_is_heard():
    voice = tone(4, 0.05) + hiss(4, 300)
    assert len(cut(hiss(40, 300), voice, hiss(40, 300))) >= 1


def test_somebody_else_in_the_headphones_is_not_heard():
    found = cut(tone(4), hiss(40, 2), tone(4, 0.0009) + hiss(4, 2), hiss(40, 2))
    assert found == [near(0, 5)]


def test_it_goes_on_from_any_place():
    parts = [tone(3), silence(40), tone(3), silence(40), tone(3)]
    whole = cut(*parts)
    assert cut(*parts, start=round(whole[0][1] * RATE)) == whole[1:]
    assert cut(*parts, start=round(whole[1][1] * RATE)) == whole[2:]
    assert cut(*parts, start=1000 * RATE) == []
