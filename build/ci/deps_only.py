#!/usr/bin/env python3
"""Compile only the outside crates of a cargo build, as that build compiles them.

    python3 build/ci/deps_only.py -- <cargo build arguments>

The jobs that save a pull request's compiled dependencies on main need the outside crates only.
This runs the same cargo build with --keep-going and a workspace wrapper (build/ci/deps_only.rs)
that fails every crate of the workspace without compiling it: Cargo builds everything that does
not need one of them, which is every outside crate. The wrapper is in use for the workspace's
crates only, so the outside crates come out as a build without it makes them.

It fails unless cargo failed, every crate that failed is one of the workspace's, and the wrapper
turned each of them away. The cache built from this is checked by Cargo all the same: a crate it
lacks or that does not fit is compiled again.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
WRAPPER = Path(__file__).resolve().with_name("deps_only.rs")
SKIPPED = "deps_only: a workspace crate, not compiled"
FAILED = re.compile(r"^error: could not compile `([^`]+)`")


class Failure(Exception):
    pass


def members(arguments):
    manifest = []
    for index, argument in enumerate(arguments):
        if argument == "--manifest-path" and index + 1 < len(arguments):
            manifest = ["--manifest-path", arguments[index + 1]]
    output = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps", *manifest],
                            cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return {package["name"] for package in json.loads(output)["packages"]}


def build_wrapper(folder):
    program = folder / ("deps_only.exe" if os.name == "nt" else "deps_only")
    subprocess.run(["rustc", "--edition", "2021", "-O", str(WRAPPER), "-o", str(program)], cwd=ROOT, check=True)
    return program


def check(returncode, lines, own):
    failed = [match[1] for match in map(FAILED.match, lines) if match]
    if returncode == 0 or not failed:
        raise Failure("cargo built the workspace's crates: the wrapper was not in use")
    outside = sorted(set(failed) - own)
    if outside:
        raise Failure(f"outside crates failed to compile: {', '.join(outside)}")
    unexpected = [line for line in lines if line.startswith(("error:", "error[")) and not FAILED.match(line)]
    if unexpected:
        raise Failure(f"unexpected cargo error while building outside crates: {unexpected[0]}")
    if returncode != 101:
        raise Failure(f"unexpected cargo exit status: {returncode}")
    skipped = sum(line.strip() == SKIPPED for line in lines)
    if skipped < len(failed):
        raise Failure(f"{len(failed)} workspace crates failed, the wrapper turned away {skipped}")
    return failed


def main(arguments):
    if arguments[:1] != ["--"] or not arguments[1:]:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    cargo_arguments = arguments[1:]
    if cargo_arguments[0] != "build" or any(a == "--keep-going" or a.startswith("--color") for a in cargo_arguments):
        print("error: give the arguments of a cargo build, without --keep-going or --color", file=sys.stderr)
        return 2
    own = members(cargo_arguments)
    with tempfile.TemporaryDirectory() as folder:
        environment = dict(os.environ, RUSTC_WORKSPACE_WRAPPER=str(build_wrapper(Path(folder))))
        # Plain text whatever CARGO_TERM_COLOR says (CI sets always): the check reads cargo's errors.
        process = subprocess.Popen(["cargo", cargo_arguments[0], "--color", "never", "--keep-going",
                                    *cargo_arguments[1:]],
                                   cwd=ROOT, env=environment, stderr=subprocess.PIPE, text=True,
                                   encoding="utf-8", errors="backslashreplace")
        lines = []
        for line in process.stderr:
            lines.append(line.rstrip("\n"))
            if line.strip() != SKIPPED:
                sys.stderr.write(line)
        returncode = process.wait()
    try:
        failed = check(returncode, lines, own)
    except Failure as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(f"==> Compiled the outside crates; left {len(set(failed))} of the workspace's crates uncompiled")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
