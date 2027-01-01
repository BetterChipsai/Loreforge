"""PyTorch and NVIDIA's libraries: not in the image, and downloaded into a folder of their own."""
from __future__ import annotations

import os
import subprocess
import sys
import tomllib

import pytest

from src import gpu_packages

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
    commands: list[list[str]] = []

    def run(command, check):
        assert check
        commands.append(command)
        target = gpu_packages.Path(command[command.index("--target") + 1])
        target.mkdir()
        (target / "torch.py").write_text("")
        gpu_packages.Path(command[command.index("--cache-dir") + 1]).mkdir(exist_ok=True)
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setattr(gpu_packages.subprocess, "run", run)
    monkeypatch.setattr(gpu_packages, "available", lambda: False)
    monkeypatch.setattr(gpu_packages.site, "addsitedir", lambda path: None)
    return commands


def test_the_lock_file_names_everything_that_stays_out_of_the_image():
    names = gpu_packages.names()
    assert {"torch", "torchvision", "triton", "cuda-bindings", "nvidia-cublas"} <= set(names)
    with gpu_packages.LOCK.open("rb") as file:
        packages = tomllib.load(file)["package"]
    torch = next(package for package in packages if package["name"] == "torch")
    linux = {dep["name"] for dep in torch["dependencies"] if "linux" in dep.get("marker", "")}
    # What PyTorch brings along for the GPU, should a later version name more of it.
    assert linux <= set(names), "src/gpu_packages.py doesn't know a package PyTorch needs on Linux"


def test_requirements_are_exact(lock):
    assert gpu_packages.names(lock) == ["torch", "nvidia-cublas"]
    assert gpu_packages.requirements(lock) == (
        "torch==2 \\\n    --hash=sha256:aa \\\n    --hash=sha256:bb\n"
        "nvidia-cublas==3 \\\n    --hash=sha256:dd\n")


def test_other_versions_have_another_folder(lock, tmp_path):
    first = gpu_packages.folder(tmp_path, lock)
    assert first.parent == tmp_path / "python"
    assert gpu_packages.folder(tmp_path, lock) == first
    lock.write_text(LOCK.format(version="2.1"))
    assert gpu_packages.folder(tmp_path, lock) != first


def test_the_build_links_the_folder_and_refuses_files_of_nvidia(monkeypatch, tmp_path):
    packages = tmp_path / "site-packages"
    (packages / "pillow.libs").mkdir(parents=True)
    (packages / "pillow.libs" / "libcurl.so.4").touch()
    monkeypatch.setattr(gpu_packages.sysconfig, "get_path", lambda name: str(packages))
    gpu_packages.main(["link", "/models"])
    linked = (packages / "gpu_packages.pth").read_text().strip()
    assert linked == str(gpu_packages.folder(gpu_packages.Path("/models")))
    for name in ("libcudart.faf08d9a.so.13", "libnvjpeg.36e11081.so.13", "ptxas", "libcupti.so"):
        file = packages / "pillow.libs" / name
        file.touch()
        with pytest.raises(SystemExit, match=name.split(".")[0]):
            gpu_packages.main(["link", "/models"])
        file.unlink()


def test_install_puts_the_packages_in_place_only_when_they_are_whole(uv, tmp_path, monkeypatch):
    target = gpu_packages.folder(tmp_path)
    gpu_packages.install(tmp_path)
    assert [path.name for path in target.parent.iterdir()] == [target.name]
    assert (target / "torch.py").is_file()
    [command] = uv
    assert command[:3] == ["uv", "pip", "install"]
    assert {"--require-hashes", "--no-deps", ":all:"} <= set(command)

    def cut_off(command, check):
        gpu_packages.Path(command[command.index("--target") + 1]).mkdir()
        raise subprocess.CalledProcessError(2, command)

    monkeypatch.setattr(gpu_packages.subprocess, "run", cut_off)
    other = tmp_path / "other"
    with pytest.raises(subprocess.CalledProcessError):
        gpu_packages.install(other)
    assert not gpu_packages.folder(other).exists()


def test_install_does_nothing_where_pytorch_is_there(uv, tmp_path, monkeypatch):
    monkeypatch.setattr(gpu_packages, "available", lambda: True)
    gpu_packages.install(tmp_path)
    assert uv == [] and list(tmp_path.iterdir()) == []


def test_an_update_keeps_the_folder_the_service_used_last(uv, tmp_path):
    folders = tmp_path / "python"
    for name, used in (("running", 200), ("older", 100), ("never", None), ("gone.part", None)):
        (folders / name).mkdir(parents=True)
        if used is not None:
            (folders / name / gpu_packages.USED).touch()
            os.utime(folders / name / gpu_packages.USED, (used, used))
    gpu_packages.install(tmp_path)
    new = gpu_packages.folder(tmp_path)
    assert sorted(path.name for path in folders.iterdir()) == sorted(["running", new.name])


def test_a_start_marks_its_folder(tmp_path):
    gpu_packages.mark_used(tmp_path)
    assert list(tmp_path.iterdir()) == []
    target = gpu_packages.folder(tmp_path)
    target.mkdir(parents=True)
    gpu_packages.mark_used(tmp_path)
    assert (target / gpu_packages.USED).exists()


def test_it_runs_before_anything_is_installed():
    ran = subprocess.run([sys.executable, "-S", "-I", gpu_packages.__file__, "options"],
                         capture_output=True, text=True, check=True)
    assert "--no-install-package=torch " in ran.stdout
