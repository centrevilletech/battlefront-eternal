#!/usr/bin/env python3
"""The compatibility digest of the compiled dependency caches, and the patched crates' file times.

A cache of compiled dependencies is only right for a build that would compile them the same way.
Cargo's own fingerprints cover the dependency graph, features, profiles and flags it is given, but
not what a compiler wrapper does, not the native tools of the runner, and not the crates
rust/Cargo.toml patches in from this checkout: those are path packages, judged by the times of
their files, which settle gives one fixed old time so that their cached outputs are used. So every
key of a compiled cache, the shorter restore keys and another job's fallback too, carries one
digest of:

- the toolchain: the pin and `rustc -Vv` and `cargo -V` as the build runs them, in rust/ and at
  the repository root (the Mac package is built from there);
- the target triple and the runner (operating system, processor, image and its version);
- every Cargo configuration file a build in rust/ reads (rust/, every folder above it and Cargo's
  home, with and without .toml), the workspace manifest's [profile] and [patch] tables, and the
  flag variables set when the cache is restored;
- the compiler wrappers and the scripts that set wrappers, flags or profile variables (FILES, by
  name, so that a change of an unrelated script keeps the caches), this file and the pruner;
- the patched crates: every file's path, permissions and contents.

    python3 build/ci/cache_key.py settle [--target TRIPLE]   check the patched crates, give their
                                                             files the fixed time, print the digest
    python3 build/ci/cache_key.py digest [--target TRIPLE]   print the digest, change nothing
    python3 build/ci/cache_key.py check KEY [--target TRIPLE]  whether KEY carries today's digest
    python3 build/ci/cache_key.py pin                        the pinned toolchain

Any doubt is an error (exit status 1, nothing printed on standard output): a symbolic link, a
junction or anything but plain files and folders in a patched crate, an unreadable file, a patched
crate outside the checkout or with a build script, a compiler other than the pin, a compiler,
wrapper or linker named anywhere but RUSTC_WRAPPER and RUSTC_WORKSPACE_WRAPPER (whose files are
hashed). The callers then restore and save no compiled cache at all.
"""
import argparse
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# A new namespace whenever what the digest covers changes meaning.
NAMESPACE = "compiled-deps-v2"
# The time settle gives the patched crates' files: 1 January 2000.
SETTLED = 946684800
# Compiler wrappers, and the scripts that set wrappers, flags or profile variables for a build whose
# dependencies are cached. The workflows' own flag variables are in Cargo's fingerprints.
FILES = [
    ".cargo/config.toml",
    "rust/.cargo/config.toml",
    "rust/rust-toolchain.toml",
    "build/ci/cache_key.py",
    "build/ci/prune_target.py",
    "build/ci/install-rust.sh",
    "build/ci/memory.sh",
    "build/ci/rustc-gate.sh",
    "build/ci/rustc-arm64-client.sh",
    "build/ci/emit-mir.py",
    "build/ci/quick.sh",
    "build/ci/windows.sh",
    "build/ci/windows-app.sh",
    "build/ci/deps_only.py",
    "build/ci/deps_only.rs",
    "build/ci/linux-arm64-app.sh",
    "build/ci/macos-package.sh",
]
# Variables that change how a dependency is compiled or linked. Parallelism does not.
FLAG = re.compile(r"^(RUSTFLAGS|RUSTDOCFLAGS|CARGO_ENCODED_RUSTFLAGS|CARGO_ENCODED_RUSTDOCFLAGS|RUSTC"
                  r"|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|RUSTC_BOOTSTRAP|CARGO_BUILD_(?!JOBS$).*|CARGO_PROFILE_.*"
                  r"|CARGO_TARGET_(?!DIR$).*|CARGO_INCREMENTAL|CC|CXX|AR|CFLAGS|CXXFLAGS|LDFLAGS"
                  r"|CC_.*|CXX_.*|CFLAGS_.*|CXXFLAGS_.*"
                  r"|MACOSX_DEPLOYMENT_TARGET|SDKROOT|PKG_CONFIG_.*)$")
