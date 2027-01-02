#!/usr/bin/env python3
"""Fetch the pinned standalone CPython + wheels, FFmpeg, and KTX-Software toolchain.

Used by the release workflow to populate `toolchain/<os>-<arch>` before
`build/native/stage.py` packs it into `resources/toolchain`.

Usage:
  python3 build/native/fetch-toolchain.py [linux|mac|win] [x64|arm64] ...
  python3 build/native/fetch-toolchain.py nsis    (the program that builds the Windows installer)
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import platform as py_platform
import re
import shutil
import subprocess
import sys
import time
import urllib.parse
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))
from stage import python_exclusions

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / "toolchain" / ".downloads"

PYTHON = {"version": "3.13.16", "release": "20261009"}
KTX = "4.4.2"
NSIS = "3.11"
# FFmpeg is the project's own build (build/toolchain/ffmpeg.py: LGPL, libopus and libsoxr only),
# published by .github/workflows/toolchain.yml as the release ffmpeg.json names, one archive per
# target, whose checksums `ffmpeg.py pin` writes into ffmpeg.json once the release exists.
FFMPEG = json.loads((ROOT / "build" / "toolchain" / "ffmpeg.json").read_text(encoding="utf-8"))
# Some download sites refuse urllib's default client name.
USER_AGENT = "battlefront-eternal-toolchain"


def ffmpeg_url(key: str) -> str:
    return (f"https://github.com/{FFMPEG['repository']}/releases/download/{FFMPEG['release']}/"
            f"{FFMPEG['name']}-{key}.tar.xz")


TARGETS = {
    "linux-x64": {
        "python": "x86_64-unknown-linux-gnu",
        "wheels": ["manylinux_2_28_x86_64", "manylinux_2_17_x86_64", "manylinux2014_x86_64"],
        "ffmpeg": ffmpeg_url("linux-x64"),
        "ktx": f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-Linux-x86_64.tar.bz2",
    },
    "linux-arm64": {
        "python": "aarch64-unknown-linux-gnu",
        "wheels": ["manylinux_2_28_aarch64", "manylinux_2_17_aarch64", "manylinux2014_aarch64"],
        "ffmpeg": ffmpeg_url("linux-arm64"),
        "ktx": f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-Linux-arm64.tar.bz2",
    },
    "win-x64": {
        "python": "x86_64-pc-windows-msvc",
        "wheels": ["win_amd64"],
        "ffmpeg": ffmpeg_url("win-x64"),
        "ktx": f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-Windows-x64.exe",
    },
    "mac-x64": {
        "python": "x86_64-apple-darwin",
        "wheels": [
            "macosx_10_13_x86_64",
            "macosx_10_15_x86_64",
            "macosx_11_0_x86_64",
            "macosx_12_0_x86_64",
            "macosx_13_0_x86_64",
            "macosx_14_0_x86_64",
        ],
        "ffmpeg": ffmpeg_url("mac-x64"),
        "ktx": f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-Darwin-x86_64.pkg",
    },
    "mac-arm64": {
        "python": "aarch64-apple-darwin",
        "wheels": [
            "macosx_11_0_arm64",
            "macosx_12_0_arm64",
            "macosx_13_0_arm64",
            "macosx_14_0_arm64",
            "macosx_15_0_arm64",
        ],
        "ffmpeg": ffmpeg_url("mac-arm64"),
        "ktx": f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-Darwin-arm64.pkg",
    },
}


# Every download is checked against a digest written here, as its publisher states it
# (python-build-standalone's SHA256SUMS, the digest GitHub lists for each KTX-Software file,
# the toolchain release's SHA256SUMS through ffmpeg.json, Chocolatey's verification record for
# the NSIS archive, which SourceForge lists without one), and the Python packages against
# the hashes in toolchain-requirements.txt (Linux, Windows) and
# macos/toolchain-requirements.txt, so a build ships the same files until someone changes a
# pin on purpose; a Mac build's files are also signed with the developer's certificate. A new
# version needs its new digests.
REQUIREMENTS = Path(__file__).resolve().parent / "toolchain-requirements.txt"
MAC_REQUIREMENTS = Path(__file__).resolve().parent / "macos" / "toolchain-requirements.txt"
PYTHON_ARCHIVE = "https://github.com/astral-sh/python-build-standalone/releases/download/20261009/cpython-3.13.16%2B20261009-{}-install_only_stripped.tar.gz"
MAC_PYTHON_ARCHIVE = PYTHON_ARCHIVE.replace("{}", "{}-apple-darwin")
KTX_FILE = f"https://github.com/KhronosGroup/KTX-Software/releases/download/v{KTX}/KTX-Software-{KTX}-{{}}"
NSIS_FILE = f"https://downloads.sourceforge.net/project/nsis/NSIS%203/{NSIS}/nsis-{NSIS}.zip"
SHA256 = {
    NSIS_FILE: "c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1",
    MAC_PYTHON_ARCHIVE.format("aarch64"): "11785155d0f70e634178219c20925d8f20be00a3da4684fc4f5019dd15602ef7",
    MAC_PYTHON_ARCHIVE.format("x86_64"): "bd085c51e960f00ee33b630e2b13ac90fe90cdc3da25a0f0bc0719b1294920bf",
    PYTHON_ARCHIVE.format("x86_64-unknown-linux-gnu"): "24801ea31c7d406d559a17e2226325c723d50c56900b9c0da7b62adaae2affc9",
    PYTHON_ARCHIVE.format("aarch64-unknown-linux-gnu"): "52c6993abd6ac687cceb787ecee83b166271bc06ad80ac9cac82c5d28d3c00bc",
    PYTHON_ARCHIVE.format("x86_64-pc-windows-msvc"): "3a7adfb69e3ff02a41ed38ac637808532b438ab3c8619af46ca5dbec5c1f5190",
    KTX_FILE.format("Darwin-arm64.pkg"): "500bd8f9d63358c3f3a0d83b724c8574436a72c37dc0e4bad90ec1ca38032c3c",
    KTX_FILE.format("Darwin-x86_64.pkg"): "efecc685ab891a6e119a9fdc8cbe038e135f9a367eb2f5d8a059553f947f1fea",
    KTX_FILE.format("Linux-x86_64.tar.bz2"): "a8781bad05f9624edbf910b7f258cd0a4ba7d3e63b49ecc0a0ab440bf6a0a245",
    KTX_FILE.format("Linux-arm64.tar.bz2"): "60382e7b842177b8048bd58ccdc770383f8ef65b94452a25d3afdb55f2405c5a",
    KTX_FILE.format("Windows-x64.exe"): "1f323b0fec19794f5e6c0425a61d4b1da396872a10be862d105f4f4b2d2957fe",
    **{ffmpeg_url(key): pinned["sha256"] for key, pinned in FFMPEG.get("binaries", {}).items()},
}


class DigestMismatch(RuntimeError):
    """A download is not the file whose digest is pinned, or has no pinned digest where one is required."""


def is_mac(target: dict) -> bool:
    return target["python"].endswith("-apple-darwin")


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tar_bin() -> str:
    if os.name == "nt":
        sys_root = os.environ.get("SystemRoot", r"C:\Windows")
        return str(Path(sys_root) / "System32" / "tar.exe")
    return "tar"


def run(command: str, args: list[str], quiet: bool = False) -> None:
    kwargs = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL} if quiet else {}
    subprocess.run([command, *args], check=True, **kwargs)


def python_url(triple: str) -> str:
    archive = f"cpython-{PYTHON['version']}+{PYTHON['release']}-{triple}-install_only_stripped.tar.gz"
    return f"https://github.com/astral-sh/python-build-standalone/releases/download/{PYTHON['release']}/{urllib.parse.quote(archive)}"


def host_key() -> tuple[str, str]:
    sys_name = sys.platform
    os_part = "win" if sys_name.startswith("win") else ("mac" if sys_name == "darwin" else "linux")
    mach = py_platform.machine().lower()
    arch_part = "arm64" if mach in ("aarch64", "arm64") else "x64"
    return os_part, arch_part


def download(url: str, attempts: int = 6, require_digest: bool = False) -> Path:
    """Fetch `url` into the cache. A URL with a pinned digest only ever yields that file;
    `require_digest` refuses a URL that has none (every download of this script asks for that)."""
    expected = SHA256.get(url)
    if expected is None and require_digest:
        raise DigestMismatch(f"{url}: no SHA-256 is pinned for it in {Path(__file__).name}")
    CACHE.mkdir(parents=True, exist_ok=True)
    safe_name = re.sub(r"[^\w.-]+", "_", re.sub(r"^[a-z]+://", "", url))
    dest = CACHE / safe_name
    if dest.is_file():
        if expected is None or sha256_of(dest) == expected:
            return dest
        # Not the pinned file (an older pin's, or changed since): fetched again.
        dest.unlink()
    part = Path(str(dest) + ".part")
    for attempt in range(1, attempts + 1):
        have = part.stat().st_size if part.is_file() else 0
        try:
            print(f"download {url}" + (f" (resuming at {have} bytes)" if have else ""))
            headers = {"User-Agent": USER_AGENT}
            if have:
                headers["Range"] = f"bytes={have}-"
            req = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(req, timeout=60) as resp:
                status = getattr(resp, "status", 200)
                mode = "ab" if (have > 0 and status == 206) else "wb"
                with part.open(mode) as out_f:
                    while True:
                        chunk = resp.read(262144)
                        if not chunk:
                            break
                        out_f.write(chunk)
            break
        except urllib.error.HTTPError as err:
            if err.code == 416:
                break
            if attempt >= attempts:
                raise RuntimeError(f"{url}: HTTP {err.code}") from err
            print(f"download interrupted (HTTP {err.code}); retrying", file=sys.stderr)
            time.sleep(2 * attempt)
        except Exception as err:
            if attempt >= attempts:
                raise RuntimeError(f"{url}: {err}") from err
            print(f"download interrupted ({err}); retrying", file=sys.stderr)
            time.sleep(2 * attempt)
    if expected is not None:
        actual = sha256_of(part)
        if actual != expected:
            part.unlink()
            raise DigestMismatch(f"{url}: its SHA-256 is {actual}, the pinned one is {expected}")
    part.replace(dest)
    return dest


_HOST_PYTHON: Path | None = None


def ensure_host_python() -> Path:
    global _HOST_PYTHON
    if _HOST_PYTHON is not None:
        return _HOST_PYTHON
    os_part, arch_part = host_key()
    triple_map = {
        ("linux", "x64"): "x86_64-unknown-linux-gnu",
        ("linux", "arm64"): "aarch64-unknown-linux-gnu",
        ("win", "x64"): "x86_64-pc-windows-msvc",
        ("mac", "x64"): "x86_64-apple-darwin",
        ("mac", "arm64"): "aarch64-apple-darwin",
    }
    triple = triple_map.get((os_part, arch_part))
    if not triple:
        raise RuntimeError(f"no standalone Python for this host ({os_part}-{arch_part})")
    host_dir = ROOT / "toolchain" / ".host"
    exe = host_dir / "python" / "python.exe" if os.name == "nt" else host_dir / "python" / "bin" / "python3"
    if not exe.is_file():
        host_dir.mkdir(parents=True, exist_ok=True)
        archive = download(python_url(triple), require_digest=True)
        run(tar_bin(), ["-xzf", str(archive), "-C", str(host_dir)])
    _HOST_PYTHON = exe
    return exe


def find_file(root: Path, name: str) -> Path | None:
    for dirpath, _, filenames in os.walk(root):
        if name in filenames:
            return Path(dirpath) / name
    return None


def scratch(name: str) -> Path:
    work = ROOT / "toolchain" / ".work" / name
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True, exist_ok=True)
    return work


def unpack(archive: Path, into: Path) -> None:
    if str(archive).endswith(".zip") and os.name != "nt":
        run("unzip", ["-q", "-o", str(archive), "-d", str(into)])
    else:
        run(tar_bin(), ["-xf", str(archive), "-C", str(into)])


def prune_python(py_dir: Path) -> None:
    drop = {"tests", "__pycache__", "idlelib", "tkinter", "turtledemo", "ensurepip"}
    stdlib_test = re.compile(r"[/\\]lib[/\\]python3\.\d+[/\\]test$|[/\\]Lib[/\\]test$")
    for dirpath, dirnames, filenames in os.walk(py_dir, topdown=True):
        directory = Path(dirpath)
        excluded = python_exclusions(directory.relative_to(py_dir), dirnames + filenames)
        for dname in dirnames:
            if dname in drop or stdlib_test.search(str(directory / dname)):
                excluded.add(dname)
        for name in excluded.intersection(dirnames + filenames):
            child = directory / name
            if child.is_symlink() or child.is_file():
                child.unlink()
            else:
                shutil.rmtree(child)
        dirnames[:] = [name for name in dirnames if name not in excluded]


def fetch_python(target: dict, out: Path) -> None:
    archive = download(python_url(target["python"]), require_digest=True)
    run(tar_bin(), ["-xzf", str(archive), "-C", str(out)])
    host_py = ensure_host_python()
    is_win = "windows" in target["python"]
    py_ver = ".".join(PYTHON["version"].split(".")[:2])
    site = out / "python" / "Lib" / "site-packages" if is_win else out / "python" / "lib" / f"python{py_ver}" / "site-packages"

    def pip_install(packages: list[str]) -> None:
        plat_args = [arg for tag in target["wheels"] for arg in ("--platform", tag)]
        run(
            str(host_py),
            [
                "-m",
                "pip",
                "install",
                "--quiet",
                "--disable-pip-version-check",
                "--no-compile",
                "--target",
                str(site),
                "--upgrade",
                "--only-binary=:all:",
                "--implementation",
                "cp",
                "--python-version",
                py_ver,
                *plat_args,
                *packages,
            ],
        )

    # The exact files of the requirements file, dependencies included, or nothing.
    pip_install(["--require-hashes", "-r", str(MAC_REQUIREMENTS if is_mac(target) else REQUIREMENTS)])
    prune_python(out / "python")


def fetch_ffmpeg(target: dict, out: Path, key: str) -> None:
    if target["ffmpeg"] not in SHA256:
        raise DigestMismatch(f"build/toolchain/ffmpeg.json pins no {FFMPEG['release']} build for {key}: publish the "
                             "release (.github/workflows/toolchain.yml), then run build/toolchain/ffmpeg.py pin")
    archive = download(target["ffmpeg"], require_digest=True)
    work = scratch(f"ffmpeg-{key}")
    unpack(archive, work)
    exe = "ffmpeg.exe" if key.startswith("win") else "ffmpeg"
    found = work / f"{FFMPEG['name']}-{key}" / "bin" / exe
    if not found.is_file():
        raise RuntimeError(f"no bin/{exe} in {target['ffmpeg']}")
    bin_dir = out / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    dst = bin_dir / exe
    shutil.copy2(found, dst)
    dst.chmod(0o755)


def fetch_ktx(target: dict, out: Path, key: str) -> None:
    archive = download(target["ktx"], require_digest=True)
    work = scratch(f"ktx-{key}")
    dest = out / "ktx"
    arch_str = str(archive)
    if arch_str.endswith(".tar.bz2"):
        run(tar_bin(), ["-xjf", arch_str, "-C", str(work)])
    elif arch_str.endswith(".exe"):
        run("7z", ["x", "-y", f"-o{work}", arch_str], quiet=True)
    elif arch_str.endswith(".pkg"):
        run("pkgutil", ["--expand-full", arch_str, str(work / "pkg")])
    exe = "ktx.exe" if key.startswith("win") else "ktx"
    binary = find_file(work, exe)
    if not binary:
        raise RuntimeError(f"no {exe} in {target['ktx']}")
    base = binary.parent.parent
    (dest / "bin").mkdir(parents=True, exist_ok=True)
    shutil.copy2(binary, dest / "bin" / exe)
    (dest / "bin" / exe).chmod(0o755)
    lib_dirs = [base / "lib", binary.parent]
    if arch_str.endswith(".pkg"):
        # The macOS installer keeps the library in a component package of its own.
        lib_dirs = sorted({found.parent for found in work.rglob("libktx*.dylib")})
    for lib_dir in lib_dirs:
        if not lib_dir.is_dir():
            continue
        for entry in lib_dir.iterdir():
            if not re.search(r"^(lib)?ktx(\.|-?\d)", entry.name, re.IGNORECASE) or re.search(r"jni", entry.name, re.IGNORECASE):
                continue
            if arch_str.endswith(".pkg") and not entry.name.endswith(".dylib"):
                continue
            into = dest / ("bin" if key.startswith("win") else "lib")
            into.mkdir(parents=True, exist_ok=True)
            dst_entry = into / entry.name
            if entry.is_symlink():
                dst_entry.unlink(missing_ok=True)
                dst_entry.symlink_to(os.readlink(entry))
            elif entry.is_file():
                shutil.copy2(entry, dst_entry)


def fetch_target(key: str) -> None:
    target = TARGETS.get(key)
    if not target:
        raise ValueError(f"unknown target {key}; one of {', '.join(TARGETS)}")
    out = ROOT / "toolchain" / key
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True, exist_ok=True)
    fetch_python(target, out)
    fetch_ffmpeg(target, out, key)
    try:
        fetch_ktx(target, out, key)
    except DigestMismatch:
        # Never a warning: the build would go on without the file, or with another one.
        raise
    except Exception as err:
        print(f"warning: KTX-Software unavailable for {key}: {err}", file=sys.stderr)
    (out / "toolchain.json").write_text(
        json.dumps({"python": PYTHON, "ktx": KTX, "ffmpeg": {"release": FFMPEG["release"], "name": FFMPEG["name"],
                                                             "url": target["ffmpeg"], "sha256": SHA256[target["ffmpeg"]]}},
                   indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"toolchain {key} ready in {out.relative_to(ROOT)}")


def fetch_nsis() -> Path:
    """Unpack the pinned NSIS into toolchain/nsis and return its makensis.exe."""
    out = ROOT / "toolchain" / "nsis"
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    unpack(download(NSIS_FILE, require_digest=True), out)
    makensis = out / f"nsis-{NSIS}" / "makensis.exe"
    if not makensis.is_file():
        raise RuntimeError(f"NSIS {NSIS} unpacked without {makensis}")
    print(f"NSIS {NSIS} ready in {makensis.parent.relative_to(ROOT)}")
    return makensis


def main() -> None:
    if sys.argv[1:] == ["nsis"]:
        makensis = fetch_nsis()
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                output.write(f"makensis={makensis.as_posix()}\n")
        return
    default_os, default_arch = host_key()
    args = list(sys.argv[1:])
    os_name = args.pop(0) if (args and args[0] in ("linux", "mac", "win")) else default_os
    arches = args if args else [default_arch]
    for arch in arches:
        fetch_target(f"{os_name}-{arch}")


if __name__ == "__main__":
    main()
