#!/usr/bin/env python3
"""Build the preparation tools' FFmpeg from pinned sources.

The desktop packages ship one program of FFmpeg, `ffmpeg`, which the preparation tools run to
write Ogg Opus and FLAC files and to resample with libsoxr. This builds exactly that, and ffprobe
beside it, from the sources pinned in ffmpeg.json: FFmpeg configured without --enable-gpl and
without --enable-nonfree (so the programs are LGPL-2.1-or-later), with libopus (BSD-3-Clause) and
libsoxr (LGPL-2.1-or-later) linked in statically, nothing detected from the build machine, and only
the formats, codecs, filters and protocols the tools use (tests/test_ffmpeg_invocations.py runs
every one of the tools' ffmpeg commands against the result).

  ffmpeg.py fetch SOURCES             the pinned sources into SOURCES, each checked by SHA-256
                                      (FFmpeg and libopus as `git archive` of their pinned commits)
  ffmpeg.py build TARGET SOURCES OUT  build TARGET into OUT: bin/, licenses/, build-record.txt
  ffmpeg.py pack TARGET OUT ARCHIVE   OUT as the release's .tar.xz for TARGET
  ffmpeg.py bundle SOURCES DEST       the files a toolchain release carries besides the builds: each
                                      source archive and this folder (the build script, its pins,
                                      the container), so the release holds the complete source of
                                      the programs it publishes

TARGET is linux-x64, linux-arm64 or win-x64 (built in the container of ./Dockerfile, the last two
cross-compiled) or mac-arm64, mac-x64 (built on macOS with the Xcode tools; mac-x64 is
cross-compiled on Apple silicon). Everything is built under /tmp/bfe-ffmpeg/TARGET: FFmpeg writes
its configure line, paths included, into the program, so a fixed folder keeps a rebuild the same.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import lzma
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import time
import urllib.request

HERE = Path(__file__).resolve().parent
PINS = json.loads((HERE / "ffmpeg.json").read_text(encoding="utf-8"))
WORK = Path("/tmp/bfe-ffmpeg")
USER_AGENT = "battlefront-eternal-toolchain"

TARGETS = {
    "linux-x64": {"os": "linux", "arch": "x86_64", "host": "x86_64-linux-gnu", "cc": "gcc", "exe": ""},
    "linux-arm64": {"os": "linux", "arch": "aarch64", "host": "aarch64-linux-gnu", "cc": "aarch64-linux-gnu-gcc",
                    "cross": "aarch64-linux-gnu-", "exe": ""},
    # The win32 thread model: no winpthread library to ship or link, FFmpeg uses Windows threads.
    # libopus's configure adds -D_FORTIFY_SOURCE=2 unless the macro is already set, and MinGW's
    # fortified string functions live in libssp, one more library to link or ship: the macro is
    # set to 0 there (libopus's own flags, -g -O2, otherwise unchanged).
    "win-x64": {"os": "mingw32", "arch": "x86_64", "host": "x86_64-w64-mingw32", "cc": "x86_64-w64-mingw32-gcc-win32",
                "cross": "x86_64-w64-mingw32-", "exe": ".exe", "opus": ["CFLAGS=-g -O2 -D_FORTIFY_SOURCE=0"]},
    # macOS 11 is the oldest the client starts on; the Intel build keeps the toolchain's old floor.
    "mac-arm64": {"os": "darwin", "arch": "aarch64", "host": "aarch64-apple-darwin", "cc": "clang", "exe": "",
                  "flags": ["-arch", "arm64", "-mmacosx-version-min=11.0"]},
    "mac-x64": {"os": "darwin", "arch": "x86_64", "host": "x86_64-apple-darwin", "cc": "clang", "exe": "",
                "flags": ["-arch", "x86_64", "-mmacosx-version-min=10.13"]},
}

# The fixed configure line (the folders and the target's own options are added to it). Each
# component is here because a tool or its test uses it:
#   protocols  file, pipe                      the tools write files and pipe PCM in and out
#   demuxers   pcm_s16le, pcm_f32le            raw PCM on standard input (-f s16le / -f f32le)
#              ogg, flac                       reading back Ogg Opus (the completeness check) and FLAC
#   muxers     opus, ogg, flac                 the files the tools write (.opus, .flac)
#              pcm_s16le, pcm_f32le, null      PCM on standard output, and decoding to nowhere
#   encoders   libopus, flac, pcm_s16le, pcm_f32le
#   decoders   opus, flac, pcm_s16le, pcm_f32le
#   parsers    opus, flac
#   filters    aresample (the soxr resampler, and every rate or layout conversion), aformat, anull,
#              atrim, abuffer, abuffersink (what the ffmpeg program builds its audio graphs from)
CONFIGURE = [
    "--disable-everything",
    "--disable-autodetect",
    "--disable-debug",
    "--disable-doc",
    "--disable-network",
    "--disable-ffplay",
    "--enable-ffmpeg",
    "--enable-ffprobe",
    "--disable-avdevice",
    "--disable-swscale",
    "--enable-swresample",
    "--enable-libopus",
    "--enable-libsoxr",
    "--enable-protocol=file,pipe",
    "--enable-demuxer=flac,ogg,pcm_f32le,pcm_s16le",
    "--enable-muxer=flac,null,ogg,opus,pcm_f32le,pcm_s16le",
    "--enable-decoder=flac,opus,pcm_f32le,pcm_s16le",
    "--enable-encoder=flac,libopus,pcm_f32le,pcm_s16le",
    "--enable-parser=flac,opus",
    "--enable-filter=abuffer,abuffersink,aformat,anull,aresample,atrim",
]

# libopus as its autotools build makes it by default (no DNN features, run-time CPU detection),
# without its demo programs and documentation.
OPUS_CONFIGURE = ["--disable-shared", "--enable-static", "--disable-extra-programs", "--disable-doc"]

# libsoxr: static, no OpenMP (it would only spread channels over threads, and the tools resample
# one channel at a time), no libsamplerate bindings, no libavcodec FFT.
SOXR_CMAKE = [
    "-DCMAKE_BUILD_TYPE=Release",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DBUILD_TESTS=OFF",
    "-DBUILD_EXAMPLES=OFF",
    "-DWITH_OPENMP=OFF",
    "-DWITH_LSR_BINDINGS=OFF",
    "-DWITH_AVFFT=OFF",
    # libsoxr 0.1.3 asks for CMake 3.1; newer CMake builds it with this.
    "-DCMAKE_POLICY_VERSION_MINIMUM=3.5",
]

# The libjpeg-derived files that FFmpeg's LICENSE.md asks to credit when present in a binary.
IJG_OBJECTS = ["libavcodec/jfdctfst.o", "libavcodec/jfdctint.o", "libavcodec/jrevdct.o"]


def log(message: str) -> None:
    print(f"==> {message}", flush=True)


def run(command: list[str], cwd: Path | None = None, env: dict | None = None, capture: bool = False) -> str:
    print("+ " + " ".join(command), flush=True)
    done = subprocess.run(command, cwd=cwd, env=env, check=True, text=True,
                          stdout=subprocess.PIPE if capture else None)
    return done.stdout if capture else ""


def sha256_of(path: Path, xz: bool = False) -> str:
    digest = hashlib.sha256()
    opener = lzma.open if xz else open
    with opener(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def source_path(sources: Path, pin: dict) -> Path:
    """A pinned source in SOURCES: the release's .tar.xz, or the plain .tar `fetch` makes first."""
    path = sources / pin["file"]
    if not path.exists() and pin["file"].endswith(".tar.xz") and "git" in pin:
        path = sources / pin["file"][: -len(".xz")]
    if not path.exists():
        raise SystemExit(f"{pin['name']}: {pin['file']} is not in {sources}")
    return path


