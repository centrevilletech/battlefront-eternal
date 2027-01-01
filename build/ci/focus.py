#!/usr/bin/env python3
"""Run selected Rust test binaries in order. Repeat selectors to batch checks."""
import argparse
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time

WORKSPACE = Path(__file__).resolve().parents[2] / "rust"


class Select(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        count = 2 if option_string == "--test" else 1
        names, filters = values[:count], values[count:]
        if len(names) != count or len(filters) > 1:
            parser.error(f"{option_string} expects {self.help}")
        # Both -p and --test accept globs, which can build many binaries.
        if any(not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_-]*", name) for name in names):
            parser.error("give exact package and target names")
        if filters and (not filters[0].strip() or filters[0].startswith("-")):
            parser.error("give a nonempty test name filter")
        if option_string == "--ui":
            args = ["-p", "bfe-ui", "--features", "game", "--test", names[0]]
        elif option_string == "--test":
            args = ["-p", names[0], "--test", names[1]]
        else:
            args = ["-p", names[0], "--lib"]
        if filters:
            args.extend(["--", filters[0]])
        namespace.selections.append(args)


def run(args):
    command = ["cargo", "test", "--locked", *args]
    print("==>", shlex.join(command), flush=True)
    started = time.monotonic()
    running = passed = None
    # Cargo writes diagnostics to stderr. Stream libtest's stdout and split
    # the timing at harness startup so one Cargo invocation does both jobs.
    with subprocess.Popen(command, cwd=WORKSPACE, stdout=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace") as proc:
        for line in proc.stdout:
            if running is None and re.match(r"^running \d+ tests?$", line):
                running = time.monotonic()
            summary = re.match(r"^test result: ok\. (\d+) passed;", line)
            if summary:
                passed = int(summary[1])
            print(line, end="", flush=True)
    ended = time.monotonic()
    if running is not None:
        print(f"Build {running - started:.2f}s, tests {ended - running:.2f}s", flush=True)
    else:
        print(f"Elapsed {ended - started:.2f}s", flush=True)
    if proc.returncode:
        return proc.returncode if proc.returncode > 0 else 128 - proc.returncode
    if passed is None:
        print("No successful Rust test summary found.", file=sys.stderr)
        return 1
    if not passed:
        print("No tests ran. Check the filter, target and ignored tests.", file=sys.stderr)
        return 1
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.set_defaults(selections=[])
    for option, usage in [("--lib", "PACKAGE [FILTER]"), ("--test", "PACKAGE TARGET [FILTER]"),
                          ("--ui", "TARGET [FILTER] (bfe-ui with the game feature)")]:
        parser.add_argument(option, action=Select, nargs="+", metavar="NAME", help=usage)
    selections = parser.parse_args(argv).selections
    if not selections:
        parser.error("select a target with --lib, --test or --ui")
    for args in selections:
        code = run(args)
        if code:
            return code
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
