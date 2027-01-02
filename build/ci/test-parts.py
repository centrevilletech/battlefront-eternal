#!/usr/bin/env python3
"""Check that the two parts the CI test jobs run in are together the whole cargo test.

    python3 build/ci/test-parts.py check
    python3 build/ci/test-parts.py compare WHOLE PART...

Each platform's test job was one `cargo test` over its crates (build/ci/linux.sh, windows.sh,
linux-arm64.sh). Its parts split that run by the kind of target, never by crate: both parts name the
same packages, so cargo resolves the same features for every crate in both (split by crate, cargo
resolves features over the crates it is given, and about 40 dependencies, sim among them, would be
built with other features than before).

  units      the libraries' unit tests (--lib); CI runs them in shares side by side, each of which
             builds and checks them all (build/ci/run-tests.py --share)
  programs   the programs' unit tests (--bins), the integration tests (--test '*') and the doc tests
             (--doc), which link the libraries as they are built for the programs, and the examples
             built as cargo test builds them (cargo build --profile test --examples, which cargo
             test's own example builds are)

The check reads the targets of the workspace's packages (cargo metadata; it builds nothing) and fails
unless every target that a plain cargo test tests or builds is in exactly one part: a test target,
benchmark or example that a plain cargo test would treat otherwise than its part does (the test
setting of the manifest), or a harness of its own, must be dealt with here first.

compare takes test lists that build/ci/run-tests.py --write-list wrote (one line per test: program,
test name, run or ignored), one of a whole run and one of each part, and fails unless every line of
the whole is in exactly one part and the parts hold no other line.
"""
from collections import Counter
import json
from pathlib import Path
import subprocess
import sys

RUST = Path(__file__).resolve().parents[2] / "rust"


def metadata():
    return json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked",
         "--manifest-path", str(RUST / "Cargo.toml")], check=True, stdout=subprocess.PIPE).stdout)


def covered(target):
    """The part that runs or builds a target as a plain cargo test does, or why none can."""
    kinds = set(target["kind"])
    tested = target.get("test", True)
    if not target.get("harness", True):
        return None, "has no test harness of its own"
    if kinds & {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}:
        if not tested:
            return None, "is a library with test = false"
        return ["units"] + (["programs:doc"] if target.get("doctest", True) else []), ""
    if "bin" in kinds:
        return (["programs"], "") if tested else (None, "is a program with test = false")
    if "test" in kinds:
        # --test '*' takes every integration test, plain cargo test only those with test = true.
        return (["programs"], "") if tested else (None, "is an integration test with test = false")
    if "example" in kinds:
        # Built by both, but tested by a plain cargo test only with test = true.
        return (["programs:example"], "") if not tested else (None, "is an example with test = true")
    if "bench" in kinds:
        return ([], "") if not tested else (None, "is a benchmark with test = true")
    if "custom-build" in kinds:
        return [], ""
    return None, f"is a target of kind {sorted(kinds)}"


def check():
    packages = metadata()["packages"]
    problems = []
    counts = {}
    for package in packages:
        for target in package["targets"]:
            parts, why = covered(target)
            if parts is None:
                problems.append(f"{package['name']} {'/'.join(target['kind'])} {target['name']} {why}:"
                                " the split cannot run it as cargo test did")
                continue
            for part in parts:
                counts[part] = counts.get(part, 0) + 1
    print(f"{len(packages)} crates: " + ", ".join(f"{count} {part}" for part, count in sorted(counts.items())))
    for problem in problems:
        print(f"error: {problem}", file=sys.stderr)
    return 1 if problems else 0


def read_list(path):
    lines = Counter(line for line in Path(path).read_text(encoding="utf-8").splitlines() if line)
    if not lines:
        print(f"error: {path} lists no tests", file=sys.stderr)
    return lines


def compare(whole_path, part_paths):
    whole = read_list(whole_path)
    parts = [read_list(path) for path in part_paths]
    if not whole or not all(parts):
        return 1
    union = sum(parts, Counter())
    problems = [f"{line!r} is {count} times in the whole run" for line, count in whole.items() if count > 1]
    problems += [f"{line!r} is in no part" for line in whole if line not in union]
    problems += [f"{line!r} is {count} times in the parts" for line, count in union.items() if count > 1]
    problems += [f"{line!r} is in a part, not in the whole run" for line in union if line not in whole]
    for problem in problems[:50]:
        print(f"error: {problem}", file=sys.stderr)
    print(f"whole run {sum(whole.values())} tests, parts " + " + ".join(str(sum(part.values())) for part in parts)
          + f": {len(problems)} differences")
    return 1 if problems else 0


def main():
    if sys.argv[1:] == ["check"]:
        return check()
    if len(sys.argv) > 3 and sys.argv[1] == "compare":
        return compare(sys.argv[2], sys.argv[3:])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
