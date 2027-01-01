import json
import subprocess
import sys

import av
import numpy as np
import pytest

from src.audio import RATE, Unreadable, probe, samples, sniff
from tests.sound import silence, tone, write

MEDIA_TYPES = {
    "wav": "audio/wav",
    "flac": "audio/flac",
    "mp3": "audio/mpeg",
    "ogg": "audio/ogg",
    "m4a": "audio/mp4",
    "aac": "audio/aac",
    "webm": "audio/webm",
    "mkv": "audio/webm",
}


@pytest.mark.parametrize("ending", MEDIA_TYPES)
def test_reads_every_format(tmp_path, ending):
    path = write(tmp_path / f"a.{ending}", np.concatenate([silence(1), tone(2)]))
    found = probe(path)
    assert found["media_type"] == MEDIA_TYPES[ending]
    # AAC files without a container only guess their length.
    if ending != "aac":
        assert found["duration_ms"] == pytest.approx(3000, abs=100)
    sound = np.concatenate(list(samples(path)))
    assert sound.dtype == np.int16
    assert len(sound) / RATE == pytest.approx(3, abs=0.1)
    assert np.abs(sound[: RATE // 2]).max() < 50
    assert np.abs(sound[2 * RATE :]).max() > 5000


@pytest.mark.parametrize("rate,layout", [(8000, "mono"), (16000, "stereo"), (44100, "mono")])
def test_any_rate_and_layout_becomes_mono_at_the_models_rate(tmp_path, rate, layout):
    path = write(tmp_path / "a.wav", tone(1), rate, layout)
    assert len(np.concatenate(list(samples(path)))) == pytest.approx(RATE, abs=RATE // 50)


def test_a_gap_in_the_files_times_is_silence(tmp_path):
    path = write(tmp_path / "a.mkv", tone(4), jump=70)
    sound = np.concatenate(list(samples(path)))
    assert len(sound) / RATE == pytest.approx(74, abs=0.1)
    assert np.abs(sound[10 * RATE : 60 * RATE]).max() == 0
    assert np.abs(sound[73 * RATE :]).max() > 5000


def test_a_recording_that_breaks_off_is_read_up_to_there(tmp_path):
    whole = write(tmp_path / "a.mp3", tone(10)).read_bytes()
    broken = tmp_path / "b.mp3"
    broken.write_bytes(whole[: len(whole) // 2])
    assert len(np.concatenate(list(samples(broken)))) / RATE == pytest.approx(5, abs=0.3)


def test_damage_in_the_middle_is_skipped(tmp_path):
    content = bytearray(write(tmp_path / "a.mp3", tone(10)).read_bytes())
    content[len(content) // 2 : len(content) // 2 + 2000] = b"\x55" * 2000
    (tmp_path / "b.mp3").write_bytes(content)
    sound = np.concatenate(list(samples(tmp_path / "b.mp3")))
    assert len(sound) / RATE == pytest.approx(10, abs=1)


def test_a_film_without_sound_is_no_recording(tmp_path):
    path = tmp_path / "a.mkv"
    with av.open(str(path), "w") as container:
        stream = container.add_stream("mpeg4", rate=10)
        stream.cctx.width = stream.cctx.height = 64
        container.mux(stream.encode(av.VideoFrame(64, 64, "yuv420p")))
        container.mux(stream.encode(None))
    with pytest.raises(Unreadable):
        probe(path)


@pytest.mark.parametrize(
    "content",
    [
        b"",
        b"hello",
        b"%PDF-1.7 and more of it",
        # Formats that name other files or addresses.
        b"#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\n/etc/passwd\n",
        b"ffconcat version 1.0\nfile /etc/passwd\n",
        # The right beginning, and nothing behind it.
        b"ID3" + b"\x00" * 100,
        b"RIFF\x00\x00\x00\x00WAVEfmt ",
        b"\x1aE\xdf\xa3" + b"\x00" * 100,
    ],
)
def test_anything_else_is_refused(tmp_path, content):
    path = tmp_path / "a"
    path.write_bytes(content)
    with pytest.raises(Unreadable):
        probe(path)
    answer = subprocess.run([sys.executable, "-m", "src.audio", str(path)], capture_output=True)
    assert (answer.returncode, answer.stdout) == (3, b"")


def test_the_process_of_its_own_prints_what_it_found(tmp_path):
    path = write(tmp_path / "a.flac", tone(1))
    answer = subprocess.run([sys.executable, "-m", "src.audio", str(path)], capture_output=True)
    assert json.loads(answer.stdout) == probe(path)


def test_sniff_needs_only_the_first_bytes():
    assert sniff(b"\xff\xfb\x90\x00") == ("mp3", "audio/mpeg")
    assert sniff(b"\xff\xf1\x50\x80") == ("aac", "audio/aac")
