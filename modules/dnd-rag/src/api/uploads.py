"""Book uploads: `POST /api/books/preflight` and the streaming `PUT /api/books/{name}`.

Checks, in this order (preflight runs the same ones, minus the body):
  1. the file name (400 `invalid`: the contract's rules — `name_problem` — plus at most 255
     UTF-8 bytes, the Linux file-name limit)
  2. Content-Length present and well-formed (400 `invalid`; PUT only)
  3. the size against RAG_MAX_UPLOAD_MB (413 `too_large`)
  4. no book of that name, case-insensitively (409 `exists`)
  5. room in the ingest queue — the slot is reserved now, before any byte is read (429 `busy`)
  6. free disk space >= size + 2 GiB (507 `insufficient_storage`)
Then the body streams to `<pdf dir>/.incoming/<uuid>.part` (created exclusively, never held in
memory), and is refused when it doesn't start with `%PDF-` (400), runs past its Content-Length
or the limit (413) or ends short of it (400); a full disk while writing is 507. It is fsynced,
checked to hold every received byte, and published under its name without ever overwriting a
file — a hard link, then the part is unlinked; where hard links are unsupported, a
check-then-rename under a process-wide lock — and its ingest job is queued. Every failure
removes the part file and gives the queue slot back; a client that drops mid-upload is one
warning line, not an error. Ingest discovery skips dot-folders, so `.incoming/` is never
indexed.
"""
from __future__ import annotations

import errno
import os
import shutil
import threading
import unicodedata
import uuid
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

from starlette.concurrency import run_in_threadpool
from starlette.requests import ClientDisconnect, Request

from src.api.errors import ApiError, invalid
from src.api.jobs import JobQueue, QueueFull, Reservation
from src.logging_setup import get_logger

log = get_logger(__name__)

MAX_NAME = 180
MAX_NAME_BYTES = 255                   # a file name's limit on Linux file systems (UTF-8 bytes)
MARGIN = 2 * 1024 ** 3                 # free space kept beyond the upload itself
# errors meaning "this file system has no hard links" (anything else is a real failure)
_NO_LINKS = frozenset({errno.EPERM, errno.ENOTSUP, errno.EOPNOTSUPP, errno.EXDEV, errno.EMLINK,
                       errno.ENOSYS, errno.EINVAL})
MAGIC = b"%PDF-"
INCOMING = ".incoming"
_FORBIDDEN = frozenset('/\\\x00<>:"|?*')
_RESERVED = frozenset({"con", "prn", "aux", "nul", *(f"com{i}" for i in range(1, 10)),
                       *(f"lpt{i}" for i in range(1, 10))})
_WRITE_CHUNK = 1024 * 1024             # buffer this much before each (threaded) write
_PUBLISH_LOCK = threading.Lock()       # the existence check + publish of every upload
_DISK_FULL = frozenset({errno.ENOSPC, getattr(errno, "EDQUOT", errno.ENOSPC)})


def _disk_full() -> ApiError:
    return ApiError(507, "insufficient_storage",
                    "There is not enough free disk space for this upload.")


@contextmanager
def _disk_full_is_507(name: str) -> Iterator[None]:
    """A full disk (or quota) while writing the part file is the contract's 507."""
    try:
        yield
    except OSError as exc:
        if exc.errno not in _DISK_FULL:
            raise
        log.warning("upload of %s: the disk filled up while writing it", name)
        raise _disk_full() from None


def _quietly(step: Callable[[], object], what: str, *args) -> None:
    """Run one cleanup step; an OSError is logged, so the steps after it still run."""
    try:
        step()
    except OSError:
        log.warning("could not " + what, *args, exc_info=True)


def name_problem(name: str) -> str | None:
    """Why `name` can't be a book's file name, or None if it can (contract: "File names")."""
    if not 1 <= len(name) <= MAX_NAME:
        return f"The file name must be 1–{MAX_NAME} characters long."
    if len(name.encode("utf-8", "surrogatepass")) > MAX_NAME_BYTES:
        return "The file name is too long for the file system."
    if not name.lower().endswith(".pdf"):
        return "The file name must end in .pdf."
    if any(c in _FORBIDDEN or unicodedata.category(c) == "Cc" for c in name):
        return 'The file name contains a forbidden character (/ \\ < > : " | ? * or a ' \
               "control character)."
    if name[0] in ". ":
        return "The file name must not start with a dot or a space."
    stem = name[:-4]
    if not stem or stem[-1] in ". ":
        return "The file name must not end in a space or a dot before .pdf."
    if ".." in name:
        return "The file name must not contain '..'."
    if name.split(".", 1)[0].rstrip(" ").lower() in _RESERVED:
        return "The file name is a reserved device name on Windows."
    return None


def check_name(name: str) -> None:
    if problem := name_problem(name):
        raise invalid(problem)


def _fsync_dir(path: Path) -> None:
    if os.name == "nt":                # Windows can't open a directory for fsync
        return
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


