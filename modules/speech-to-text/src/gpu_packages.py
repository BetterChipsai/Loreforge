"""PyTorch and NVIDIA's libraries, which the service's image does not contain.

NVIDIA lets its libraries be passed on only as part of an application and never under an open
source licence, and this service is AGPL. So no published image may contain them (ADR-163): every
server downloads them itself, on install, from the Python package index, where NVIDIA and PyTorch
publish them. `triton` carries files of NVIDIA inside it, and `torch` and `torchaudio` are of no
use without the rest, so all of them stay together in one folder of the models volume.

The versions and hashes are those of `uv.lock`, which is part of the image. The folder's name is
made from them, so an update with other versions gets a folder of its own, and the version before
keeps its own until the update has worked.

    python src/gpu_packages.py options            for `uv sync`: leave these packages out
    python src/gpu_packages.py link <models dir>  on build: where Python finds them later

    python -m src.gpu_packages install <models dir>
                                                  download them (src/fetch.py does)

This file runs before the service's packages are there, so it uses
nothing but the standard library.
"""

import contextlib
import hashlib
import importlib
import importlib.util
import platform
import re
import shutil
import site
import subprocess
import sys
import sysconfig
import tomllib
from pathlib import Path

LOCK = Path(__file__).resolve().parent.parent / "uv.lock"
INDEX = "https://pypi.org/simple"
# Touched when the service uses a folder, so that the next install knows which one to keep.
USED = ".used"

_NAMES = re.compile(r"torch|torchaudio|triton|(nvidia|cuda)-.+")
# What NVIDIA's packages, and those with its files inside, are made of.
_FILES = re.compile(
    r"lib(cuda|cublas|cudnn|cufft|cufile|cupti|curand|cusolver|cusparse|nccl|nv).*"
    r"|ptxas.*|nvdisasm|cuobjdump|fatbinary|nvlink"
)


def _packages(lock: Path) -> list[dict]:
    with lock.open("rb") as file:
        packages = tomllib.load(file)["package"]
    return [package for package in packages if _NAMES.fullmatch(package["name"])]


def names(lock: Path = LOCK) -> list[str]:
    return [package["name"] for package in _packages(lock)]


def requirements(lock: Path = LOCK) -> str:
    """The packages as a requirements file: exact versions, and only files with these hashes."""
    lines = []
    for package in _packages(lock):
        hashes = [f"--hash={wheel['hash']}" for wheel in package["wheels"]]
        lines.append(" \\\n    ".join([f"{package['name']}=={package['version']}", *hashes]))
    return "\n".join(lines) + "\n"


def folder(models: Path, lock: Path = LOCK) -> Path:
    """Where the packages of this lock file, Python and processor belong."""
    of = f"{sys.implementation.cache_tag} {platform.machine()}\n{requirements(lock)}"
    return models / "python" / hashlib.sha256(of.encode()).hexdigest()[:16]


def link(models: Path) -> None:
    """Puts the folder on Python's path for every later start, and refuses an environment that
    already contains something of NVIDIA."""
    packages = Path(sysconfig.get_path("purelib"))
    found = sorted(str(path) for path in packages.rglob("*") if _FILES.fullmatch(path.name))
    if found:
        raise SystemExit("These files of NVIDIA must not be in the image: " + ", ".join(found))
    (packages / "gpu_packages.pth").write_text(f"{folder(models)}\n")


def available() -> bool:
    return importlib.util.find_spec("torch") is not None


def install(models: Path) -> None:
    """Downloads the packages, unless Python finds them already, and makes them usable at once."""
    if available():
        return
    target = folder(models)
    target.parent.mkdir(parents=True, exist_ok=True)
    part, cache = target.with_suffix(".part"), target.parent / ".cache"
    shutil.rmtree(part, ignore_errors=True)
    wanted = target.with_suffix(".txt")
    wanted.write_text(requirements())
    # The cache is on the same volume, so its files become the installed ones without a copy, and
    # a download that was cut off goes on with the packages it still lacks.
    command = ["uv", "pip", "install", "--no-config", "--python", sys.executable]
    command += ["--target", str(part), "--requirement", str(wanted), "--default-index", INDEX]
    command += ["--no-deps", "--require-hashes", "--only-binary", ":all:"]
    command += ["--link-mode", "hardlink", "--cache-dir", str(cache)]
    subprocess.run(command, check=True)
    wanted.unlink()
    part.rename(target)
    shutil.rmtree(cache, ignore_errors=True)
    tidy(target)
    site.addsitedir(str(target))
    importlib.invalidate_caches()


def tidy(new: Path) -> None:
    """Removes the folders beside `new` but the one the service used last: if an update doesn't
    work, the version before starts again and needs it."""

    def used(path: Path) -> float:
        try:
            return (path / USED).stat().st_mtime
        except OSError:
            return 0.0

    others = [path for path in new.parent.iterdir() if path.is_dir() and path != new]
    whole = sorted((path for path in others if not path.suffix), key=used)
    for path in [*(path for path in others if path.suffix), *whole[:-1]]:
        shutil.rmtree(path, ignore_errors=True)


def mark_used(path: Path) -> None:
    with contextlib.suppress(OSError):
        if path.is_dir():
            (path / USED).touch()


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["options"]:
            print(" ".join(f"--no-install-package={name}" for name in names()))
        case ["link", models]:
            link(Path(models))
        case ["install", models]:
            install(Path(models))
        case _:
            raise SystemExit(__doc__)
