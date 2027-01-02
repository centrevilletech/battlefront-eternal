#!/usr/bin/env python3
"""Build a cargo test selection, then run its test programs side by side.

    python3 build/ci/run-tests.py [--jobs N] [--doc] [--share I/N] -- <cargo test arguments> [-- <harness arguments>]

cargo test builds everything, then runs its test programs one after another, and most of them
use one core for most of their time. This runs the same programs, several at a time:

1. cargo test --no-run builds the selection (same arguments: the same features and profile). No
   program starts before it has ended well, so every program and every program a test starts
   (CARGO_BIN_EXE_*) is the one this build made.
2. cargo test runs the selection again with a runner that only notes each program it is given: the
   program, its arguments, folder and environment, exactly as cargo starts it. Nothing is built.
3. The programs run, at most --jobs at once, the longest first (build/ci/test-times.json), with the
   doc tests (cargo test --doc, when cargo test would run them or --doc asks) as one more job.

Programs named there as timed (they measure real time) run first, each alone, with all the cores
(and, for one that mostly waits, threads_per_core test threads for each core).
A program can be run in parts there: one job for each named part, in order, with that part's
filters (test names containing them) less the earlier parts' tests, and one job for the rest
(skipping them all). Its parts must together list its tests each once, ignored as it lists them;
one part can be timed and the others not.
The others then run together: the longest at the ordinary priority, the rest at a lower one. Each
gets RUST_TEST_THREADS (half the cores, at least 2) unless it is set (cargo's environment
otherwise), and counts for as many threads as it has tests to run, up to that; together they stay
within the cores. On Linux the peaks of the programs running (measured, in test-times.json, or a
default) stay within the memory available at the start less a reserve, and nothing new starts
while less than the reserve is left; if memory stays short with nothing running, the run fails.

--share I/N runs one share of the selection, for CI jobs side by side: each builds the same selection
and checks it whole, then divides its programs (and parts) among the N shares by the times in
test-times.json alone, never by anything of its own machine. So every job makes the same division,
and the N shares together run each program once. With fewer programs to run side by side, each gets a
test thread for every core.

The run fails unless the programs cargo built, the programs cargo runs and the test targets the
selection names (cargo metadata) are the same, each once; every program exits 0 with its own last
summary ok and no failure; its tests (--list, --list --ignored) are accounted for exactly by that
summary, and, when its output is captured, by name with the ignored ones as listed; the doc tests
pass, with one summary for each library; and no test at all ran. Each program's output is printed
in one piece when it ends; an error in this script fails the run and never leaves it waiting.
"""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import fnmatch
import json
import math
import os
from pathlib import Path
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time

TIMES = Path(__file__).resolve().parent / "test-times.json"
# A program not in the times yet counts as this long, and one at least this share of the longest
# counts as long.
UNKNOWN_SECONDS = 30.0
LONG_SHARE = 0.4
DOC_KEY = "doc tests"
# Memory to leave free (Linux), in MB, the peak assumed for a program not measured yet, and how long
# memory may stay short with nothing running before the run gives up.
RESERVE_MB = 1500
UNKNOWN_PEAK_MB = 1000
DOC_PEAK_MB = 2500
SHORT_MEMORY_SECONDS = 120
RESULT = re.compile(
    r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out")
OUTCOME = re.compile(r"^test (.+?)(?: - should panic)? \.\.\. (ok|ignored|FAILED)(?:, .*)?$")
DOC_HEADER = re.compile(r"^\s*Doc-tests (\S+)\s*$")
SPLICED = re.compile(r"^test .+? \.\.\. test .+ \.\.\. ")
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
COUNTS = ("passed", "failed", "ignored", "measured", "filtered")
WINDOWS = sys.platform == "win32"
LIBRARY_KINDS = {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}

# cargo test's target selection: with none, cargo test runs the doc tests too.
TARGET_FLAGS = {"--lib", "--bins", "--tests"}
UNSUPPORTED_TARGETS = {"--bin", "--example", "--examples", "--bench", "--benches", "--all-targets"}
# Harness arguments that leave the set of tests as it is, and those that also keep each test's
# output captured (so the harness prints one line per test).
UNFILTERED = {"--nocapture", "--show-output", "-q", "--quiet"}
UNFILTERED_WITH_VALUE = {"--color", "--test-threads", "--format"}


class Failure(Exception):
    """A reason the run cannot be trusted: reported, and the run fails."""


def split_arguments(arguments):
    if "--" in arguments:
        at = arguments.index("--")
        return arguments[:at], arguments[at + 1:]
    return arguments, []


def option_values(arguments, *names):
    """The values of the options `names` (`--name value` or `--name=value`)."""
    values = []
    arguments = list(arguments)
    while arguments:
        argument = arguments.pop(0)
        if argument in names and arguments:
            values.append(arguments.pop(0))
        elif argument.split("=", 1)[0] in names and "=" in argument:
            values.append(argument.split("=", 1)[1])
    return values


def doc_selection(libraries, explicit):
    """The libraries the doc job must run. cargo test --doc runs every selected library's doc tests,
    doctest = false or not, and so does the runner's --doc. A plain cargo test leaves out those with
    doctest = false; a doc job without them would build the others with other features, so the
    runner refuses that selection rather than run doc tests cargo test would not."""
    if explicit:
        return sorted(library for _, library, _ in libraries)
    off = sorted(package for package, _, enabled in libraries if not enabled)
    if off:
        raise Failure(f"{', '.join(off)}: doctest = false in a selection without target flags; this runner"
                      " cannot run the others' doc tests with cargo test's features. Run plain cargo test,"
                      " or pass target flags with or without --doc")
    return sorted(library for _, library, _ in libraries)


def without_targets(arguments):
    """The arguments without their target selection, and the selection."""
    kept, targets = [], []
    arguments = list(arguments)
    while arguments:
        argument = arguments.pop(0)
        name = argument.split("=", 1)[0]
        if name in UNSUPPORTED_TARGETS or argument == "--doc":
            raise Failure(f"{argument}: this runner takes only --lib, --bins, --tests and --test (and its own --doc)")
        if argument in TARGET_FLAGS:
            targets.append((argument, None))
        elif argument == "--test":
            if not arguments:
                raise Failure("--test needs a name")
            targets.append(("--test", arguments.pop(0)))
        elif name == "--test" and "=" in argument:
            targets.append(("--test", argument.split("=", 1)[1]))
        else:
            kept.append(argument)
    return kept, targets


def unfiltered(arguments):
    arguments = list(arguments)
    while arguments:
        argument = arguments.pop(0)
        if argument in UNFILTERED_WITH_VALUE and arguments:
            arguments.pop(0)
        elif argument not in UNFILTERED and argument.split("=", 1)[0] not in UNFILTERED_WITH_VALUE:
            return False
    return True


def captured(arguments):
    return "--nocapture" not in arguments and unfiltered(arguments)


def kind_of(target):
    kinds = set(target["kind"])
    if kinds & LIBRARY_KINDS:
        return "lib"
    return next((kind for kind in ("bin", "test", "bench", "example") if kind in kinds), "/".join(sorted(kinds)))


def cargo_metadata(cargo_args):
    command = ["cargo", "metadata", "--format-version", "1", "--no-deps"]
    command += [argument for argument in cargo_args if argument in ("--locked", "--offline", "--frozen")]
    for manifest in option_values(cargo_args, "--manifest-path"):
        command += ["--manifest-path", manifest]
    return json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)


