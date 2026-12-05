"""Uploads, the parts the other upload tests leave unpinned: a body larger than the 1 MiB write
buffer (the flush inside the receive loop: what each write is handed, a full disk and a short
write there), and which error answers when several apply — for the preflight and for the PUT."""
from __future__ import annotations

import asyncio
import errno
import itertools
from collections import namedtuple

import pytest

from src.api import uploads as up
from src.api.jobs import JobQueue
from src.index import db
from tests._api import api_config, con_app, pdf_bytes, serve

Usage = namedtuple("Usage", "total used free")
MiB = 1024 * 1024
CHUNK = 64 * 1024


def _big_body(size: int) -> bytes:
    """A PDF header followed by bytes that differ from one MiB to the next (so a write that
    repeats, drops or reorders a buffer is seen)."""
    head = pdf_bytes()
    filler = b"".join(n.to_bytes(4, "big") for n in range((size - len(head)) // 4 + 1))
    return (head + filler)[:size]


def _chunks(data: bytes, size: int = CHUNK):
    for i in range(0, len(data), size):
        yield data[i:i + size]


def _parts(cfg) -> list[str]:
    inc = cfg.pdf_dir / up.INCOMING
    return sorted(p.name for p in inc.iterdir()) if inc.exists() else []


@pytest.fixture
def big(tmp_path):
    """The app with a 4 MiB upload limit."""
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)
    cfg.server.max_upload_mb = 4
    app = con_app(cfg, con, job_runner=lambda job: {"entities": 0})
    with serve(app, raise_server_exceptions=False) as client:
        yield app, client, cfg
    con.close()


def test_a_body_larger_than_the_write_buffer_arrives_byte_for_byte(big):
    app, client, cfg = big
    data = _big_body(int(2.5 * MiB) + 3)
    assert len(data) > 2 * up._WRITE_CHUNK and len(data) % up._WRITE_CHUNK
    r = client.put("/api/books/Big.pdf", content=_chunks(data),
                   headers={"Content-Length": str(len(data))})
    assert r.status_code == 202, r.text
    assert r.json()["files"] == ["Big.pdf"]
    assert (cfg.pdf_dir / "Big.pdf").read_bytes() == data
    assert _parts(cfg) == [] and app.state.rag.jobs._reserved == 0


class _Request:
    """What `Uploads.receive` uses of a request: the headers and the body stream (which ends,
    as Starlette's does, with an empty chunk)."""

    def __init__(self, chunks: list[bytes], length: int | None = None):
        self._chunks = chunks
        total = sum(len(c) for c in chunks)
        self.headers = {"content-length": str(total if length is None else length)}

    async def stream(self):
        for chunk in self._chunks:
            yield chunk
        yield b""


class _Recorder:
    """A part-file handle that notes what every write was handed, at the time of the call."""

    def __init__(self, log: list[bytes], path, mode="rb", *args, fail_at: int | None = None,
                 error: Exception | None = None, short_at: int | None = None, **kwargs):
        self._fh = open(path, mode, *args, **kwargs)    # closed by close()
        self._log, self._fail_at, self._error, self._short_at = log, fail_at, error, short_at

    def write(self, data):
        n = len(self._log)
        self._log.append(bytes(data))
        if n == self._fail_at:
            raise self._error
        return self._fh.write(data[:-1] if n == self._short_at else data)

    def flush(self):
        self._fh.flush()

    def fileno(self):
        return self._fh.fileno()

    def close(self):
        self._fh.close()


def _open_into(log: list[bytes], **writer):
    """The module's `open`, taking what `open` takes and handing out a recorder."""
    return lambda p, m="rb", *a, **kw: _Recorder(log, p, m, *a, **writer, **kw)


def _receive(tmp_path, monkeypatch, chunks: list[bytes], **writer):
    writes: list[bytes] = []
    monkeypatch.setattr(up, "open", _open_into(writes, **writer), raising=False)
    jobs = JobQueue(lambda job: {})
    uploads = up.Uploads(tmp_path / "pdfs", jobs, max_bytes=8 * MiB, margin=0)
    return uploads, jobs, writes, lambda name="Book.pdf": asyncio.run(
        uploads.receive(_Request(chunks), name))


@pytest.mark.parametrize("sizes", [
    [CHUNK] * 40 + [7],                    # 2.5 MiB in even chunks, a short tail
    [MiB - 1, 1, 1],                       # the buffer fills exactly, then one byte more
    [3 * MiB + 5],                         # one chunk larger than the buffer
    [5, MiB, 100, MiB - 105, MiB],         # uneven: flushes of different sizes
    [MiB],                                 # exactly one buffer, nothing left for the last write
    [100],                                 # smaller than the buffer: only the last write
])
def test_each_write_gets_the_bytes_buffered_since_the_last_one(tmp_path, monkeypatch, sizes):
    data = _big_body(sum(sizes))
    chunks, at = [], 0
    for size in sizes:
        chunks.append(data[at:at + size])
        at += size
    uploads, jobs, writes, run = _receive(tmp_path, monkeypatch, chunks)
    job = run()
    assert job["files"] == ["Book.pdf"] and job["status"] == "queued"
    # every byte once and in order; a write waits for a full buffer (only the last, the rest,
    # may be shorter) and never holds more than a buffer and the chunk that filled it
    assert b"".join(writes) == data
    assert all(len(w) >= up._WRITE_CHUNK for w in writes[:-1])
    assert all(len(w) < up._WRITE_CHUNK + max(sizes) for w in writes)
    assert (uploads.pdf_dir / "Book.pdf").read_bytes() == data
    assert list(uploads.incoming.iterdir()) == [] and jobs._reserved == 0


def test_a_full_disk_at_a_write_inside_the_loop_is_507(tmp_path, monkeypatch, caplog):
    data = _big_body(3 * MiB)
    full = OSError(errno.ENOSPC, "No space left on device")
    uploads, jobs, writes, run = _receive(tmp_path, monkeypatch, list(_chunks(data)),
                                          fail_at=1, error=full)
    with caplog.at_level("WARNING"), pytest.raises(up.ApiError) as err:
        run("Full.pdf")
    assert (err.value.status, err.value.code) == (507, "insufficient_storage")
    assert err.value.message == "There is not enough free disk space for this upload."
    assert [len(w) for w in writes] == [MiB, MiB]           # the second write failed
    assert "upload of Full.pdf: the disk filled up while writing it" in caplog.text
    assert not (uploads.pdf_dir / "Full.pdf").exists()
    assert list(uploads.incoming.iterdir()) == [] and jobs._reserved == 0 and jobs.queued() == 0


def test_another_write_error_inside_the_loop_is_not_a_507(tmp_path, monkeypatch):
    data = _big_body(3 * MiB)
    uploads, jobs, _writes, run = _receive(tmp_path, monkeypatch, list(_chunks(data)),
                                           fail_at=0, error=OSError(errno.EIO, "I/O error"))
    with pytest.raises(OSError) as err:
        run()
    assert err.value.errno == errno.EIO and not isinstance(err.value, up.ApiError)
    assert not (uploads.pdf_dir / "Book.pdf").exists()
    assert list(uploads.incoming.iterdir()) == [] and jobs._reserved == 0


def test_a_short_write_inside_the_loop_is_never_published(tmp_path, monkeypatch):
    data = _big_body(3 * MiB)
    uploads, jobs, writes, run = _receive(tmp_path, monkeypatch, list(_chunks(data)),
                                          short_at=1)
    with pytest.raises(OSError) as err:
        run()
    assert err.value.errno == errno.EIO
    assert str(err.value).endswith(f"the upload part holds {3 * MiB - 1} of the {3 * MiB} "
                                   "bytes received")
    assert b"".join(writes) == data                         # every byte was handed over
    assert not (uploads.pdf_dir / "Book.pdf").exists()
    assert list(uploads.incoming.iterdir()) == [] and jobs._reserved == 0


def test_over_http_a_full_disk_in_the_loop_is_507_and_a_short_write_500(big, monkeypatch):
    app, client, cfg = big
    data = _big_body(2 * MiB + 9)
    headers = {"Content-Length": str(len(data))}
    full = OSError(errno.ENOSPC, "No space left on device")
    monkeypatch.setattr(up, "open", _open_into([], fail_at=0, error=full), raising=False)
    r = client.put("/api/books/Full.pdf", content=_chunks(data), headers=headers)
    assert r.status_code == 507 and r.json() == {
        "error": "insufficient_storage",
        "message": "There is not enough free disk space for this upload."}
    monkeypatch.setattr(up, "open", _open_into([], short_at=0), raising=False)
    r = client.put("/api/books/Short.pdf", content=_chunks(data), headers=headers)
    assert r.status_code == 500 and r.json() == {
        "error": "internal", "message": "The service failed to handle the request."}
    assert [p.name for p in cfg.pdf_dir.iterdir()] == [up.INCOMING] and _parts(cfg) == []
    assert app.state.rag.jobs._reserved == 0 and app.state.rag.jobs.queued() == 0


# --- which error answers --------------------------------------------------------------------
# The contract's order: the name, (the size being positive | Content-Length), the size limit,
# the name being taken, the queue, the disk. Every combination of problems is tried.
NAME = (400, "invalid", "The file name must end in .pdf.")
POSITIVE = (400, "invalid", "size must be a positive number of bytes.")
LENGTH = (400, "invalid", "Content-Length is malformed.")
TOO_LARGE = (413, "too_large", "The upload exceeds the limit of 1 MiB.")
EXISTS = (409, "exists", "A book with that file name is already in the library.")
BUSY = (429, "busy", "The ingest queue is full. Try again later.")
DISK = (507, "insufficient_storage", "There is not enough free disk space for this upload.")
OK_SIZE = 4000

_COMBINATIONS = list(itertools.product([False, True], repeat=4))


@pytest.fixture
def small(tmp_path):
    """The app with a 1 MiB limit, an indexed book `Taken.pdf` (and `taken.txt`) in the
    library."""
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)
    cfg.server.max_upload_mb = 1
    cfg.pdf_dir.mkdir(parents=True)
    (cfg.pdf_dir / "Taken.pdf").write_bytes(b"%PDF-first")
    (cfg.pdf_dir / "taken.txt").write_bytes(b"notes")
    db.record_file(con, "Taken.pdf", "c" * 64, "pymupdf", 0, "now")   # no recovery job for it
    con.commit()
    app = con_app(cfg, con, job_runner=lambda job: {"entities": 0})
    with serve(app) as client:
        yield app, client, cfg
    con.close()