def verify(sources: Path) -> dict[str, Path]:
    """Every pinned source, checked: a git archive by the SHA-256 of its tar (the same whatever
    compressor made the .xz), a release tarball by its own SHA-256."""
    found = {}
    for pin in PINS["sources"]:
        path = source_path(sources, pin)
        if "git" in pin:
            actual, expected = sha256_of(path, xz=path.name.endswith(".xz")), pin["tar_sha256"]
        else:
            actual, expected = sha256_of(path), pin["sha256"]
        if actual != expected:
            raise SystemExit(f"{path}: SHA-256 {actual}, the pin in ffmpeg.json is {expected}")
        found[pin["name"]] = path
    return found


def download(url: str, dest: Path, attempts: int = 6) -> None:
    for attempt in range(1, attempts + 1):
        try:
            request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(request, timeout=120) as response, dest.open("wb") as out:
                shutil.copyfileobj(response, out, 1 << 20)
            return
        except Exception as error:  # a flaky mirror: try again, then give up loudly
            if attempt == attempts:
                raise SystemExit(f"{url}: {error}") from error
            print(f"download failed ({error}); retrying", file=sys.stderr, flush=True)
            time.sleep(5 * attempt)


def fetch(sources: Path) -> None:
    """The pinned sources from upstream: git archives of the pinned commits, release tarballs."""
    sources.mkdir(parents=True, exist_ok=True)
    for pin in PINS["sources"]:
        if "git" in pin:
            tar = sources / pin["file"][: -len(".xz")]
            if tar.exists() and sha256_of(tar) == pin["tar_sha256"]:
                continue
            repo = WORK / "git" / pin["name"]
            shutil.rmtree(repo, ignore_errors=True)
            repo.mkdir(parents=True)
            run(["git", "init", "-q", "--bare", str(repo)])
            run(["git", "-C", str(repo), "fetch", "-q", "--depth=1", pin["git"], pin["commit"]])
            prefix = Path(pin["file"]).name.split(".tar")[0]
            with tar.open("wb") as out:
                subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", f"--prefix={prefix}/", pin["commit"]],
                               stdout=out, check=True)
            shutil.rmtree(repo, ignore_errors=True)
        else:
            path = sources / pin["file"]
            if path.exists() and sha256_of(path) == pin["sha256"]:
                continue
            log(f"download {pin['url']}")
            download(pin["url"], path)
    verify(sources)
    log(f"sources verified in {sources}")


