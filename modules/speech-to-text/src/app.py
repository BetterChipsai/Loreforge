"""The service's web interface, as `contract/README.md` describes it."""

import asyncio
import contextlib
import hmac
import json
import logging
import re
import shutil
import sys
import time
from collections.abc import AsyncIterator, Callable
from pathlib import Path

from starlette.applications import Starlette
from starlette.concurrency import run_in_threadpool
from starlette.exceptions import HTTPException
from starlette.requests import ClientDisconnect, Request
from starlette.responses import FileResponse, JSONResponse, Response
from starlette.routing import Route
from starlette.types import ASGIApp, Message, Receive, Scope, Send

from src.audio import HEAD_BYTES, Unreadable, sniff
from src.config import LANGUAGES, MAX_UPLOAD_BYTES
from src.fetch import model_folder
from src.jobs import Jobs
from src.store import AUDIO, Store

CONTRACT = "1"
SHORTEST_TOKEN = 32
# Stays free when a recording is stored.
RESERVE_BYTES = 2 * 1024**3
PROBE_SECONDS = 120
# Written to the disk at once.
PIECE_BYTES = 1024 * 1024
_ID = re.compile(r"[0-9a-f]{32}")

log = logging.getLogger(__name__)


class Refused(Exception):
    def __init__(self, status: int, code: str, message: str):
        self.status, self.code, self.message = status, code, message


def _error(status: int, code: str, message: str, headers: dict | None = None) -> JSONResponse:
    return JSONResponse({"error": code, "message": message}, status, headers)


NOT_FOUND = Refused(404, "not_found", "This recording doesn't exist.")
NOT_AUDIO = Refused(400, "not_audio", "This file isn't a recording that can be read.")


class Service:
    def __init__(self, store: Store, jobs: Jobs, max_upload_bytes: int, ready: Callable[[], bool]):
        self.store, self.jobs = store, jobs
        self.max_upload_bytes, self.ready = max_upload_bytes, ready
        self.uploading: set[str] = set()

    async def health(self, request: Request) -> Response:
        return JSONResponse({"status": "ok"})

    async def status(self, request: Request) -> Response:
        return JSONResponse(
            {
                "ready": self.ready(),
                "device": self.jobs.device,
                "languages": LANGUAGES,
                "max_upload_bytes": self.max_upload_bytes,
                "running": self.jobs.running,
                "queued": len(self.jobs.queue),
            }
        )

    async def recordings(self, request: Request) -> Response:
        return JSONResponse({"recordings": await run_in_threadpool(self.store.recordings)})

    async def upload(self, request: Request) -> Response:
        name = _id(request)
        size = self._size(request)
        if name in self.uploading or self.store.recording(name):
            raise Refused(409, "exists", "A recording with this id is there already.")
        if shutil.disk_usage(self.store.root).free < size + RESERVE_BYTES:
            raise _full()
        self.uploading.add(name)
        folder = self.store.new_folder()
        try:
            await _receive(request, folder / AUDIO, size)
            recording = {"id": name, "size": size, **await _probe(folder / AUDIO)}
            recording["received_at"] = time.time_ns() // 1_000_000
            await run_in_threadpool(self.store.add, recording, folder)
        except OSError as error:
            log.exception("The recording couldn't be stored.")
            raise _full() from error
        finally:
            self.uploading.discard(name)
            await run_in_threadpool(shutil.rmtree, folder, ignore_errors=True)
        return JSONResponse(recording, 201)

    def _size(self, request: Request) -> int:
        size = request.headers.get("content-length")
        if size is None:
            raise Refused(411, "length_required", "The upload doesn't say how long it is.")
        if not re.fullmatch(r"[0-9]{1,18}", size):
            raise Refused(400, "invalid", "The upload's length isn't a number.")
        if int(size) > self.max_upload_bytes:
            raise Refused(413, "too_large", "The recording is larger than this service takes.")
        return int(size)

    async def audio(self, request: Request) -> Response:
        recording = self._known(_id(request))
        return FileResponse(self.store.audio(recording["id"]), media_type=recording["media_type"])

    async def delete(self, request: Request) -> Response:
        name = _id(request)
        await self.jobs.stop(name)
        await run_in_threadpool(self.store.delete, name)
        return Response(status_code=204)

    async def transcribe(self, request: Request) -> Response:
        name = self._known(_id(request))["id"]
        try:
            language = json.loads(await request.body())["language"]
        except (ValueError, KeyError, TypeError):
            language = None
        if language not in LANGUAGES:
            raise Refused(400, "invalid", "The language must be one of those in the status.")
        return JSONResponse(_shown(await self.jobs.start(name, language)), 202)

    async def transcript(self, request: Request) -> Response:
        transcript = self.store.transcript(_id(request))
        if transcript is None:
            raise Refused(404, "not_found", "This recording has no transcript.")
        return JSONResponse(_shown(transcript))

    async def delete_transcript(self, request: Request) -> Response:
        name = _id(request)
        await self.jobs.stop(name)
        self.store.delete_transcript(name)
        return Response(status_code=204)

    def _known(self, name: str) -> dict:
        recording = self.store.recording(name)
        if recording is None:
            raise NOT_FOUND
        return recording


