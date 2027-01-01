import sys
import time

import pytest
from starlette.testclient import TestClient

from src.app import make_app
from src.jobs import Jobs
from src.store import Store

TOKEN = "t" * 40
WORKER = [sys.executable, "-m", "tests.fake_worker"]


class Client(TestClient):
    def until(self, name: str, *states: str) -> dict:
        """Waits for a transcript to get into one of these states."""
        for _ in range(400):
            transcript = self.get(f"/api/recordings/{name}/transcript").json()
            if transcript["status"] in states:
                return transcript
            time.sleep(0.02)
        raise AssertionError(f"still {transcript}")


@pytest.fixture()
def root(tmp_path, monkeypatch):
    monkeypatch.setenv("MODULE_TOKEN", TOKEN)
    monkeypatch.setenv("FAKE_LOG", str(tmp_path / "log"))
    return tmp_path / "recordings"


@pytest.fixture()
def connect(root):
    """Starts the service on the same folder, as often as asked."""
    open_clients = []

    def start(**options) -> Client:
        store = Store(root)
        app = make_app(store, Jobs(store, WORKER), TOKEN, **{"ready": lambda: True, **options})
        client = Client(
            app, headers={"Authorization": f"Bearer {TOKEN}"}, raise_server_exceptions=False
        )
        client.__enter__()
        open_clients.append(client)
        return client

    def stop(client):
        open_clients.remove(client)
        client.__exit__(None, None, None)

    start.stop = stop
    yield start
    for client in list(open_clients):
        stop(client)


@pytest.fixture()
def client(connect):
    return connect()