def _arrange(app, queue_full: bool, disk_full: bool) -> list:
    rag = app.state.rag
    free = up.MARGIN + (OK_SIZE - 1 if disk_full else 64 * MiB)
    rag.uploads._disk_usage = lambda path: Usage(0, 0, free)
    return [rag.jobs.reserve() for _ in range(rag.jobs.max_queued)] if queue_full else []


def _error(r) -> tuple:
    body = r.json()
    assert set(body) == {"error", "message"}, body
    return r.status_code, body["error"], body["message"]


def _snapshot(cfg) -> dict:
    return {p.name: (p.read_bytes() if p.is_file() else None) for p in cfg.pdf_dir.iterdir()}


@pytest.mark.parametrize("size", ["zero", "ok", "too large"])
@pytest.mark.parametrize("bad_name,taken,queue_full,disk_full", _COMBINATIONS)
def test_which_error_answers_a_preflight(small, size, bad_name, taken, queue_full, disk_full):
    app, client, cfg = small
    held = _arrange(app, queue_full, disk_full)
    # a bad name can also be a taken one: `taken.txt` exists, and is refused for its name
    name = {(False, False): "Free.pdf", (False, True): "TAKEN.pdf", (True, False): "free.txt",
            (True, True): "Taken.txt"}[bad_name, taken]
    nbytes = {"zero": 0, "ok": OK_SIZE, "too large": MiB + 1}[size]
    expected = (NAME if bad_name else POSITIVE if size == "zero"
                else TOO_LARGE if size == "too large" else EXISTS if taken
                else BUSY if queue_full else DISK if disk_full else None)
    before = _snapshot(cfg)
    r = client.post("/api/books/preflight", json={"name": name, "size": nbytes})
    if expected is None:
        assert r.status_code == 204 and r.content == b""
    else:
        assert _error(r) == expected
    assert _snapshot(cfg) == before
    assert app.state.rag.jobs._reserved == len(held)        # no slot taken or lost
    for res in held:
        app.state.rag.jobs.release(res)