def unpack(archive: Path, into: Path) -> Path:
    """Unpack a source archive into `into`; returns its top folder."""
    with tarfile.open(archive) as tar:
        top = tar.getnames()[0].split("/")[0]
    run(["tar", "-xf", str(archive), "-C", str(into)])
    return into / top


def tool_versions(target: dict) -> list[str]:
    """The compilers and tools a build used, for its record."""
    lines = []
    cc = target["cc"]
    probes = [[cc, "--version"], ["nasm", "-v"], ["cmake", "--version"], ["autoconf", "--version"],
              ["automake", "--version"], ["pkg-config", "--version"], ["make", "--version"]]
    if target["os"] == "darwin":
        probes.append(["xcodebuild", "-version"])
        probes.append(["xcrun", "--show-sdk-version"])
    for probe in probes:
        if shutil.which(probe[0]) is None:
            continue
        done = subprocess.run(probe, capture_output=True, text=True)
        first = (done.stdout or done.stderr).strip().splitlines()
        lines.append(f"{' '.join(probe)}: {' / '.join(first[:2]) if first else '?'}")
    return lines


def build(name: str, sources: Path, out: Path) -> None:
    target = TARGETS[name]
    found = verify(sources)
    root = WORK / name
    prefix = root / "prefix"
    shutil.rmtree(root, ignore_errors=True)
    prefix.mkdir(parents=True)
    jobs = str(os.cpu_count() or 2)
    machine = platform.machine().lower()
    native_arch = "aarch64" if machine in ("arm64", "aarch64") else "x86_64"
    cross = target.get("cross", "")
    flags = target.get("flags", [])
    cross_build = bool(cross) or target["arch"] != native_arch
    env = {**os.environ, "LC_ALL": "C", "TZ": "UTC", "PKG_CONFIG_PATH": str(prefix / "lib" / "pkgconfig"),
           "PKG_CONFIG_LIBDIR": str(prefix / "lib" / "pkgconfig")}
    cc = " ".join([target["cc"], *flags])

    log(f"libsoxr for {name}")
    soxr = unpack(found["soxr"], root)
    toolchain_file = root / "cmake-toolchain.txt"
    system = {"linux": "Linux", "mingw32": "Windows", "darwin": "Darwin"}[target["os"]]
    toolchain_file.write_text(
        f"set(CMAKE_SYSTEM_NAME {system})\n"
        f"set(CMAKE_SYSTEM_PROCESSOR {target['arch']})\n"
        f"set(CMAKE_C_COMPILER {target['cc']})\n"
        + (f"set(CMAKE_OSX_ARCHITECTURES {flags[1]})\nset(CMAKE_OSX_DEPLOYMENT_TARGET {flags[2].split('=')[1]})\n"
           if target["os"] == "darwin" else "")
        + (f"set(CMAKE_RC_COMPILER {cross}windres)\nset(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)\n" if cross else ""),
        encoding="utf-8")
    run(["cmake", "-S", str(soxr), "-B", str(root / "soxr-build"), f"-DCMAKE_TOOLCHAIN_FILE={toolchain_file}",
         f"-DCMAKE_INSTALL_PREFIX={prefix}", *SOXR_CMAKE], env=env)
    run(["cmake", "--build", str(root / "soxr-build"), "-j", jobs], env=env)
    run(["cmake", "--install", str(root / "soxr-build")], env=env)

    log(f"libopus for {name}")
    opus = unpack(found["opus"], root)
    # A git archive has no version file; libopus reads its version from this one, as in its
    # release tarballs (the build script is published with the source).
    version = next(pin["version"] for pin in PINS["sources"] if pin["name"] == "opus").split(" ")[0]
    (opus / "package_version").write_text(f'PACKAGE_VERSION="{version}"\nAUTO_UPDATE=no\n', encoding="utf-8")
    run(["autoreconf", "-isf"], cwd=opus, env=env)
    opus_args = [f"--prefix={prefix}", f"CC={cc}"]
    if cross_build:
        opus_args.append(f"--host={target['host']}")
    opus_args += target.get("opus", [])
    run(["./configure", *opus_args, *OPUS_CONFIGURE], cwd=opus, env=env)
    run(["make", "-j", jobs], cwd=opus, env=env)
    run(["make", "install"], cwd=opus, env=env)

    log(f"FFmpeg for {name}")
    ffmpeg = unpack(found["ffmpeg"], root)
    args = [
        f"--prefix={prefix}",
        # The build's own pkg-config (PKG_CONFIG_LIBDIR points it at the prefix only), also when
        # cross-compiling, where FFmpeg would look for a cross-prefixed one.
        "--pkg-config=pkg-config",
        "--pkg-config-flags=--static",
        f"--extra-cflags=-I{prefix / 'include'}",
        f"--extra-ldflags=-L{prefix / 'lib'}",
        # FFmpeg finds libsoxr without pkg-config, and the static library needs the maths library.
        "--extra-libs=-lm",
        f"--arch={target['arch']}",
        f"--target-os={target['os']}",
    ]
    if cross_build:
        args.append("--enable-cross-compile")
    if cross:
        args += [f"--cross-prefix={cross}", f"--cc={target['cc']}"]
    if flags:
        # The Mac builds: the architecture and the oldest macOS go to the compiler and the linker.
        args += [f"--cc={cc}", f"--extra-ldflags={' '.join(flags)}"]
    configure = [*args, *CONFIGURE]
    run(["./configure", *configure], cwd=ffmpeg, env=env)
    run(["make", "-j", jobs], cwd=ffmpeg, env=env)

    log(f"collecting {out}")
    shutil.rmtree(out, ignore_errors=True)
    (out / "bin").mkdir(parents=True)
    (out / "licenses").mkdir()
    exe = target["exe"]
    for program in ("ffmpeg", "ffprobe"):
        shutil.copy2(ffmpeg / f"{program}{exe}", out / "bin" / f"{program}{exe}")
        (out / "bin" / f"{program}{exe}").chmod(0o755)
    for pin in PINS["sources"]:
        top = {"ffmpeg": ffmpeg, "opus": opus, "soxr": soxr}[pin["name"]]
        for licence in pin["licence_files"]:
            shutil.copy2(top / licence, out / "licenses" / f"{pin['name']}-{licence}")
    record = [
        f"name: {PINS['name']}",
        f"target: {name}",
        f"built: {platform.system()} {platform.machine()}, image {os.environ.get('BFE_BUILD_IMAGE', '(none)')}",
        f"repository commit: {os.environ.get('GITHUB_SHA', '(local)')}",
        *[f"source {pin['name']}: {pin['version']}, {pin['licence']}, {pin['file']}" for pin in PINS["sources"]],
        *tool_versions(target),
        "ffmpeg configure: " + " ".join(configure),
        "libopus configure: " + " ".join([*opus_args, *OPUS_CONFIGURE]),
        "libsoxr cmake: " + " ".join(SOXR_CMAKE),
        "libjpeg-derived objects built: " + (", ".join(o for o in IJG_OBJECTS if (ffmpeg / o).exists()) or "none"),
        *[f"sha256 {path.name}: {sha256_of(path)}" for path in sorted((out / "bin").iterdir())],
    ]
    if not cross_build:
        version = run([str(out / "bin" / f"ffmpeg{exe}"), "-hide_banner", "-version"], capture=True)
        record.append("ffmpeg -version:\n  " + "\n  ".join(version.strip().splitlines()))
    (out / "build-record.txt").write_text("\n".join(record) + "\n", encoding="utf-8")
    print((out / "build-record.txt").read_text(encoding="utf-8"), flush=True)