RUNNER = ("RUNNER_OS", "RUNNER_ARCH", "ImageOS", "ImageVersion")
# A compiler, wrapper or linker named where the digest cannot hash what it runs: no compiled cache.
UNHASHED = re.compile(r"^(RUSTC|CARGO_BUILD_RUSTC|CARGO_BUILD_RUSTC_WRAPPER|CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
                      r"|RUSTC_LINKER|CARGO_TARGET_.*_LINKER|CARGO_HOST_.*)$")
UNHASHED_CONFIG = ("rustc", "rustc-wrapper", "rustc-workspace-wrapper")
# A reparse point (a Windows junction or link), in st_file_attributes.
REPARSE_POINT = 0x400
INCLUDE_OUTSIDE = re.compile(rb"""(include(_str|_bytes)?!\s*\(\s*"[^"]*\.\.|#\[path\s*=\s*"[^"]*\.\.)""")


class Doubt(Exception):
    """Something the digest cannot vouch for: no compiled cache."""


def pin(root=None):
    root = root or ROOT
    channel = tomllib.loads((root / "rust" / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", channel):
        raise Doubt(f"the pinned toolchain {channel!r} is not an exact release")
    return channel


def linked(path):
    """A symbolic link, or on Windows a junction or other reparse point."""
    info = os.lstat(path)
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, "st_file_attributes", 0) & REPARSE_POINT) or (
        hasattr(os.path, "isjunction") and os.path.isjunction(path))


def patched_folders(root=None):
    """The folders of the crates rust/Cargo.toml patches in by path, checked to be plain folders
    inside the checkout, in a fixed order."""
    root = root or ROOT
    manifest = tomllib.loads((root / "rust" / "Cargo.toml").read_text(encoding="utf-8"))
    folders = set()
    for entries in manifest.get("patch", {}).values():
        for entry in entries.values():
            if isinstance(entry, dict) and "path" in entry:
                folders.add(Path(os.path.normpath(root / "rust" / entry["path"])))
    top = Path(os.path.normpath(root))
    for folder in folders:
        if top not in folder.parents:
            raise Doubt(f"{folder}: a patched crate outside the checkout")
        # Every folder from the checkout down to the crate: none may lead elsewhere.
        for step in [folder, *folder.parents]:
            if step == top:
                break
            if not step.exists() or linked(step) or not step.is_dir():
                raise Doubt(f"{step}: not a plain folder of the checkout")
    return sorted(folders)


def patched_files(root=None):
    """Every file of the patched crates with its permissions, all checked before any is touched."""
    root = root or ROOT
    files = []

    def refuse(error):
        raise Doubt(f"{error.filename}: cannot be read ({error.strerror})")

    for folder in patched_folders(root):
        if (folder / "build.rs").exists() or "build" in tomllib.loads(
                (folder / "Cargo.toml").read_text(encoding="utf-8")).get("package", {}):
            raise Doubt(f"{folder}: a patched crate with a build script, whose inputs are not known")
        for place, folder_names, file_names in os.walk(folder, onerror=refuse):
            for name in sorted(folder_names + file_names):
                path = Path(place) / name
                if linked(path):
                    raise Doubt(f"{path}: a link in a patched crate")
                mode = os.lstat(path).st_mode
                if stat.S_ISDIR(mode):
                    continue
                if not stat.S_ISREG(mode):
                    raise Doubt(f"{path}: neither a file nor a folder")
                try:
                    data = path.read_bytes()
                except OSError as error:
                    refuse(error)
                if path.suffix == ".rs" and INCLUDE_OUTSIDE.search(data):
                    raise Doubt(f"{path}: includes a file outside its crate")
                files.append((path, stat.S_IMODE(mode), data))
    return sorted(files)


def cargo_configs(root, environment):
    """The Cargo configuration files a build in rust/ reads, as (name, contents): rust/ and every
    folder above it, then Cargo's home. Any that names a compiler, wrapper or linker is refused."""
    home = Path(environment.get("CARGO_HOME") or Path.home() / ".cargo")
    places = [folder / ".cargo" for folder in [root / "rust", root, *root.parents]] + [home]
    found = []
    for place in places:
        for name in ("config", "config.toml"):
            path = place / name
            if not path.is_file():
                continue
            data = path.read_bytes()
            config = tomllib.loads(data.decode("utf-8"))
            named = [key for key in UNHASHED_CONFIG if key in config.get("build", {})]
            named += [f"target.{key}.linker" for key, table in config.get("target", {}).items()
                      if isinstance(table, dict) and "linker" in table]
            if named:
                raise Doubt(f"{path} names {', '.join(named)}, which the digest cannot follow")
            label = path.relative_to(root).as_posix() if root in path.parents else str(path)
            found.append((label, hashlib.sha256(data).hexdigest()))
    return found