def expected_programs(metadata, cargo_args):
    """The test programs cargo test runs for these arguments, from the packages' targets alone:
    a Counter of (package id, kind, target name), and the libraries of the selection that can have
    doc tests: (package name, library name, whether its doctest flag leaves them on)."""
    rest, targets = without_targets(cargo_args)
    by_name = {package["name"]: package for package in metadata["packages"]}
    by_id = {package["id"]: package for package in metadata["packages"]}
    specs = option_values(rest, "-p", "--package")
    if "--workspace" in rest or "--all" in rest:
        selected = list(metadata["workspace_members"])
    elif specs:
        selected = []
        for spec in specs:
            name = spec.split("@", 1)[0]
            if any(character in spec for character in "*?[") or name not in by_name:
                raise Failure(f"-p {spec}: not a package of this workspace by name")
            selected.append(by_name[name]["id"])
    else:
        selected = list(metadata.get("workspace_default_members") or metadata["workspace_members"])
    excluded = set(option_values(rest, "--exclude"))
    selected = [package_id for package_id in dict.fromkeys(selected) if by_id[package_id]["name"] not in excluded]

    expected = Counter()
    doc_libraries = []
    flags = {flag for flag, _ in targets}
    patterns = [value for flag, value in targets if flag == "--test"]
    for package_id in selected:
        package = by_id[package_id]
        for target in package["targets"]:
            kind = kind_of(target)
            tested = target.get("test", True)
            if target.get("required-features"):
                raise Failure(f"{package['name']} {kind} {target['name']} has required features: this runner"
                              " cannot tell whether cargo builds it")
            if kind == "lib":
                doc_libraries.append((package["name"], target["name"].replace("-", "_"), target.get("doctest", True)))
            if not targets:
                chosen = tested and kind in ("lib", "bin", "test", "bench", "example")
            else:
                chosen = ("--tests" in flags and tested and kind in ("lib", "bin", "test", "bench", "example"))
                by_flag = (("--lib" in flags and kind == "lib") or ("--bins" in flags and kind == "bin")
                           or (kind == "test" and any(fnmatch.fnmatchcase(target["name"], p) for p in patterns)))
                if by_flag and not tested:
                    raise Failure(f"{package['name']} {kind} {target['name']} has test = false: this runner"
                                  " cannot tell whether cargo tests it when it is named")
                chosen = chosen or by_flag
            if chosen:
                expected[(package_id, kind, target["name"])] += 1
    return expected, sorted(doc_libraries)


def load_times(path):
    if not path.exists():
        return {}, {}, {}, {}, {}
    data = json.loads(path.read_text(encoding="utf-8"))
    return (data.get("seconds", {}), data.get("timed", {}), data.get("peak_mb", {}), data.get("parts", {}),
            data.get("threads_per_core", {}))


def memory_available_mb():
    """MemAvailable on Linux, None elsewhere."""
    try:
        with open("/proc/meminfo", encoding="ascii") as info:
            for line in info:
                if line.startswith("MemAvailable:"):
                    return int(line.split()[1]) // 1024
    except OSError:
        pass
    return None