@pytest.mark.parametrize("length", ["malformed", "ok", "too large"])
@pytest.mark.parametrize("bad_name,taken,queue_full,disk_full", _COMBINATIONS)
def test_which_error_answers_an_upload(small, length, bad_name, taken, queue_full, disk_full):
    app, client, cfg = small
    held = _arrange(app, queue_full, disk_full)
    name = {(False, False): "Free.pdf", (False, True): "TAKEN.pdf", (True, False): "free.txt",
            (True, True): "Taken.txt"}[bad_name, taken]
    body = (pdf_bytes() + b"\n" * OK_SIZE)[:OK_SIZE]
    declared = {"malformed": "4e3", "ok": str(OK_SIZE), "too large": str(MiB + 1)}[length]
    expected = (NAME if bad_name else LENGTH if length == "malformed"
                else TOO_LARGE if length == "too large" else EXISTS if taken
                else BUSY if queue_full else DISK if disk_full else None)
    before = _snapshot(cfg)
    r = client.put(f"/api/books/{name}", content=iter([body]),
                   headers={"Content-Length": declared})
    if expected is None:
        assert r.status_code == 202, r.text
        assert (cfg.pdf_dir / name).read_bytes() == body
    else:
        assert _error(r) == expected
        assert _snapshot(cfg) == before
    assert _parts(cfg) == []
    assert app.state.rag.jobs._reserved == len(held)
    for res in held:
        app.state.rag.jobs.release(res)