def tool(command, folder, toolchain):
    environment = dict(os.environ, RUSTUP_TOOLCHAIN=toolchain)
    result = subprocess.run(command, cwd=folder, env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True)
    if result.returncode != 0:
        raise Doubt(f"{' '.join(command)} failed in {folder}: {result.stderr.strip()}")
    return result.stdout


def compiler(root, toolchain, run=tool):
    """rustc -Vv and cargo -V where the builds run them, which must agree and be the pin."""
    seen = {run(command, folder, toolchain) for folder in (root / "rust", root)
            for command in (["rustc", "-Vv"], ["cargo", "-V"])}
    rustc = [text for text in seen if text.startswith("rustc ")]
    cargo = [text for text in seen if text.startswith("cargo ")]
    if len(rustc) != 1 or len(cargo) != 1:
        raise Doubt("rustc or cargo differs between rust/ and the repository root")
    if f"\nrelease: {toolchain}\n" not in rustc[0]:
        raise Doubt(f"rustc is not the pinned {toolchain}")
    host = re.search(r"^host: (\S+)$", rustc[0], re.M)
    return rustc[0] + cargo[0], host[1]


def digest(root=None, target=None, environment=None, run=tool):
    """The compatibility digest: 64 lowercase hex characters."""
    root = root or ROOT
    environment = os.environ if environment is None else environment
    toolchain = pin(root)
    named = sorted(name for name in environment if UNHASHED.match(name) and environment[name])
    if named:
        raise Doubt(f"{', '.join(named)} set, which the digest cannot follow")
    versions, host = compiler(root, toolchain, run)
    manifest = tomllib.loads((root / "rust" / "Cargo.toml").read_text(encoding="utf-8"))
    parts = {
        "namespace": NAMESPACE,
        "toolchain": toolchain,
        "versions": versions,
        "target": target or environment.get("CARGO_BUILD_TARGET") or host,
        "runner": {name: environment.get(name, "") for name in RUNNER},
        "manifest": {key: manifest.get(key) for key in ("profile", "patch")},
        "flags": {name: value for name, value in environment.items() if FLAG.match(name)},
        "configs": cargo_configs(root, environment),
        "files": {},
        "wrappers": {},
        "patched": [],
    }
    for name in FILES:
        path = root / name
        parts["files"][name] = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
    # A wrapper named by a variable: its contents, wherever it is.
    for name in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
        value = environment.get(name, "")
        if value:
            path = Path(value)
            if not path.is_file():
                raise Doubt(f"{name}={value}: no such file")
            parts["wrappers"][name] = hashlib.sha256(path.read_bytes()).hexdigest()
    for path, mode, data in patched_files(root):
        parts["patched"].append([path.relative_to(root).as_posix(), oct(mode), hashlib.sha256(data).hexdigest()])
    text = json.dumps(parts, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(text.encode()).hexdigest()


def settle(root=None, target=None, environment=None, run=tool):
    """Check everything, then give the patched crates' files the fixed time; the digest."""
    root = root or ROOT
    value = digest(root, target, environment, run)
    for path, _, _ in patched_files(root):
        os.utime(path, (SETTLED, SETTLED))
    return value


def carries(key, value):
    """Whether a cache key carries the digest value as one of its parts."""
    return bool(re.fullmatch(r"[0-9a-f]{64}", value)) and value in key.split("-")


def main(arguments):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["settle", "digest", "check", "pin"])
    parser.add_argument("key", nargs="?")
    parser.add_argument("--target")
    options = parser.parse_args(arguments)
    try:
        if options.command == "pin":
            print(pin())
        elif options.command == "check":
            if not options.key or not carries(options.key, digest(target=options.target)):
                raise Doubt("the build's inputs changed since the cache was restored")
        else:
            print((settle if options.command == "settle" else digest)(target=options.target))
    except (Doubt, OSError, KeyError, ValueError, tomllib.TOMLDecodeError) as error:
        print(f"no compiled cache: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