class Program:
    def __init__(self, key, argv, cwd, env, doc=False, harness=(), part=None, select=()):
        self.key = key
        # A part of a program runs it with a test filter of its own (select) after cargo's
        # arguments: its tests are those the program lists with that filter.
        self.part = part
        self.select = list(select)
        self.label = key if part is None else f"{key} [{part}]"
        self.argv = list(argv) + self.select
        self.cwd = cwd
        self.env = env
        self.doc = doc
        self.harness = list(harness)
        self.output = ""
        self.code = None
        self.seconds = 0.0
        self.counts = dict.fromkeys(COUNTS, 0)
        self.results = 0
        self.low = False
        self.timed = False
        self.problems = []
        self.tests = []
        self.everything = None
        self.ignored = None
        self.whole = None
        self.whole_ignored = None
        self.threads = 1
        self.peak_mb = None
        self.doc_libraries = []

    def problem(self, text):
        self.problems.append(text)

    def prepare(self, test_threads):
        """Before the run: the program's tests (--list, --list --ignored) and the test threads it
        can keep busy (no more than it has tests to run)."""
        self.threads = test_threads
        if self.doc or not unfiltered(self.harness):
            return
        try:
            self.everything, self.ignored = self.listed(*self.select), self.listed("--ignored", *self.select)
            self.whole, self.whole_ignored = ((self.listed(), self.listed("--ignored")) if self.select
                                              else (self.everything, self.ignored))
        except OSError as error:
            self.problem(f"could not list its tests: {error}")
            return
        if self.everything is not None and self.ignored is not None:
            everything, ignored = set(self.everything), set(self.ignored)
            if len(everything) != len(self.everything) or len(ignored) != len(self.ignored):
                self.problem("lists a test twice")
            if not ignored <= everything:
                self.problem(f"lists as ignored tests it does not list: {sorted(ignored - everything)[:5]}")
            runnable = len(set(self.everything) - set(self.ignored))
            self.threads = max(1, min(test_threads, runnable))

    def listed(self, *extra):
        listing = subprocess.run([self.argv[0], "--list", "--format", "terse", *extra], cwd=self.cwd,
                                 env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT, check=False)
        lines = [line for line in listing.stdout.decode("utf-8", errors="replace").splitlines() if line.strip()]
        names = [line[:-len(": test")] for line in lines if line.endswith(": test")]
        if listing.returncode != 0 or len(names) != len(lines):
            self.problem(f"could not list its tests{' --ignored' if extra else ''} (exit {listing.returncode},"
                         f" {len(lines) - len(names)} other lines)")
            return None
        return names

    def start(self, children, children_lock):
        options = {"creationflags": subprocess.BELOW_NORMAL_PRIORITY_CLASS} if self.low and WINDOWS else {}
        with children_lock:
            child = subprocess.Popen(self.argv, cwd=self.cwd, env=self.env, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, **options)
            children.add(child)
        if self.low and not WINDOWS:
            try:
                os.setpriority(os.PRIO_PROCESS, child.pid, 10)
            except OSError:
                pass
        return child

    def run(self, children, children_lock):
        started = time.monotonic()
        child = self.start(children, children_lock)
        try:
            output = child.stdout.read()
        finally:
            child.stdout.close()
            if hasattr(os, "wait4"):
                # The peak memory of the program (and of the programs it started and waited for).
                _, status, usage = os.wait4(child.pid, 0)
                child.returncode = os.waitstatus_to_exitcode(status)
                self.peak_mb = usage.ru_maxrss // (1024 * 1024 if sys.platform == "darwin" else 1024)
            else:
                child.wait()
            with children_lock:
                children.discard(child)
        self.seconds = time.monotonic() - started
        self.code = child.returncode
        self.output = output.decode("utf-8", errors="replace")
        if self.doc:
            self.check_doc()
        else:
            self.check()

    def check(self):
        lines = self.output.splitlines()
        if self.code != 0:
            self.problem(f"exited with {self.code}")
        # A program's own summary is its last: a test that starts a test program of its own (to
        # run a test in a process of its own) prints that program's summary before it.
        summaries = [found for found in map(RESULT.match, lines) if found]
        self.results = len(summaries)
        if not summaries:
            self.problem("printed no test result")
            return
        last = summaries[-1]
        self.counts = dict(zip(COUNTS, map(int, last.groups()[1:])))
        if last.group(1) != "ok" or self.counts["failed"]:
            self.problem(f"its result is {last.group(1)} with {self.counts['failed']} failed")
        if not unfiltered(self.harness):
            return
        everything, ignored = self.everything, self.ignored
        if everything is None or ignored is None:
            if not any("could not list" in problem for problem in self.problems):
                self.problem("its tests were not listed")
            return
        self.tests = [(name, name in set(ignored)) for name in everything]
        ran = self.counts["passed"] + self.counts["failed"] + self.counts["ignored"]
        filtered = len(self.whole) - len(everything) if self.whole is not None else 0
        if (ran != len(everything) or self.counts["ignored"] != len(ignored) or self.counts["filtered"] != filtered
                or self.counts["measured"]):
            self.problem(f"its result ({ran} run, {self.counts['ignored']} ignored, {self.counts['filtered']}"
                         f" filtered out, {self.counts['measured']} measured) is not its list"
                         f" ({len(everything)} tests, {len(ignored)} ignored, {filtered} filtered out)")
        if captured(self.harness):
            # One line per test: every listed test, once or more (a test that runs its own program
            # again prints the line of that run too), ignored exactly when it is listed so.
            outcomes = {}
            for found in map(OUTCOME.match, lines):
                if found:
                    outcomes.setdefault(found.group(1), set()).add(found.group(2))
            wrong = [name for name in everything
                     if outcomes.get(name) != ({"ignored"} if name in set(ignored) else {"ok"})]
            unknown = sorted(set(outcomes) - set(everything))
            if wrong or unknown:
                spliced = [line for line in lines if SPLICED.match(line)]
                self.problem(f"its test lines do not match its list: {len(wrong)} listed tests without"
                             f" their one outcome {wrong[:3]}, {len(unknown)} unlisted {unknown[:3]}"
                             + (f"; {len(spliced)} lines hold another test's line in their middle, as a child"
                                " process writing to this program's output leaves them: the test that"
                                f" starts it should capture its output ({spliced[0][:160]!r})" if spliced else ""))

    def check_doc(self):
        """cargo test --doc: every selected library's doc tests once, each section with exactly one
        passing summary that accounts for its test lines (when the output is captured)."""
        if self.code != 0:
            self.problem(f"cargo exited with {self.code}")
        sections, current = {}, None
        for line in self.output.splitlines():
            line = ANSI.sub("", line)
            header = DOC_HEADER.match(line)
            if header:
                current = header.group(1)
                if current in sections:
                    self.problem(f"ran the doc tests of {current} twice")
                sections[current] = {"summaries": [], "tests": []}
                continue
            found = RESULT.match(line)
            if found:
                if current is None:
                    self.problem(f"a doc test result outside any library: {line.strip()[:120]}")
                else:
                    sections[current]["summaries"].append(found)
                continue
            outcome = OUTCOME.match(line)
            if outcome:
                if current is None or sections[current]["summaries"]:
                    self.problem(f"a doc test line outside a library's tests: {line.strip()[:120]}")
                else:
                    sections[current]["tests"].append((outcome.group(1), outcome.group(2)))
        if sorted(sections) != sorted(self.doc_libraries):
            self.problem(f"ran the doc tests of {len(sections)} libraries, not the {len(self.doc_libraries)}"
                         f" selected: missing {sorted(set(self.doc_libraries) - set(sections))[:5]},"
                         f" others {sorted(set(sections) - set(self.doc_libraries))[:5]}")
        for library, section in sorted(sections.items()):
            if len(section["summaries"]) != 1:
                self.problem(f"{library}: {len(section['summaries'])} doc test results, not one")
                if not section["summaries"]:
                    continue
            summary = section["summaries"][0]
            counts = dict(zip(COUNTS, map(int, summary.groups()[1:])))
            for key in COUNTS:
                self.counts[key] += counts[key]
            self.results += 1
            if summary.group(1) != "ok" or counts["failed"]:
                self.problem(f"{library}: doc test result {summary.group(1)} with {counts['failed']} failed")
            if captured(self.harness):
                states = Counter(state for _, state in section["tests"])
                names = [name for name, _ in section["tests"]]
                if (states["ok"] != counts["passed"] or states["ignored"] != counts["ignored"]
                        or states["FAILED"] != counts["failed"] or len(set(names)) != len(names)):
                    self.problem(f"{library}: its doc test lines ({dict(states)}, {len(names)} names) are not its"
                                 f" result ({counts['passed']} passed, {counts['ignored']} ignored,"
                                 f" {counts['failed']} failed)")
            self.tests += [(f"{library} {name}", state == "ignored") for name, state in section["tests"]]

    @property
    def ok(self):
        return self.code == 0 and self.results >= 1 and not self.problems


