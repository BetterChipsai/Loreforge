"""The startup sweep of a killed export's leftovers, called directly: what it removes, what it
leaves, what it logs, and that a missing tmp dir or one stubborn entry doesn't stop it."""
from __future__ import annotations

import logging
import os
from pathlib import Path

import pytest

from src.api import exports
from src.api.exports import TMP_PREFIX, sweep_leftovers


def _tree(path: Path) -> list[str]:
    return sorted(p.relative_to(path).as_posix() for p in path.rglob("*"))


def _messages(caplog, level: int) -> list[str]:
    return sorted(r.getMessage() for r in caplog.records
                  if r.name == exports.log.name and r.levelno == level)


def _leftovers(tmp: Path) -> None:
    (tmp / f"{TMP_PREFIX}aaa.zip").write_bytes(b"PK half a zip")
    (tmp / f"{TMP_PREFIX}bbb").mkdir()
    (tmp / f"{TMP_PREFIX}bbb" / "invented-book.json").write_text("[]")
    (tmp / f"{TMP_PREFIX}bbb" / "deeper").mkdir()
    (tmp / f"{TMP_PREFIX}bbb" / "deeper" / "x.json").write_text("{}")
    (tmp / f"{TMP_PREFIX}ccc").mkdir()                               # an empty work dir
    (tmp / f"x-{TMP_PREFIX}not-at-the-start.zip").write_bytes(b"PK")
    (tmp / "someone-else.zip").write_bytes(b"PK")
    (tmp / "other-tool").mkdir()
    (tmp / "other-tool" / f"{TMP_PREFIX}nested.zip").write_bytes(b"PK")   # not at the top


KEPT = ["other-tool", f"other-tool/{TMP_PREFIX}nested.zip", "someone-else.zip",
        f"x-{TMP_PREFIX}not-at-the-start.zip"]


def test_it_removes_what_carries_the_prefix_at_the_top_and_nothing_else(tmp_path, caplog):
    _leftovers(tmp_path)
    with caplog.at_level(logging.INFO):
        sweep_leftovers(tmp_path)
    assert _tree(tmp_path) == KEPT
    assert _messages(caplog, logging.INFO) == [
        f"removed a stale export leftover {TMP_PREFIX}{name}" for name in ("aaa.zip", "bbb",
                                                                           "ccc")]
    assert _messages(caplog, logging.WARNING) == []


def test_it_takes_a_path_given_as_text_and_is_quiet_when_nothing_is_left(tmp_path, caplog):
    _leftovers(tmp_path)
    sweep_leftovers(str(tmp_path))
    assert _tree(tmp_path) == KEPT
    caplog.clear()
    with caplog.at_level(logging.INFO):
        sweep_leftovers(tmp_path)                                    # a second start
    assert _tree(tmp_path) == KEPT and caplog.records == []


def test_a_missing_tmp_dir_is_not_an_error_and_is_not_created(tmp_path, caplog):
    missing = tmp_path / "never" / "made"
    with caplog.at_level(logging.INFO):
        sweep_leftovers(missing)
    assert not missing.exists() and not missing.parent.exists()
    assert caplog.records == []


def test_a_link_to_a_folder_is_unlinked_not_followed(tmp_path, caplog):
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "precious.txt").write_text("keep me")
    tmp = tmp_path / "tmp"
    tmp.mkdir()
    link = tmp / f"{TMP_PREFIX}link"
    try:
        os.symlink(outside, link, target_is_directory=True)
    except (OSError, NotImplementedError):                           # Windows without the right
        pytest.skip("symlinks need a privilege on this platform")
    with caplog.at_level(logging.INFO):
        sweep_leftovers(tmp)
    assert _tree(tmp) == [] and (outside / "precious.txt").read_text() == "keep me"
    assert _messages(caplog, logging.INFO) == [
        f"removed a stale export leftover {TMP_PREFIX}link"]


def test_one_entry_that_cannot_be_removed_is_a_warning_and_the_rest_still_goes(
        tmp_path, caplog, monkeypatch):
    _leftovers(tmp_path)
    stuck = f"{TMP_PREFIX}aaa.zip"
    real_unlink = Path.unlink

    def unlink(self, *args, **kwargs):
        if self.name == stuck:
            raise PermissionError(13, "read-only")
        return real_unlink(self, *args, **kwargs)

    monkeypatch.setattr(Path, "unlink", unlink)
    with caplog.at_level(logging.INFO):
        sweep_leftovers(tmp_path)
    assert _tree(tmp_path) == sorted([*KEPT, stuck])
    assert _messages(caplog, logging.INFO) == [
        f"removed a stale export leftover {TMP_PREFIX}{name}" for name in ("bbb", "ccc")]
    assert _messages(caplog, logging.WARNING) == [
        f"could not remove the stale export leftover {stuck}"]
    warning = next(r for r in caplog.records if r.levelno == logging.WARNING)
    assert warning.exc_info is not None                              # with its traceback