def deterministic(info: tarfile.TarInfo, epoch: int) -> tarfile.TarInfo:
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    info.mtime = epoch
    info.mode = 0o755 if info.isdir() or info.mode & 0o111 else 0o644
    return info


def pack_folder(folder: Path, top: str, archive: Path) -> None:
    """A folder as .tar.xz with sorted entries, no owners and one time stamp, so the same files
    always pack to the same archive."""
    epoch = int(os.environ.get("SOURCE_DATE_EPOCH", "1767225600"))  # 2026-01-01
    archive.parent.mkdir(parents=True, exist_ok=True)
    with lzma.open(archive, "wb", preset=9) as raw, tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tar:
        paths = sorted(folder.rglob("*"), key=lambda path: path.relative_to(folder).as_posix())
        tar.add(folder, arcname=top, recursive=False, filter=lambda info: deterministic(info, epoch))
        for path in paths:
            tar.add(path, arcname=f"{top}/{path.relative_to(folder).as_posix()}", recursive=False,
                    filter=lambda info: deterministic(info, epoch))


def pack(name: str, out: Path, archive: Path) -> None:
    pack_folder(out, f"{PINS['name']}-{name}", archive)
    print(f"{sha256_of(archive)}  {archive.name}")


def bundle(sources: Path, dest: Path) -> None:
    """The source half of a toolchain release: each pinned source archive (git archives compressed
    to .tar.xz), and this folder with the workflow that runs it."""
    found = verify(sources)
    dest.mkdir(parents=True, exist_ok=True)
    for pin in PINS["sources"]:
        path = found[pin["name"]]
        target = dest / pin["file"]
        if path.name.endswith(".tar") and pin["file"].endswith(".tar.xz"):
            with path.open("rb") as raw, lzma.open(target, "wb", preset=9) as out:
                shutil.copyfileobj(raw, out, 1 << 20)
        else:
            shutil.copy2(path, target)
    repo = HERE.parents[1]
    scripts = WORK / "bundle" / "toolchain-build"
    shutil.rmtree(scripts.parent, ignore_errors=True)
    scripts.mkdir(parents=True)
    for path in sorted(HERE.iterdir()):
        if path.is_file():
            shutil.copy2(path, scripts / path.name)
    shutil.copy2(repo / ".github" / "workflows" / "toolchain.yml", scripts / "toolchain.yml")
    pack_folder(scripts, f"{PINS['name']}-build", dest / f"{PINS['name']}-build.tar.xz")
    for path in sorted(dest.iterdir()):
        print(f"{sha256_of(path)}  {path.name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("fetch").add_argument("sources", type=Path)
    for command in ("build", "pack"):
        one = sub.add_parser(command)
        one.add_argument("target", choices=sorted(TARGETS))
        one.add_argument("first", type=Path)
        one.add_argument("second", type=Path)
    bundled = sub.add_parser("bundle")
    bundled.add_argument("sources", type=Path)
    bundled.add_argument("dest", type=Path)
    args = parser.parse_args()
    if args.command == "fetch":
        fetch(args.sources.resolve())
    elif args.command == "build":
        build(args.target, args.first.resolve(), args.second.resolve())
    elif args.command == "pack":
        pack(args.target, args.first.resolve(), args.second.resolve())
    else:
        bundle(args.sources.resolve(), args.dest.resolve())


if __name__ == "__main__":
    main()