class Scheduler:
    """Runs the programs: the timed ones first, each alone, then the others, the longest known
    first, as many at once as the jobs, the cores (test threads) and the memory allow."""

    def __init__(self, programs, jobs, seconds, timed, peaks):
        self.jobs = jobs
        self.seconds = seconds
        self.peaks = peaks
        self.lock = threading.Lock()
        self.wake = threading.Condition(self.lock)
        self.children_lock = threading.Lock()
        self.children = set()
        for program in programs:
            program.timed = program.label in timed
        self.pending = sorted(programs, key=lambda program: (not program.timed, not program.doc,
                                                             -self.seconds.get(program.label, UNKNOWN_SECONDS)))
        self.running = []
        self.done = []
        self.internal = []
        self.total = len(programs)
        self.threads = 0
        self.reserved_mb = 0
        available = memory_available_mb()
        self.budget_mb = None if available is None else available - RESERVE_MB
        self.lowest_mb = available
        self.short_since = None
        # The programs that set the pace: the longest untimed one, and any near it. They run at the
        # ordinary priority (as the timed ones do); the others at a lower one, on the cores left.
        longest = max((value for key, value in seconds.items() if key not in timed), default=0.0)
        self.long = {key for key, value in seconds.items() if value >= LONG_SHARE * longest}

    def need_mb(self, program):
        return self.peaks.get(program.label, DOC_PEAK_MB if program.doc else UNKNOWN_PEAK_MB)

    def _may_start(self, program, available):
        if any(other.timed for other in self.running):
            return False
        if not self.running:
            return available is None or available >= RESERVE_MB
        if program.timed or len(self.running) >= self.jobs or self.threads + program.threads > self.jobs:
            return False
        if self.budget_mb is not None:
            if self.reserved_mb + self.need_mb(program) > self.budget_mb or available < RESERVE_MB:
                return False
        return True

    def _start_ready(self):
        """Starts what may start now (the caller holds the lock)."""
        available = memory_available_mb()
        for program in list(self.pending):
            if not self._may_start(program, available):
                continue
            self.pending.remove(program)
            program.low = not program.doc and not program.timed and program.label not in self.long
            self.running.append(program)
            self.threads += program.threads
            self.reserved_mb += self.need_mb(program)
            try:
                threading.Thread(target=self._body, args=(program,), daemon=True).start()
            except BaseException as error:
                self._release(program)
                program.code = -1
                program.problem(f"internal error: could not start its thread: {error!r}")
                self.internal.append(f"starting {program.label}: {error!r}")
                self.done.append(program)
                self.pending.clear()
                self.wake.notify_all()
                return

    def _release(self, program):
        if program in self.running:
            self.running.remove(program)
            self.threads -= program.threads
            self.reserved_mb -= self.need_mb(program)

    def _body(self, program):
        try:
            program.run(self.children, self.children_lock)
        except BaseException as error:  # Anything: the program fails, the run goes on and ends.
            program.code = program.code if program.code not in (None, 0) else -1
            program.problem(f"internal error while running it: {error!r}")
            with self.lock:
                self.internal.append(f"{program.label}: {error!r}")
        finally:
            with self.wake:
                self._release(program)
                self.done.append(program)
                try:
                    report(program, len(self.done), self.total)
                except BaseException as error:
                    self.internal.append(f"reporting {program.label}: {error!r}")
                try:
                    self._start_ready()
                except BaseException as error:
                    self.internal.append(f"starting programs: {error!r}")
                    self.pending.clear()
                self.wake.notify_all()

    def run(self):
        with self.wake:
            self._start_ready()
            while self.pending or self.running:
                self.wake.wait(timeout=1.0)
                available = memory_available_mb()
                if available is not None:
                    self.lowest_mb = min(self.lowest_mb, available)
                if self.pending and not self.running:
                    if available is not None and available < RESERVE_MB:
                        self.short_since = self.short_since or time.monotonic()
                        if time.monotonic() - self.short_since > SHORT_MEMORY_SECONDS:
                            self.internal.append(f"memory stayed under {RESERVE_MB} MB for"
                                                 f" {SHORT_MEMORY_SECONDS}s with nothing running:"
                                                 f" {len(self.pending)} programs not run")
                            self.pending.clear()
                            break
                    else:
                        self.short_since = None
                    self._start_ready()
        return self.done

    def kill(self):
        # Without the lock: a signal can arrive while this thread holds it.
        for child in list(self.children):
            try:
                child.kill()
            except OSError:
                pass