def test_the_name_is_checked_before_anything_else_also_without_a_content_length(small):
    _app, client, _cfg = small
    r = client.put("/api/books/notes.txt", content=iter([b"%PDF-1.4"]))        # chunked
    assert _error(r) == NAME
    r = client.put("/api/books/Free.pdf", content=iter([b"%PDF-1.4"]))
    assert _error(r) == (400, "invalid", "Content-Length is required.")


@pytest.mark.parametrize("name,sentence", [
    ("", "The file name must be 1–180 characters long."),
    ("x" * 177 + ".pdf", "The file name must be 1–180 characters long."),
    ("ü" * 130 + ".pdf", "The file name is too long for the file system."),
    ("notes.txt", "The file name must end in .pdf."),
    ("a:b.pdf", 'The file name contains a forbidden character (/ \\ < > : " | ? * or a control '
                "character)."),
    ("tab\t.pdf", 'The file name contains a forbidden character (/ \\ < > : " | ? * or a '
                  "control character)."),
    (".hidden.pdf", "The file name must not start with a dot or a space."),
    ("trail .pdf", "The file name must not end in a space or a dot before .pdf."),
    ("a..b.pdf", "The file name must not contain '..'."),
    ("con.tar.pdf", "The file name is a reserved device name on Windows."),
])
def test_a_bad_name_is_refused_with_its_own_sentence(small, name, sentence):
    app, client, _cfg = small
    uploads = app.state.rag.uploads
    assert up.name_problem(name) == sentence
    for call in (lambda: uploads.preflight(name, OK_SIZE),
                 lambda: asyncio.run(uploads.receive(_Request([b"%PDF-1.4"]), name))):
        with pytest.raises(up.ApiError) as err:
            call()
        assert (err.value.status, err.value.code, err.value.message) == (400, "invalid",
                                                                         sentence)
    r = client.post("/api/books/preflight", json={"name": name, "size": OK_SIZE})
    assert _error(r) == (400, "invalid", sentence)
    assert app.state.rag.jobs._reserved == 0
