"""The queue of transcriptions, and the worker that does them one after the other."""

import asyncio
import contextlib
import json
import logging
import os
import sys
import time
from asyncio.subprocess import PIPE, Process

from src.store import Store

WORKER = [sys.executable, "-m", "src.worker"]
# Without an answer for this long, the worker hangs. One step on a slow processor takes a minute
# or two, and so does loading the model from a slow disk.
PATIENCE_SECONDS = 20 * 60
# The longest answer: the lines of one step.
LONGEST_ANSWER = 4 * 1024 * 1024

log = logging.getLogger(__name__)


class Jobs:
    def __init__(self, store: Store, worker: list[str] = WORKER):
        self.store = store
        self.command = worker
        self.queue: list[str] = []
        self.running: str | None = None
        self.device: str | None = None
        self._process: Process | None = None
        self._changed = asyncio.Condition()
        self._one_at_a_time = asyncio.Lock()

    async def start(self, name: str, language: str) -> dict:
        """Queues a recording, from its beginning."""
        async with self._one_at_a_time:
            await self._stop(name)
            transcript = {
                "status": "queued",
                "language": language,
                "position_ms": 0,
                "error": None,
                "lines": [],
                "asked_at": time.time_ns(),
            }
            self.store.save_transcript(name, transcript)
            self.queue.append(name)
            await self._tell()
            return transcript

    async def stop(self, name: str) -> None:
        """Stops a recording's transcription, and returns once it has stopped."""
        async with self._one_at_a_time:
            await self._stop(name)

    async def _stop(self, name: str) -> None:
        if name in self.queue:
            self.queue.remove(name)
        if self.running == name:
            self.running = None
            if self._process is not None and self._process.returncode is None:
                # `_transcribe` notices, and clears up.
                self._process.kill()

    async def run(self) -> None:
        """Works until it is cancelled. What was going on before a restart goes on."""
        try:
            self.device = await self._look()
            waiting = []
            for recording in self.store.recordings():
                transcript = self.store.transcript(recording["id"])
                if transcript and transcript["status"] in ("queued", "running"):
                    waiting.append((transcript["asked_at"], recording["id"]))
            known = set(self.queue)
            self.queue[:0] = [name for _, name in sorted(waiting) if name not in known]
            while True:
                if not self.queue:
                    await self._dismiss()
                    async with self._changed:
                        await self._changed.wait_for(lambda: self.queue)
                name = self.queue.pop(0)
                self.running = name
                try:
                    await self._transcribe(name)
                except Exception:
                    log.exception("A transcription failed.")
                    await self._kill()
                    self._fail(name, "internal")
                self.running = None
        finally:
            await self._kill()

    async def _transcribe(self, name: str) -> None:
        transcript = self.store.transcript(name)
        if transcript is None:
            return
        transcript["status"] = "running"
        self.store.save_transcript(name, transcript)
        worker = await self._worker()
        if self.running != name:
            return await self._kill()
        job = {
            "path": str(self.store.audio(name)),
            "language": transcript["language"],
            "position_ms": transcript["position_ms"],
        }
        with contextlib.suppress(ConnectionError):
            worker.stdin.write(json.dumps(job).encode() + b"\n")
            await worker.stdin.drain()
        while True:
            line = await asyncio.wait_for(worker.stdout.readline(), PATIENCE_SECONDS)
            if self.running != name:
                # A worker that still answers would be taken to answer the next job.
                return await self._kill()
            if not line:
                log.warning("The worker ended in the middle of a transcription.")
                await self._kill()
                return self._fail(name, "internal")
            answer = json.loads(line)
            if "error" in answer:
                return self._fail(name, answer["error"])
            if "done" in answer:
                transcript |= {"status": "done", "position_ms": answer["done"]}
                return self.store.save_transcript(name, transcript)
            transcript["position_ms"] = answer["position_ms"]
            transcript["lines"] += answer["lines"]
            self.store.save_transcript(name, transcript)

    def _fail(self, name: str, error: str) -> None:
        transcript = self.store.transcript(name)
        if self.running == name and transcript is not None:
            self.store.save_transcript(
                name, transcript | {"status": "failed", "error": error, "lines": []}
            )

    async def _look(self) -> str | None:
        """What the worker will run on. Only PyTorch can tell, and that takes its time."""
        process = await asyncio.create_subprocess_exec(
            *self.command, "device", stdin=PIPE, stdout=PIPE, env=_environment()
        )
        try:
            answer, _ = await asyncio.wait_for(process.communicate(), PATIENCE_SECONDS)
            return json.loads(answer)["device"]
        except (TimeoutError, ValueError, KeyError):
            log.warning("The worker doesn't say what it runs on.")
            return None
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()

    async def _worker(self) -> Process:
        """The worker that runs, or a new one."""
        if self._process is None or self._process.returncode is not None:
            self._process = await asyncio.create_subprocess_exec(
                *self.command, stdin=PIPE, stdout=PIPE, limit=LONGEST_ANSWER, env=_environment()
            )
        return self._process

    async def _dismiss(self) -> None:
        """Lets the worker end, which frees the GPU."""
        if self._process is not None:
            try:
                # Its input ends, and so does it.
                await asyncio.wait_for(self._process.communicate(), 10)
            except TimeoutError:
                pass
            await self._kill()

    async def _kill(self) -> None:
        process, self._process = self._process, None
        if process is None:
            return
        if process.returncode is None:
            process.kill()
        await process.communicate()

    async def _tell(self) -> None:
        async with self._changed:
            self._changed.notify_all()


def _environment() -> dict[str, str]:
    """The worker has no use for the token."""
    return {name: value for name, value in os.environ.items() if name != "MODULE_TOKEN"}