def report(program, index, total):
    counts = program.counts
    state = "ok" if program.ok else "FAILED"
    print(f"\n==> [{index}/{total}] {program.label}: {state} in {program.seconds:.1f}s "
          f"({counts['passed']} passed, {counts['failed']} failed, {counts['ignored']} ignored"
          f"{', at low priority' if program.low else ''}"
          f"{f', {program.peak_mb} MB at most' if program.peak_mb is not None else ''})")
    print(f"     {shlex.join(program.argv)}")
    sys.stdout.write(program.output)
    if program.output and not program.output.endswith("\n"):
        sys.stdout.write("\n")
    for problem in program.problems:
        print(f"error: {program.label}: {problem}")
    sys.stdout.flush()


def build(cargo_args):
    """cargo test --no-run: every test program it built, by executable, with its target."""
    command = ["cargo", "test", *cargo_args, "--no-run", "--message-format=json-render-diagnostics"]
    print("==>", shlex.join(command), flush=True)
    built, problems, finished = {}, [], None
    with subprocess.Popen(command, stdout=subprocess.PIPE, text=True, encoding="utf-8",
                          errors="replace") as cargo:
        for line in cargo.stdout:
            try:
                message = json.loads(line)
            except ValueError:
                problems.append(f"cargo printed a line that is no message: {line.strip()[:200]!r}")
                continue
            reason = message.get("reason")
            if reason == "build-finished":
                finished = message.get("success")
            if reason != "compiler-artifact" or not message.get("profile", {}).get("test"):
                continue
            executable = message.get("executable")
            if not executable:
                problems.append(f"the test build of {message['target']['name']} has no program")
                continue
            path = os.path.normcase(os.path.realpath(executable))
            if path in built:
                problems.append(f"cargo reported {executable} twice")
            built[path] = (message["package_id"], kind_of(message["target"]), message["target"]["name"])
    if cargo.returncode != 0:
        raise Failure(f"cargo test --no-run exited with {cargo.returncode}")
    if finished is not True:
        raise Failure("cargo test --no-run did not report a finished build")
    if problems:
        raise Failure("; ".join(problems[:10]))
    return built