class Uploads:
    def __init__(self, pdf_dir: Path, jobs: JobQueue, max_bytes: int, margin: int = MARGIN,
                 disk_usage: Callable = shutil.disk_usage):
        self.pdf_dir, self.jobs, self.max_bytes, self.margin = Path(pdf_dir), jobs, \
            max_bytes, margin
        self._disk_usage = disk_usage

    @property
    def incoming(self) -> Path:
        return self.pdf_dir / INCOMING

    def prepare(self) -> None:
        """Create the folders and drop part files a crash left behind (at startup no upload
        can be in flight)."""
        self.incoming.mkdir(parents=True, exist_ok=True)
        for part in self.incoming.glob("*.part"):
            try:
                part.unlink()
                log.info("removed a stale upload part %s", part.name)
            except OSError:
                log.warning("could not remove the stale upload part %s", part.name)

    def _exists(self, name: str) -> bool:
        folded = name.casefold()
        try:
            return any(p.name.casefold() == folded for p in self.pdf_dir.iterdir())
        except FileNotFoundError:
            return False

    def check(self, name: str, size: int) -> Reservation:
        """Checks 3–6 (the caller has checked the name); returns the queue reservation, which
        the caller must submit or release."""
        if size > self.max_bytes:
            raise ApiError(413, "too_large", f"The upload exceeds the limit of "
                                             f"{self.max_bytes // (1024 * 1024)} MiB.")
        if self._exists(name):
            raise ApiError(409, "exists", "A book with that file name is already in the "
                                          "library.")
        try:
            res = self.jobs.reserve()
        except QueueFull:
            raise ApiError(429, "busy", "The ingest queue is full. Try again later.") from None
        try:
            self.pdf_dir.mkdir(parents=True, exist_ok=True)
            if self._disk_usage(self.pdf_dir).free < size + self.margin:
                raise _disk_full()
        except BaseException:
            self.jobs.release(res)
            raise
        return res

    def preflight(self, name: str, size: int) -> None:
        check_name(name)
        if size < 1:
            raise invalid("size must be a positive number of bytes.")
        self.jobs.release(self.check(name, size))

    async def receive(self, request: Request, name: str) -> dict:
        """Stream the request body into the library as `name`, then queue its ingest. Returns
        the job, as queued."""
        check_name(name)
        raw = request.headers.get("content-length")
        if raw is None:
            raise invalid("Content-Length is required.")
        raw = raw.strip()
        if not raw or any(c not in "0123456789" for c in raw):
            raise invalid("Content-Length is malformed.")
        length = int(raw)
        res = self.check(name, length)
        part: Path | None = None
        fh = None
        received = 0
        try:
            self.incoming.mkdir(parents=True, exist_ok=True)
            part = self.incoming / f"{uuid.uuid4().hex}.part"
            # exclusive; buffered, so a write() writes all of its bytes or raises
            fh = await run_in_threadpool(open, part, "xb")
            head, buf = b"", bytearray()
            try:
                async for chunk in request.stream():
                    if not chunk:
                        continue
                    received += len(chunk)
                    if received > length or received > self.max_bytes:
                        raise ApiError(413, "too_large",
                                       "The body is longer than its Content-Length or the limit.")
                    if len(head) < len(MAGIC):
                        head = (head + chunk)[:len(MAGIC)]
                        if not MAGIC.startswith(head):
                            raise invalid("The file is not a PDF.")
                    buf += chunk
                    if len(buf) >= _WRITE_CHUNK:
                        # handed over without a copy: the write is awaited before the
                        # buffer is cleared, and nothing else holds it meanwhile
                        with _disk_full_is_507(name):
                            await run_in_threadpool(fh.write, buf)
                        buf.clear()
            except ClientDisconnect:
                log.warning("upload of %s aborted by the client after %d of %d bytes", name,
                            received, length)
                raise invalid("The upload was interrupted.") from None
            if buf:
                with _disk_full_is_507(name):
                    await run_in_threadpool(fh.write, buf)
            if received < length:
                raise invalid("The body is shorter than its Content-Length.")
            if head != MAGIC:
                raise invalid("The file is not a PDF.")
            with _disk_full_is_507(name):
                await run_in_threadpool(self._seal, fh, received)
            fh = None
            dest = await run_in_threadpool(self._publish, part, name)
            job = self.jobs.submit(res, [name], path=dest)
            res = None
            log.info("upload %s published (%d bytes); ingest job %s queued", name, received,
                     job["id"])
            return job
        finally:
            try:
                if fh is not None:
                    _quietly(fh.close, "close the upload part of %s", name)
                if part is not None:
                    _quietly(lambda: part.unlink(missing_ok=True),
                             "remove the upload part %s (startup removes it)", part.name)
            finally:
                if res is not None:
                    self.jobs.release(res)

    @staticmethod
    def _seal(fh, expected: int) -> None:
        """Flush and fsync the part file, check it holds every received byte, close it."""
        fh.flush()
        os.fsync(fh.fileno())
        size = os.fstat(fh.fileno()).st_size
        if size != expected:
            raise OSError(errno.EIO, f"the upload part holds {size} of the {expected} bytes "
                                     "received")
        fh.close()

    def _publish(self, part: Path, name: str) -> Path:
        """Give the part file its name without overwriting anything (see the module doc)."""
        dest = self.pdf_dir / name
        with _PUBLISH_LOCK:
            if self._exists(name):
                raise ApiError(409, "exists", "A book with that file name is already in the "
                                              "library.")
            try:
                os.link(part, dest)
            except FileExistsError:
                raise ApiError(409, "exists", "A book with that file name is already in the "
                                              "library.") from None
            except (OSError, NotImplementedError, AttributeError) as exc:
                if isinstance(exc, OSError) and exc.errno not in _NO_LINKS:
                    raise
                # no hard links on this file system: rename, guarded by the check above and
                # the lock (on POSIX a rename would replace an existing file)
                log.info("hard link unsupported here (%s); publishing by rename", exc)
                if dest.exists():
                    raise ApiError(409, "exists", "A book with that file name is already in "
                                                  "the library.") from None
                os.rename(part, dest)
            else:
                # the book is published: from here on nothing may fail the upload, or it would
                # stay in the library without its job
                _quietly(part.unlink, "remove the upload part %s after publishing it (startup "
                                      "removes it)", part.name)
        _quietly(lambda: _fsync_dir(self.pdf_dir), "fsync the library folder after publishing "
                                                    "%s", name)
        return dest
