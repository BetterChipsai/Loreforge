import shutil
from collections import namedtuple

import numpy as np
import pytest

from src import app as app_module
from src.app import make_app
from tests.conftest import TOKEN
from tests.sound import silence, tone, write

A, B, C = "a" * 32, "b" * 32, "c" * 32


@pytest.fixture()
def recording(tmp_path):
    sound = np.concatenate([tone(4), silence(3), tone(2), silence(3), tone(6), silence(5)])
    return write(tmp_path / "a.mp3", sound).read_bytes()


def put(client, name, content):
    return client.put(f"/api/recordings/{name}", content=content)


def ask(client, name, language="de"):
    return client.put(f"/api/recordings/{name}/transcript", json={"language": language})


def stored(root):
    """What lies in the folder, without what doesn't count."""
    return sorted(path.name for path in root.iterdir() if path.name != ".aside")


def test_from_a_recording_to_its_transcript(client, recording):
    assert put(client, A, recording).status_code == 201
    assert ask(client, A).json()["status"] == "queued"
    done = client.until(A, "done")
    assert done["position_ms"] == pytest.approx(23000, abs=100)
    assert [line["text"] for line in done["lines"]] == ["de 6", "de 4", "de 8"]
    starts = [line["start_ms"] for line in done["lines"]]
    assert starts == [pytest.approx(at, abs=60) for at in (0, 6000, 11000)]
    assert done["error"] is None


def test_nobody_speaks(client, tmp_path):
    put(client, A, write(tmp_path / "a.flac", silence(40)).read_bytes())
    ask(client, A)
    done = client.until(A, "done")
    assert (done["lines"], done["position_ms"]) == ([], pytest.approx(40000, abs=100))


def test_a_recording_can_be_listened_to_in_parts(client, recording):
    put(client, A, recording)
    whole = client.get(f"/api/recordings/{A}/audio")
    assert whole.content == recording and whole.headers["content-type"] == "audio/mpeg"
    part = client.get(f"/api/recordings/{A}/audio", headers={"Range": "bytes=10-19"})
    assert (part.status_code, part.content) == (206, recording[10:20])


def test_recordings_are_listed_until_they_are_deleted(client, recording, root):
    put(client, B, recording)
    put(client, A, recording)
    ask(client, A)
    client.until(A, "done")
    assert [it["id"] for it in client.get("/api/recordings").json()["recordings"]] == [B, A]
    assert client.delete(f"/api/recordings/{A}").status_code == 204
    assert client.delete(f"/api/recordings/{A}").status_code == 204
    assert stored(root) == [B] and not list((root / ".aside").iterdir())
    for path in ("", "/audio", "/transcript"):
        answer = client.request("GET" if path else "PUT", f"/api/recordings/{A}{path}")
        assert answer.status_code == (404 if path else 400)


def test_a_transcript_is_deleted_alone(client, recording):
    put(client, A, recording)
    ask(client, A)
    client.until(A, "done")
    assert client.delete(f"/api/recordings/{A}/transcript").status_code == 204
    assert client.delete(f"/api/recordings/{A}/transcript").status_code == 204
    assert client.get(f"/api/recordings/{A}/transcript").status_code == 404
    assert client.get(f"/api/recordings/{A}/audio").status_code == 200


def test_an_upload_that_fails_leaves_nothing(client, recording, root, monkeypatch):
    def refused(content, status, code, name=A):
        answer = put(client, name, content)
        assert (answer.status_code, answer.json()["error"]) == (status, code)
        assert stored(root) == [] and not list((root / ".aside").iterdir())

    refused(b"", 400, "not_audio")
    refused(b"%PDF-1.7" + b"x" * 5000, 400, "not_audio")
    refused(b"ID3" + b"\x00" * 5000, 400, "not_audio")
    refused(recording, 400, "invalid", "A" * 32)
    refused(iter([recording]), 411, "length_required")
    usage = namedtuple("usage", "free")
    monkeypatch.setattr(shutil, "disk_usage", lambda path: usage(app_module.RESERVE_BYTES))
    refused(recording, 507, "insufficient_storage")


def test_the_size_has_a_limit(connect, recording):
    client = connect(max_upload_bytes=len(recording) - 1)
    answer = put(client, A, recording)
    assert (answer.status_code, answer.json()["error"]) == (413, "too_large")
    assert client.get("/api/status").json()["max_upload_bytes"] == len(recording) - 1


def test_an_id_is_used_once(client, recording):
    put(client, A, recording)
    assert put(client, A, b"ID3").json()["error"] == "exists"
    assert client.get(f"/api/recordings/{A}/audio").content == recording


def test_what_cant_be_transcribed(client, recording):
    assert ask(client, A).status_code == 404
    put(client, A, recording)
    for body in ({}, {"language": "xx"}, {"language": None}, {"language": ["de"]}, [], "de"):
        answer = client.put(f"/api/recordings/{A}/transcript", json=body)
        assert (answer.status_code, answer.json()["error"]) == (400, "invalid")
    assert client.put(f"/api/recordings/{A}/transcript", content=b"{").status_code == 400
    assert client.get(f"/api/recordings/{A}/transcript").json()["error"] == "not_found"


def test_only_with_the_token(client):
    assert client.get("/health", headers={"Authorization": ""}).json() == {"status": "ok"}
    assert client.head("/health", headers={"Authorization": ""}).status_code == 200
    for given in ("", "Bearer", f"Bearer {TOKEN}x", TOKEN, "Bearer ä".encode()):
        for path in ("/api/status", "/api/recordings", f"/api/recordings/{A}", "/nothing"):
            answer = client.get(path, headers={"Authorization": given})
            assert answer.status_code == 401 and answer.json()["error"] == "unauthorized"
            assert answer.headers["x-speech-contract"] == "1"


def test_it_doesnt_start_with_a_short_token():
    with pytest.raises(SystemExit):
        make_app(None, None, "t" * 31)


def test_unknown_paths_methods_and_failures(client, monkeypatch):
    assert client.get("/nothing").json()["error"] == "not_found"
    answer = client.post("/api/status")
    assert (answer.status_code, answer.json()["error"]) == (405, "method_not_allowed")
    monkeypatch.setattr(app_module, "_id", lambda request: 1 / 0)
    answer = client.get(f"/api/recordings/{A}/transcript")
    assert (answer.status_code, answer.json()["error"]) == (500, "internal")
    assert answer.headers["x-speech-contract"] == "1"