def record(path, argv):
    """The cargo runner of the noting pass: notes the program it is given and returns."""
    with open(path, "a", encoding="utf-8") as out:
        out.write(json.dumps({"argv": argv, "cwd": os.getcwd(), "env": dict(os.environ)}) + "\n")
    return 0


def recorded_runs(cargo_args, harness_args):
    """How cargo test starts each program: it is given to a runner that notes it and returns."""
    rest, targets = without_targets(cargo_args)
    selection = [part for flag, value in targets for part in (flag, value) if part is not None]
    if not targets:
        selection = ["--tests"]  # The programs of a plain cargo test; its doc tests run apart.
    handle, records = tempfile.mkstemp(prefix="bfe-tests-", suffix=".jsonl")
    os.close(handle)
    runner = [sys.executable, "-S", str(Path(__file__).resolve()), "--record", records]
    command = ["cargo", "test", *rest, *selection, "--no-fail-fast",
               "--config", f"target.'cfg(all())'.runner={json.dumps(runner)}",
               *(["--", *harness_args] if harness_args else [])]
    print("==>", shlex.join(command), flush=True)
    try:
        noted = subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=False)
        if noted.returncode != 0:
            sys.stdout.write(noted.stderr.decode("utf-8", errors="replace"))
            raise Failure(f"the noting pass of cargo test exited with {noted.returncode}")
        with open(records, encoding="utf-8") as lines:
            return [json.loads(line) for line in lines if line.strip()]
    finally:
        os.unlink(records)


def inventory(metadata, expected, built, runs):
    """The programs to run. Fails unless cargo's build, cargo's runs and the metadata agree."""
    names = {package["id"]: package["name"] for package in metadata["packages"]}
    problems, programs = [], []
    ran = Counter()
    for run in runs:
        path = os.path.normcase(os.path.realpath(run["argv"][0]))
        target = built.get(path)
        if target is None:
            problems.append(f"cargo runs {run['argv'][0]}, which this build did not report")
            continue
        ran[path] += 1
        if ran[path] == 1:
            package_id, kind, name = target
            programs.append(Program(f"{names.get(package_id, package_id)} {kind} {name}", run["argv"],
                                    run["cwd"], run["env"], harness=run["argv"][1:]))
    problems += [f"cargo runs {path} {count} times" for path, count in ran.items() if count > 1]
    problems += [f"cargo built {built[path][2]} and does not run it" for path in built if path not in ran]
    got = Counter(built.values())
    for key in sorted(set(got) | set(expected)):
        if got[key] != expected[key]:
            problems.append(f"{names.get(key[0], key[0])} {key[1]} {key[2]}: built {got[key]} times,"
                            f" the selection names it {expected[key]} times")
    print(f"==> {sum(expected.values())} test programs selected, {len(built)} built, {len(runs)} run by cargo:"
          f" {len(problems)} differences", flush=True)
    if problems:
        raise Failure("; ".join(problems[:20]))
    return programs


def split_parts(programs, parts):
    """A program named in the parts (test-times.json) runs as one job per part, each with its
    filters less those of the parts before it, and one more, the rest, that skips them all; unless
    the harness arguments filter."""
    known = {program.key for program in programs}
    for key, named in parts.items():
        filters = [text for texts in named.values() for text in texts]
        if (not named or "rest" in named or not all(texts for texts in named.values())
                or not all(isinstance(text, str) and text and not text.startswith("-") for text in filters)):
            raise Failure(f"the parts of {key} in the times are not named filters: {named!r}")
        if key not in known:
            print(f"==> {key} (in parts) is not in this selection", flush=True)
    split = []
    for program in programs:
        named = parts.get(program.key)
        if program.doc or not named or not unfiltered(program.harness):
            split.append(program)
            continue
        # In order: each part skips the filters of the parts before it, and the rest skips them all.
        skips = []
        for part, texts in [*named.items(), ("rest", [])]:
            split.append(Program(program.key, program.argv, program.cwd, program.env, harness=program.harness,
                                 part=part, select=[*texts, *skips]))
            skips += [word for text in texts for word in ("--skip", text)]
    return split


def check_parts(programs):
    """The parts of a program together list every test it lists, each once, ignored as it lists it."""
    problems = []
    groups = {}
    for program in programs:
        if program.part is not None:
            groups.setdefault(program.key, []).append(program)
    for key, group in sorted(groups.items()):
        lists = [(program.everything, program.ignored, program.whole, program.whole_ignored) for program in group]
        if any(value is None for row in lists for value in row):
            problems.append(f"{key}: its parts could not all be listed")
            continue
        whole, whole_ignored = group[0].whole, group[0].whole_ignored
        if any(program.whole != whole or program.whole_ignored != whole_ignored for program in group):
            problems.append(f"{key}: it listed its tests differently for different parts")
            continue
        held = Counter(name for program in group for name in program.everything)
        twice = sorted(name for name, count in held.items() if count > 1)
        missing = sorted(set(whole) - set(held))
        other = sorted(set(held) - set(whole))
        ignored = sorted(name for program in group for name in program.ignored)
        empty = [program.part for program in group if program.part != "rest" and not program.everything]
        if empty:
            problems.append(f"{key}: its parts {empty} hold no test (the filters in the times are stale)")
        if twice or missing or other or ignored != sorted(whole_ignored):
            problems.append(f"{key}: its parts ({', '.join(program.part for program in group)}) are not its tests"
                            f" each once: {len(twice)} in two parts {twice[:3]}, {len(missing)} in none"
                            f" {missing[:3]}, {len(other)} not its own {other[:3]}"
                            + ("" if ignored == sorted(whole_ignored) else ", ignored differently"))
        else:
            print(f"==> {key}: {len(whole)} tests in {len(group)} parts, "
                  + ", ".join(f"{program.part} {len(program.everything)}" for program in group), flush=True)
    return problems