def _id(request: Request) -> str:
    name = request.path_params["id"]
    if not _ID.fullmatch(name):
        raise Refused(400, "invalid", "A recording's id is 32 lowercase hexadecimal digits.")
    return name


def _full() -> Refused:
    return Refused(507, "insufficient_storage", "There is too little free disk space.")


def _shown(transcript: dict) -> dict:
    done = transcript["status"] == "done"
    shown = {key: transcript[key] for key in ("status", "language", "position_ms", "error")}
    return shown | {"lines": transcript["lines"] if done else []}


async def _receive(request: Request, path: Path, size: int) -> None:
    """Writes the body to `path`. What can't be a recording is refused at its first bytes."""
    waiting, written, checked = bytearray(), 0, False
    with path.open("wb") as file:
        try:
            async for piece in request.stream():
                waiting += piece
                if not checked and len(waiting) >= min(HEAD_BYTES, size):
                    _check(waiting)
                    checked = True
                if len(waiting) >= PIECE_BYTES:
                    written += await run_in_threadpool(file.write, waiting)
                    waiting = bytearray()
        except ClientDisconnect as error:
            raise Refused(400, "invalid", "The upload broke off.") from error
        written += await run_in_threadpool(file.write, waiting)
    if written != size:
        raise Refused(400, "invalid", "The upload isn't as long as it said.")
    if not checked:
        raise NOT_AUDIO


def _check(head: bytearray) -> None:
    try:
        sniff(bytes(head[:HEAD_BYTES]))
    except Unreadable as error:
        raise NOT_AUDIO from error


async def _probe(path: Path) -> dict:
    process = await asyncio.create_subprocess_exec(
        sys.executable, "-m", "src.audio", str(path), stdout=asyncio.subprocess.PIPE
    )
    try:
        answer, _ = await asyncio.wait_for(process.communicate(), PROBE_SECONDS)
    except TimeoutError as error:
        raise NOT_AUDIO from error
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    if process.returncode != 0:
        raise NOT_AUDIO
    return json.loads(answer)


class Guard:
    """Checks the token before anything else, and puts the contract's version on every answer."""

    def __init__(self, app: ASGIApp, token: str):
        self.app = app
        self.expected = f"Bearer {token}".encode()

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] != "http":
            return await self.app(scope, receive, send)

        async def versioned(message: Message) -> None:
            if message["type"] == "http.response.start":
                version = (b"x-speech-contract", CONTRACT.encode())
                message["headers"] = [*message.get("headers", []), version]
            await send(message)

        given = dict(scope["headers"]).get(b"authorization", b"")
        if scope["path"] == "/health" or hmac.compare_digest(given, self.expected):
            return await self.app(scope, receive, versioned)
        refusal = _error(
            401, "unauthorized", "The token is missing or wrong.", {"WWW-Authenticate": "Bearer"}
        )
        await refusal(scope, receive, versioned)


async def _refused(request: Request, error: Refused) -> Response:
    return _error(error.status, error.code, error.message)


async def _http(request: Request, error: HTTPException) -> Response:
    if error.status_code == 405:
        return _error(
            405, "method_not_allowed", "This path doesn't take this method.", error.headers
        )
    return _error(404, "not_found", "This path doesn't exist.")


async def _internal(request: Request, error: Exception) -> Response:
    return _error(500, "internal", "Something went wrong.")


def make_app(
    store: Store,
    jobs: Jobs,
    token: str,
    max_upload_bytes: int = MAX_UPLOAD_BYTES,
    ready: Callable[[], bool] = lambda: model_folder().is_dir(),
) -> ASGIApp:
    if len(token) < SHORTEST_TOKEN:
        raise SystemExit(f"MODULE_TOKEN must have at least {SHORTEST_TOKEN} characters.")
    service = Service(store, jobs, max_upload_bytes, ready)

    @contextlib.asynccontextmanager
    async def lifespan(app: Starlette) -> AsyncIterator[None]:
        working = asyncio.create_task(jobs.run())
        yield
        working.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await working

    recording = "/api/recordings/{id}"
    routes = [
        Route("/health", service.health),
        Route("/api/status", service.status),
        Route("/api/recordings", service.recordings),
        Route(recording, service.upload, methods=["PUT"]),
        Route(recording, service.delete, methods=["DELETE"]),
        Route(f"{recording}/audio", service.audio),
        Route(f"{recording}/transcript", service.transcript),
        Route(f"{recording}/transcript", service.transcribe, methods=["PUT"]),
        Route(f"{recording}/transcript", service.delete_transcript, methods=["DELETE"]),
    ]
    handlers = {Refused: _refused, HTTPException: _http, Exception: _internal}
    return Guard(Starlette(routes=routes, exception_handlers=handlers, lifespan=lifespan), token)
