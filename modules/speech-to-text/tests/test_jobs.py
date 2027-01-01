import json
import time

import numpy as np
import pytest

from tests.sound import silence, tone, write
from tests.test_api import A, B, C, ask, put


@pytest.fixture()
def recording(tmp_path):
    """Six pieces, which are three steps for the worker."""
    sound = np.concatenate([part for _ in range(6) for part in (tone(1), silence(3))])
    return write(tmp_path / "a.flac", sound).read_bytes()


@pytest.fixture()
def log(tmp_path):
    (tmp_path / "log").touch()
    return lambda: (tmp_path / "log").read_text().split()


def test_one_after_the_other_with_one_worker(client, recording, log):
    for name in (A, B, C):
        put(client, name, recording)
    for name in (B, A, C):
        ask(client, name)
    client.until(C, "done")
    assert [client.until(name, "done")["status"] for name in (A, B)] == ["done", "done"]
    for _ in range(200):
        if "end" not in log():
            time.sleep(0.02)
    # It ends when nothing waits, and so frees the GPU.
    assert log() == ["start", "end"]


def test_a_transcription_can_be_stopped(client, recording, monkeypatch, log):
    monkeypatch.setenv("FAKE_SLOW", "30")
    for name in (A, B):
        put(client, name, recording)
        ask(client, name)
    client.until(A, "running")
    status = client.get("/api/status").json()
    assert (status["running"], status["queued"]) == (A, 1)
    while log() != ["start"]:
        time.sleep(0.02)
    monkeypatch.setenv("FAKE_SLOW", "0")
    assert client.delete(f"/api/recordings/{A}/transcript").status_code == 204
    assert client.until(B, "done")["lines"]
    assert client.get(f"/api/recordings/{A}/transcript").status_code == 404
    assert log()[:2] == ["start", "start"]


def test_deleting_a_recording_stops_it_too(client, recording, monkeypatch, root):
    monkeypatch.setenv("FAKE_SLOW", "30")
    put(client, A, recording)
    ask(client, A)
    client.until(A, "running")
    client.delete(f"/api/recordings/{A}")
    assert not (root / A).exists()
    monkeypatch.setenv("FAKE_SLOW", "0")
    put(client, A, recording)
    ask(client, A)
    assert client.until(A, "done")["lines"]


def test_asking_again_starts_over(client, recording, monkeypatch):
    put(client, A, recording)
    ask(client, A, "de")
    assert client.until(A, "done")["lines"][0]["text"] == "de 3"
    monkeypatch.setenv("FAKE_SLOW", "0.3")
    ask(client, A, "de")
    client.until(A, "running")
    assert ask(client, A, "en").json()["lines"] == []
    done = client.until(A, "done")
    assert [line["text"] for line in done["lines"]] == ["en 3"] * 6


def test_it_goes_on_after_a_restart(connect, recording, monkeypatch, root):
    monkeypatch.setenv("FAKE_SLOW", "0.5")
    client = connect()
    for name in (A, B):
        put(client, name, recording)
    for name in (B, A):
        ask(client, name)
    while client.until(B, "running")["position_ms"] == 0:
        pass
    connect.stop(client)
    before = json.loads((root / B / "transcript.json").read_text())
    assert before["status"] == "running" and len(before["lines"]) in (2, 4)
    monkeypatch.setenv("FAKE_SLOW", "0")
    client = connect()
    done = client.until(B, "done")
    assert [line["text"] for line in done["lines"]] == ["de 3"] * 6
    assert done["lines"][:2] == before["lines"][:2]
    starts = [line["start_ms"] for line in done["lines"]]
    assert starts == sorted(set(starts))
    assert len(client.until(A, "done")["lines"]) == 6


@pytest.mark.parametrize(
    "error,code", [("gpu", "gpu_memory"), ("crash", "internal"), ("exit", "internal")]
)
def test_a_failure_costs_one_transcript(client, recording, monkeypatch, error, code):
    monkeypatch.setenv("FAKE_ERROR", error)
    put(client, A, recording)
    put(client, B, recording)
    ask(client, A)
    failed = client.until(A, "failed")
    assert (failed["error"], failed["lines"]) == (code, [])
    monkeypatch.delenv("FAKE_ERROR")
    ask(client, B)
    assert client.until(B, "done")["lines"]
    ask(client, A)
    assert client.until(A, "done")["error"] is None


def test_a_recording_that_became_unreadable(client, recording, root):
    put(client, A, recording)
    (root / A / "audio").write_bytes(b"nothing of use")
    ask(client, A)
    assert client.until(A, "failed")["error"] == "unreadable"


def test_what_was_left_of_an_upload_is_gone_after_a_restart(connect, root):
    client = connect()
    (root / ".aside" / "x").mkdir()
    (root / ".aside" / "x" / "audio").write_bytes(b"half")
    connect.stop(client)
    connect()
    assert not list((root / ".aside").iterdir())
