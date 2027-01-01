"""The service answers in the shapes of `contract/*.json`: every key of an example is there with
the same type, a list's elements are like the example's first, and only what the README calls
"or null" may be null."""

import json
import re
from pathlib import Path

import pytest

from src.app import CONTRACT
from src.config import LANGUAGES
from tests.sound import tone, write
from tests.test_api import A, ask, put

FOLDER = Path(__file__).resolve().parent.parent / "contract"
# What may be null, and what it is otherwise.
NULLABLE = {"duration_ms": 1, "device": "gpu", "running": "id", "error": "code"}


def example(name):
    return json.loads((FOLDER / f"{name}.json").read_text(encoding="utf-8"))


def check(found, like, key=None):
    if found is None or like is None:
        assert key in NULLABLE, key
        kept = [value for value in (found, like) if value is not None]
        assert all(type(value) is type(NULLABLE[key]) for value in kept), key
        return
    assert type(found) is type(like), key
    if isinstance(like, dict):
        assert found.keys() == like.keys()
        for name in like:
            check(found[name], like[name], name)
    elif isinstance(like, list) and like:
        for item in found:
            check(item, like[0], key)


def test_the_readme_names_the_version():
    text = (FOLDER / "README.md").read_text(encoding="utf-8")
    assert text.startswith(f"# Service contract v{CONTRACT} ")
    assert f"`X-Speech-Contract: {CONTRACT}`" in text


def test_every_example_is_one_the_readme_shows():
    text = (FOLDER / "README.md").read_text(encoding="utf-8")
    assert {path.name for path in FOLDER.glob("*.json")} == (
        set(re.findall(r"`([a-z.]+\.json)`", text))
    )


def test_the_service_answers_like_the_examples(client, tmp_path, monkeypatch):
    sound = write(tmp_path / "a.mp3", tone(3)).read_bytes()
    check(put(client, A, sound).json(), example("recording"))
    check(client.get("/api/recordings").json(), example("recordings"))
    check(ask(client, A).json(), example("transcript.queued"))
    done = client.until(A, "done")
    check(done, example("transcript.done"))
    assert done["lines"]
    monkeypatch.setenv("FAKE_ERROR", "gpu")
    ask(client, A)
    check(client.until(A, "failed"), example("transcript.failed"))
    monkeypatch.setenv("FAKE_ERROR", "")
    monkeypatch.setenv("FAKE_SLOW", "20")
    ask(client, A)
    check(client.until(A, "running"), example("transcript.running"))
    status = client.get("/api/status").json()
    check(status, example("status"))
    assert status["languages"] == example("status")["languages"] == LANGUAGES
    check(client.get("/nothing").json(), example("error"))


@pytest.mark.parametrize("name", [path.stem for path in FOLDER.glob("*.json")])
def test_the_examples_keep_their_own_rules(name):
    check(example(name), example(name))
