#!/usr/bin/env python3
"""Cut rust/target down to the compiled dependencies before a CI job saves it.

GitHub keeps 10 GB of caches for the whole repository, and whole build folders of five jobs are
twice that: each save evicted another job's cache, so nearly every run built everything again.
What a later run can use is the compiled registry and git dependencies. The workspace's own
crates are built again anyway (a fresh checkout is newer than anything cached), as are the final
programs and incremental state, so they are removed here.

    python3 build/ci/prune_target.py [--patched] [TARGET]

The crates rust/Cargo.toml patches in from this checkout (its [patch] sections) are path packages
too, and everything built on them is compiled again with them: wgpu, and through it the Slint
crates the user interface library waits for. With --patched their outputs are kept as well: only
for a cache whose key carries build/ci/cache_key.py's digest, which gave their files a fixed old
time and covers their contents. Exactly the packages of the folders it checked are kept.
"""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import cache_key

ROOT = Path(__file__).resolve().parents[2]
# The folders of a build folder (one per profile and target) that hold dependencies.
KEPT = ("deps", ".fingerprint", "build")
# What cargo names "lib<crate>-<hash>"; a program or a Windows DLL has no such prefix.
LIBRARIES = ("rlib", "rmeta", "so", "dylib", "a")


def dependency_names(metadata, patched=()):
    """The package and crate names of everything that is not built from this checkout, and of the
    path packages whose folders are in patched (the ones cache_key.py settled)."""
    members = set(metadata["workspace_members"])
    patched = {os.path.normcase(os.path.normpath(folder)) for folder in patched}
    names = set()
    for package in metadata["packages"]:
        # A path package (the workspace's own and the patched-in ones) has no source: its files
        # are as new as the checkout, so cargo builds it again, unless cache_key.py settled them.
        folder = os.path.normcase(os.path.normpath(Path(package["manifest_path"]).parent))
        if package["source"] is None and (package["id"] in members or folder not in patched):
            continue
        names.add(package["name"])
        names.update(target["name"].replace("-", "_") for target in package["targets"])
    return names


def crate_of(entry):
    """The package or crate an entry of deps, .fingerprint or build belongs to, "" for none:
    "<name>-<16 hex digits>", with a "lib" prefix on libraries and any extensions after it."""
    stem, _, extensions = entry.partition(".")
    name, _, digits = stem.rpartition("-")
    if len(digits) != 16 or any(c not in "0123456789abcdef" for c in digits):
        return ""
    if name.startswith("lib") and extensions.rpartition(".")[2] in LIBRARIES:
        name = name[3:]
    return name


def remove(path):
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


def prune_profile(folder, names):
    for entry in folder.iterdir():
        if entry.name not in KEPT:
            remove(entry)
            continue
        for item in entry.iterdir():
            if crate_of(item.name) not in names:
                remove(item)


def prune(target, names):
    """Every build folder under target, at any depth cargo makes them (debug, release, <triple>/debug,
    and the folders tools keep under target); anything beside them is left as it is."""
    for folder, folders, _ in os.walk(target):
        if "deps" in folders and ".fingerprint" in folders:
            prune_profile(Path(folder), names)
            folders.clear()


def size(path):
    return sum(f.stat().st_size for f in path.rglob("*") if f.is_file() and not f.is_symlink())


def main(arguments):
    patched = cache_key.patched_folders(ROOT) if "--patched" in arguments else ()
    arguments = [argument for argument in arguments if argument != "--patched"]
    target = Path(arguments[0]) if arguments else ROOT / "rust" / "target"
    if not target.is_dir():
        print(f"{target}: no build folder")
        return 0
    metadata = json.loads(subprocess.run(["cargo", "metadata", "--format-version=1", "--locked"], cwd=ROOT / "rust",
                                         check=True, stdout=subprocess.PIPE).stdout)
    before = size(target)
    prune(target, dependency_names(metadata, patched))
    print(f"{target}: {before >> 20} MB built, {size(target) >> 20} MB of dependencies kept")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