def share_of(text):
    """I and N of --share I/N."""
    match = re.fullmatch(r"([1-9][0-9]?)/([1-9][0-9]?)", text)
    if not match or int(match[1]) > int(match[2]):
        raise argparse.ArgumentTypeError(f"{text!r} is not I/N with I from 1 to N")
    return int(match[1]), int(match[2])


def check_times(path, seconds):
    """Every share must divide alike, so a division needs the times file itself and real numbers in it:
    a file missing on one machine, or a number that has no order, would divide otherwise unnoticed."""
    if not path.is_file():
        raise Failure(f"the shares are divided by {path}, which is not there")
    wrong = sorted(label for label, value in seconds.items()
                   if type(value) not in (int, float) or not math.isfinite(value) or value < 0)
    if wrong:
        raise Failure(f"{path.name} gives no usable seconds for {', '.join(wrong[:5])}")


def divide(programs, count, seconds, timed):
    """The programs in `count` shares of about the same work: the most work first, each to the share
    with the least so far. Only names and the times file decide, so each job divides them alike. A
    timed program holds every core while it runs, the others two test threads (as they were measured)."""
    def work(program):
        return seconds.get(program.label, UNKNOWN_SECONDS) * (2 if program.label in timed else 1)
    shares = [[] for _ in range(count)]
    held = [0.0] * count
    for program in sorted(programs, key=lambda program: (-work(program), program.label)):
        at = held.index(min(held))
        shares[at].append(program)
        held[at] += work(program)
    return shares


def doc_program(cargo_args, harness_args, libraries):
    rest, _ = without_targets(cargo_args)
    # Cargo's headers plain, whatever colour the job asks for (CI asks for colour).
    argv = ["cargo", "test", *rest, "--doc", "--no-fail-fast", "--color", "never",
            *(["--", *harness_args] if harness_args else [])]
    program = Program(DOC_KEY, argv, os.getcwd(), dict(os.environ, CARGO_TERM_COLOR="never"), doc=True,
                      harness=harness_args)
    program.doc_libraries = libraries
    return program


