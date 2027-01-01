"""What the image leaves out, and what an install downloads."""

import hashlib
import os
import subprocess
import tomllib
from pathlib import Path

import huggingface_hub
import pytest

from src import fetch, gpu_packages

LOCK = """
[[package]]
name = "torch"
version = "{version}"
wheels = [
    {{ url = "https://example.com/torch-x86_64.whl", hash = "sha256:aa" }},
    {{ url = "https://example.com/torch-aarch64.whl", hash = "sha256:bb" }},
]

[[package]]
name = "numpy"
version = "1"
wheels = [{{ url = "https://example.com/numpy.whl", hash = "sha256:cc" }}]

[[package]]
name = "nvidia-cublas"
version = "3"
wheels = [{{ url = "https://example.com/cublas.whl", hash = "sha256:dd" }}]
"""


@pytest.fixture()
def lock(tmp_path):
    path = tmp_path / "uv.lock"
    path.write_text(LOCK.format(version="2"))
    return path


@pytest.fixture()
def uv(monkeypatch):
    """A `uv` that installs nothing but an empty `torch`, and the commands it got."""
    commands = []

    def run(command, check):
        assert check
        commands.append(command)
        target = Path(command[command.index("--target") + 1])
        target.mkdir()
        (target / "torch.py").touch()
        Path(command[command.index("--cache-dir") + 1]).mkdir(exist_ok=True)

    monkeypatch.setattr(gpu_packages.subprocess, "run", run)
    monkeypatch.setattr(gpu_packages, "available", lambda: False)
    monkeypatch.setattr(gpu_packages.site, "addsitedir", lambda path: None)
    return commands


def test_everything_pytorch_needs_for_the_gpu_stays_out_of_the_image():
    with gpu_packages.LOCK.open("rb") as file:
        packages = {package["name"]: package for package in tomllib.load(file)["package"]}
    free = {"filelock", "fsspec", "jinja2", "networkx", "setuptools", "sympy", "typing-extensions"}
    needed = {dependency["name"] for dependency in packages["torch"]["dependencies"]} - free
    assert needed | {"torch", "torchaudio"} <= set(gpu_packages.names())


def test_only_exact_files_are_installed(lock):
    assert gpu_packages.names(lock) == ["torch", "nvidia-cublas"]
    assert gpu_packages.requirements(lock) == (
        "torch==2 \\\n    --hash=sha256:aa \\\n    --hash=sha256:bb\n"
        "nvidia-cublas==3 \\\n    --hash=sha256:dd\n"
    )


def test_other_versions_have_another_folder(lock, tmp_path):
    first = gpu_packages.folder(tmp_path, lock)
    assert first == gpu_packages.folder(tmp_path, lock)
    lock.write_text(LOCK.format(version="2.1"))
    assert gpu_packages.folder(tmp_path, lock) != first


def test_the_build_refuses_files_of_nvidia(monkeypatch, tmp_path):
    (tmp_path / "av.libs").mkdir()
    (tmp_path / "av.libs" / "libavcodec-1a2b.so.62").touch()
    monkeypatch.setattr(gpu_packages.sysconfig, "get_path", lambda name: str(tmp_path))
    gpu_packages.link(Path("/models"))
    linked = (tmp_path / "gpu_packages.pth").read_text().strip()
    assert linked == str(gpu_packages.folder(Path("/models")))
    for name in ("libcudart.faf08d9a.so.13", "libnvjpeg.so.13", "ptxas", "libcupti.so"):
        (tmp_path / name).touch()
        with pytest.raises(SystemExit, match=name.split(".")[0]):
            gpu_packages.link(Path("/models"))
        (tmp_path / name).unlink()


def test_packages_are_in_place_only_when_they_are_whole(uv, tmp_path, monkeypatch):
    gpu_packages.install(tmp_path)
    target = gpu_packages.folder(tmp_path)
    assert [path.name for path in target.parent.iterdir()] == [target.name]
    assert {"--require-hashes", "--no-deps", ":all:"} <= set(uv[0])

    def cut_off(command, check):
        Path(command[command.index("--target") + 1]).mkdir()
        raise subprocess.CalledProcessError(2, command)

    monkeypatch.setattr(gpu_packages.subprocess, "run", cut_off)
    with pytest.raises(subprocess.CalledProcessError):
        gpu_packages.install(tmp_path / "other")
    assert not gpu_packages.folder(tmp_path / "other").exists()


def test_an_update_keeps_what_the_service_used_last(uv, tmp_path):
    folders = tmp_path / "python"
    for name, used in (("running", 200), ("older", 100), ("never", None), ("gone.part", None)):
        (folders / name).mkdir(parents=True)
        if used is not None:
            gpu_packages.mark_used(folders / name)
            os.utime(folders / name / gpu_packages.USED, (used, used))
    gpu_packages.install(tmp_path)
    new = gpu_packages.folder(tmp_path).name
    assert sorted(path.name for path in folders.iterdir()) == sorted(["running", new])


@pytest.fixture()
def hub(monkeypatch):
    """A Hugging Face that hands out one small file as the weights, and the calls it got."""
    calls = []

    def download(repository, revision, local_dir, **patterns):
        calls.append((repository, revision))
        (local_dir / fetch.WEIGHTS).write_bytes(b"weights")

    monkeypatch.setattr(huggingface_hub, "snapshot_download", download)
    monkeypatch.setattr(fetch, "WEIGHTS_SHA256", hashlib.sha256(b"weights").hexdigest())
    return calls


def test_the_model_is_one_exact_state_and_downloaded_once(hub, tmp_path):
    fetch.fetch_model(tmp_path)
    fetch.fetch_model(tmp_path)
    assert hub == [(fetch.REPOSITORY, fetch.REVISION)]
    assert (fetch.model_folder(tmp_path) / fetch.WEIGHTS).read_bytes() == b"weights"


def test_other_weights_are_refused(hub, tmp_path, monkeypatch):
    monkeypatch.setattr(fetch, "WEIGHTS_SHA256", "0" * 64)
    with pytest.raises(SystemExit):
        fetch.fetch_model(tmp_path)
    assert not fetch.model_folder(tmp_path).exists()
    assert not list(tmp_path.rglob(fetch.WEIGHTS))
