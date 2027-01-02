#!/usr/bin/env python3
"""Run the tests that need game data, for the data this machine has.

    BFE_CONTENT_DIR=... BFE_SWBF2_CONTENT=... python3 build/ci/data-tests.py [--list] [--package NAME]

A test that needs files the repository cannot hold is ignored with the variable to set, as in
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]. This finds every such test, keeps
those whose variables are all set, and runs exactly them (cargo test -- --ignored --exact), package
by package. It fails when a test fails, when a test it found was not built, or when a variable that
is set selected no test that ran. --list prints what it would run.
"""
import argparse
from collections import Counter, defaultdict
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = "rust/Cargo.toml"
IGNORE = re.compile(r'#\[ignore\s*=\s*"(requires [^"]*)"\]')
FUNCTION = re.compile(r"\bfn\s+([A-Za-z0-9_]+)")
VARIABLE = re.compile(r"\bBFE_[A-Z0-9_]+\b")
OUTCOME = re.compile(r"^test (\S+) \.\.\. (ok|FAILED)$", re.M)


def found(root=ROOT):
    """[(folder, function, [variables])] for every test ignored until a variable is set."""
    tests = []
    for source in sorted((root / "rust").glob("*/**/*.rs")):
        if "target" in source.relative_to(root / "rust").parts:
            continue
        text = source.read_text(encoding="utf-8", errors="replace")
        for ignore in IGNORE.finditer(text):
            variables = sorted(set(VARIABLE.findall(ignore.group(1))))
            function = FUNCTION.search(text, ignore.end())
            if variables and function:
                folder = source.relative_to(root).parts[:2]
                tests.append(("/".join(folder), function.group(1), variables))
    return tests


def chosen(tests, environment):
    """The tests whose variables are all set, and the variables that are set."""
    given = {v for _, _, variables in tests for v in variables if environment.get(v)}
    return [t for t in tests if all(v in given for v in t[2])], given


def cargo(*arguments, capture=True):
    command = ["cargo", "test", "--manifest-path", MANIFEST, "--locked", *arguments]
    print("+", " ".join(command), flush=True)
    if not capture:
        return subprocess.run(command, cwd=ROOT).returncode, ""
    result = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, text=True)
    return result.returncode, result.stdout


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--list", action="store_true", help="print the tests the variables select")
    parser.add_argument("--package", action="append", default=[], help="only this package's tests (repeatable)")
    options = parser.parse_args(argv)
    tests = found()
    everything = sorted({v for _, _, variables in tests for v in variables})
    if not any(os.environ.get(v) for v in everything):
        print("error: set one of " + ", ".join(everything), file=sys.stderr)
        return 2
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--manifest-path", MANIFEST, "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT))
    packages = {Path(p["manifest_path"]).resolve().parent.relative_to(ROOT).as_posix(): p["name"]
                for p in metadata["packages"]}
    if options.package:
        for name in options.package:
            if name not in packages.values():
                parser.error(f"unknown package: {name}")
        tests = [t for t in tests if packages[t[0]] in options.package]
    selected, given = chosen(tests, os.environ)
    by_package = defaultdict(list)
    for folder, function, variables in selected:
        by_package[packages[folder]].append((function, variables))
    for name in options.package:
        if not by_package.get(name):
            parser.error(f"no eligible data tests for {name}")
    if not selected:
        parser.error("no data tests match the supplied variables")
    if options.list:
        for package, functions in sorted(by_package.items()):
            for function, variables in functions:
                print(package, function, " ".join(variables))
        return 0
    failed, ran = [], defaultdict(int)
    for package, functions in sorted(by_package.items()):
        status, listing = cargo("-p", package, "--", "--ignored", "--list")
        if status:
            failed.append(f"{package}: cargo test --list exited {status}")
            continue
        names = [line[:-len(": test")] for line in listing.splitlines() if line.endswith(": test")]
        wanted = Counter(function for function, _ in functions)
        exact = sorted(n for n in names if n.rsplit("::", 1)[-1] in wanted)
        listed = Counter(n.rsplit("::", 1)[-1] for n in exact)
        ambiguous = sorted(f for f, count in wanted.items() if count != 1)
        if ambiguous:
            failed.append(f"{package}: ambiguous source test names: {', '.join(ambiguous)}")
            continue
        missing = sorted(f for f in wanted if f not in listed)
        if missing:
            failed.append(f"{package}: not built here: {', '.join(missing)}")
        # Another ignored test of the same name would run too: name it and stop.
        doubled = sorted(f for f in listed if listed[f] > wanted[f])
        if doubled:
            failed.append(f"{package}: more ignored tests than found are named {', '.join(doubled)}")
            continue
        if not exact:
            continue
        # Every program, even after one fails: each selected test gives its own result.
        status, output = cargo("-p", package, "--no-fail-fast", "--", "--ignored", "--exact", *exact)
        sys.stdout.write(output)
        outcomes = dict(OUTCOME.findall(output))
        bad = sorted(n for n in exact if outcomes.get(n) == "FAILED")
        if bad:
            failed.append(f"{package}: failed: {', '.join(bad)}")
        elif status:
            failed.append(f"{package}: cargo test exited {status}")
        unrun = sorted(n for n in exact if n not in outcomes)
        if unrun:
            failed.append(f"{package}: did not run: {', '.join(unrun)}")
        variables_of = dict(functions)
        for name in exact:
            if outcomes.get(name):
                for variable in variables_of[name.rsplit("::", 1)[-1]]:
                    ran[variable] += 1
    for variable in sorted(given):
        print(f"{variable}: {ran[variable]} tests ran")
        if ran[variable] == 0:
            needed = sorted({v for _, _, vs in tests if variable in vs for v in vs} - given)
            failed.append(f"{variable} is set and no test that needs it ran"
                          + (f" (they also need {', '.join(needed)})" if needed else ""))
    for problem in failed:
        print("error:", problem, file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