def main():
    if len(sys.argv) > 2 and sys.argv[1] == "--record":
        return record(sys.argv[2], sys.argv[3:])
    try:  # A console that cannot show a character shows an escape, not an error.
        sys.stdout.reconfigure(errors="backslashreplace")
        sys.stderr.reconfigure(errors="backslashreplace")
    except (AttributeError, ValueError):
        pass
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--jobs", type=int, default=0, help="programs at once (default: the available cores)")
    parser.add_argument("--times", type=Path, default=TIMES, help="expected seconds per program and the timed ones")
    parser.add_argument("--write-times", type=Path, help="write the measured seconds and peaks of every program here")
    parser.add_argument("--doc", action="store_true",
                        help="run the doc tests of every selected library too (as cargo test --doc does, doctest = false"
                             " or not)")
    parser.add_argument("--share", type=share_of, metavar="I/N",
                        help="run only share I of the N the programs are divided into (the times file decides)")
    parser.add_argument("--write-list", type=Path,
                        help="write every test of every program (program, test, ignored or run) here, sorted")
    parser.add_argument("rest", nargs=argparse.REMAINDER)
    options = parser.parse_args()
    rest = options.rest[1:] if options.rest[:1] == ["--"] else options.rest
    cargo_args, harness_args = split_arguments(rest)
    if options.jobs < 0:
        parser.error("--jobs must be 0 (the available cores) or more")
    try:
        jobs = options.jobs or len(os.sched_getaffinity(0))
    except AttributeError:
        jobs = options.jobs or os.cpu_count() or 1
    seconds, timed, peaks, parts, per_core = load_times(options.times)
    started = time.monotonic()
    scheduler = None

    def stop(signum, _frame):
        if scheduler:
            scheduler.kill()
        sys.stdout.flush()
        os._exit(128 + signum)
    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)

    try:
        if options.share:
            check_times(options.times, seconds)
        metadata = cargo_metadata(cargo_args)
        expected, doc_libraries = expected_programs(metadata, cargo_args)
        _, targets = without_targets(cargo_args)
        if not targets or options.doc:
            doc_libraries = doc_selection(doc_libraries, explicit=options.doc)
        built = build(cargo_args)
        print(f"\n==> Built in {time.monotonic() - started:.0f}s", flush=True)
        programs = split_parts(inventory(metadata, expected, built, recorded_runs(cargo_args, harness_args)), parts)
        if (not targets or options.doc) and doc_libraries:
            programs.append(doc_program(cargo_args, harness_args, doc_libraries))
    except (Failure, subprocess.CalledProcessError, OSError, ValueError, KeyError) as error:
        print(f"error: {error}", flush=True)
        return 1
    # Test threads: the timed programs have the cores to themselves; each other program gets
    # RUST_TEST_THREADS (half the cores, at least 2: a test that names its thread needs one of its
    # own) unless it is set, and counts as no more threads than it has tests to run.
    # A timed program that mostly waits can be given more threads for each core (threads_per_core).
    # In a share the long programs are too few to fill the cores two threads each.
    test_threads = jobs if options.share and options.share[1] > 1 else max(2, jobs // 2)
    if not isinstance(per_core, dict):
        print("error: threads_per_core must map timed program names to positive integers")
        return 1
    untimed = sorted(set(per_core) - set(timed))
    if untimed or not all(type(value) is int and value >= 1 for value in per_core.values()):
        print(f"error: threads_per_core in the times names programs that are not timed, or no whole"
              f" number of threads: {untimed or per_core}")
        return 1
    threads_of = {}
    for program in programs:
        if program.doc:
            continue
        if program.label in timed:
            threads_of[program.label] = jobs * per_core.get(program.label, 1)
            if program.label in per_core and "RUST_TEST_THREADS" not in program.env:
                program.env = dict(program.env, RUST_TEST_THREADS=str(threads_of[program.label]))
        elif "RUST_TEST_THREADS" not in program.env:
            program.env = dict(program.env, RUST_TEST_THREADS=str(test_threads))
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        list(pool.map(lambda program: program.prepare(threads_of.get(program.label, test_threads)), programs))
    problems = check_parts(programs)
    if options.share:
        # Another share's program is not run here, so what is wrong with its list is told now.
        problems += [f"{program.label}: {problem}" for program in programs for problem in program.problems]
    if problems:
        for problem in problems:
            print(f"error: {problem}")
        return 1
    if options.share:
        index, count = options.share
        shares = divide(programs, count, seconds, timed)
        for number, share in enumerate(shares, 1):
            print(f"==> Share {number} of {count}{' (this run)' if number == index else ''}: "
                  + (", ".join(program.label for program in share) or "no program"), flush=True)
        programs = shares[index - 1]
        if not programs:
            print(f"error: share {index} of {count} holds no program")
            return 1

    built_at = time.monotonic()
    scheduler = Scheduler(programs, jobs, seconds, timed, peaks)
    done = scheduler.run()
    ran = time.monotonic()

    failed = [program for program in done if not program.ok]
    totals = dict.fromkeys(COUNTS, 0)
    doc = dict.fromkeys(COUNTS, 0)
    for program in done:
        for key in COUNTS:
            # A part's filtered out tests are its program's other parts': not counted twice.
            if not (key == "filtered" and program.part is not None):
                (doc if program.doc else totals)[key] += program.counts[key]
    print("\n==> Slowest programs")
    for program in sorted(done, key=lambda program: -program.seconds)[:12]:
        print(f"  {program.seconds:7.1f}s  {program.label}")
    measured = [program for program in done if program.peak_mb is not None]
    if measured:
        print("==> Most memory: " + ", ".join(f"{program.label} {program.peak_mb} MB" for program in
                                             sorted(measured, key=lambda program: -program.peak_mb)[:5]))
    if scheduler.lowest_mb is not None:
        print(f"==> Lowest memory available while running: {scheduler.lowest_mb} MB")
    unknown = [program.label for program in done if program.label not in seconds]
    if unknown:
        print(f"\n==> Not yet in {options.times.name}: {', '.join(sorted(unknown))}")
    print(f"\n==> {sum(not program.doc for program in done)} test programs in"
          f" {ran - built_at:.0f}s after the build: " + ", ".join(f"{totals[key]} {key}" for key in COUNTS))
    print("==> Doc tests: " + ", ".join(f"{doc[key]} {key}" for key in COUNTS))
    print("==> All: " + ", ".join(f"{totals[key] + doc[key]} {key}" for key in COUNTS)
          + f" in {time.monotonic() - started:.0f}s", flush=True)
    if options.write_times:
        options.write_times.write_text(json.dumps({
            "seconds": {program.label: round(program.seconds, 1) for program in done},
            "peak_mb": {program.label: program.peak_mb for program in done if program.peak_mb is not None},
        }, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    if options.write_list:
        rows = sorted(f"{program.key}\t{name}\t{'ignored' if ignored else 'run'}"
                      for program in done for name, ignored in program.tests)
        options.write_list.write_text("".join(row + "\n" for row in rows), encoding="utf-8")
    status = 0
    if not any(totals[key] + doc[key] for key in ("passed", "failed", "ignored")):
        print("\nerror: no test ran (do the arguments select any?)")
        status = 1
    if len(done) != len(programs):
        print(f"\nerror: {len(programs) - len(done)} programs did not run")
        status = 1
    for text in scheduler.internal:
        print(f"\nerror: internal: {text}")
        status = 1
    if failed:
        print("\nerror: these test programs failed: " + ", ".join(program.label for program in failed))
        status = 1
    sys.stdout.flush()
    return status


if __name__ == "__main__":
    sys.exit(main())
