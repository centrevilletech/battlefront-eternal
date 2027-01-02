"""Tests of build/ci/run-tests.py against a stand-in cargo and stand-in test programs.

Each case makes cargo, or a test program, answer in one wrong way, and the runner must fail (or,
for the good cases, pass), promptly. The stand-ins are shebang scripts, so these run on POSIX. The
scheduler's limits are tested in this process, with programs that only wait.
"""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
from unittest import mock

RUNNER = Path(__file__).resolve().parents[1] / "build" / "ci" / "run-tests.py"


def runner_module():
    spec = importlib.util.spec_from_file_location("run_tests", RUNNER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

CARGO = r'''
args = sys.argv[1:]
here = os.path.dirname(os.path.abspath(__file__))
programs = {"omit": ["a"], "duplicate": ["a", "a", "b"], "unexpected": ["a", "b", "c"], "no-artifacts": []}.get(case, ["a", "b"])
def artifact(name):
    return dict(reason="compiler-artifact", package_id="p 1.0", executable=os.path.join(here, name),
                profile={"test": True}, target=dict(name=name, kind=["test"]))
if args[0] == "metadata":
    targets = [dict(name="p", kind=["lib"], test=False, doctest=True)]
    targets += [dict(name=name, kind=["test"], test=True, doctest=False) for name in ("a", "b")]
    print(json.dumps(dict(packages=[dict(id="p 1.0", name="p", version="1.0.0", targets=targets,
                                         manifest_path=os.path.join(here, "Cargo.toml"))],
                          workspace_members=["p 1.0"], workspace_default_members=["p 1.0"],
                          target_directory=here)))
elif "--no-run" in args:
    if case == "unreadable":
        print("Compiling p")
    for name in programs:
        print(json.dumps(artifact(name)), flush=True)
    if case == "late":
        time.sleep(0.5)
        sys.exit(101)
    if case != "unfinished":
        print(json.dumps(dict(reason="build-finished", success=True)))
elif "--doc" in args:
    # Cargo colours its headers when asked to, as CI asks: the reset lands inside the header.
    sys.stdout.reconfigure(line_buffering=True)  # Cargo's headers and rustdoc's lines in their order.
    never = "--color" in args and args[args.index("--color") + 1] == "never"
    colour = case == "doc-ansi" or (os.environ.get("CARGO_TERM_COLOR") == "always" and not never)
    summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
    if case == "doc-stray":
        print(summary)
    if case != "doc-missing":
        sys.stderr.write("\x1b[1m\x1b[92m   Doc-tests\x1b[0m p\n" if colour else "   Doc-tests p\n")
    print("running 1 test")
    if case != "doc-no-lines":
        print("test src/lib.rs - f (line 3) ... ok")
    print("\n" + summary)
    if case == "doc-twice":
        print(summary)
    sys.exit(101 if case == "doc-failure" else 0)
else:
    config = args[args.index("--config") + 1]
    runner = json.loads(config.split("=", 1)[1])
    harness = args[args.index("--") + 1:] if "--" in args else []
    noted = ["a", "b", "c"] if case == "noted-extra" else sorted(set(programs))
    for name in noted:
        subprocess.run([*runner, os.path.join(here, name), *harness], cwd=here, check=True,
                       env=dict(os.environ, CARGO_PKG_NAME="p", CARGO_BIN_EXE_p=os.path.join(here, "p")))
'''

PROGRAM = r'''
here = os.path.dirname(os.path.abspath(__file__))
if "--list" in sys.argv:
    if case == "no-list" and os.path.basename(__file__) == "b":
        sys.exit(17)
    if "--ignored" in sys.argv:
        print("three: test" if case == "unlisted" else "two: test")
    else:
        print("one: test\ntwo: test")
    sys.exit()
with open(os.path.join(here, "ran"), "a") as ran:
    ran.write(os.path.basename(__file__) + "\n")
if case == "threads":
    with open(os.path.join(here, "threads"), "a") as threads:
        threads.write(f"{os.path.basename(__file__)} {os.environ.get('RUST_TEST_THREADS')}\n")
if case == "encoding":
    sys.stdout.flush()
    sys.stdout.buffer.write("\u2192 arrow\n".encode())
    sys.stdout.buffer.flush()
if case == "missing-summary":
    sys.exit()
if case == "nested":
    print("running 1 test\ntest one ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out")
lines = {"spliced": ["test one ... test one ... ok", "ok", "test two ... ignored"],
         "swap": ["test one ... ignored", "test two ... ok"],
         "double": ["test one ... ok", "test one ... ok"]}.get(case, ["test one ... ok", "test two ... ignored"])
print("running 2 tests\n" + "\n".join(lines) + "\n")
if case == "bad-summary":
    print("test result: FAILED. 0 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s")
else:
    print("test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s")
sys.exit(101 if case == "nonzero" else 0)
'''

# A test program with libtest's filters: names containing a filter, less those containing a --skip.
# In the parts-both case it lists one test whatever the filter; in parts-none it skips one more.
PARTS_PROGRAM = r'''
here = os.path.dirname(os.path.abspath(__file__))
names, ignored = ["m::played::x", "m::played::y", "m::other", "m::more"], {"m::played::y"}
args, filters, skips = sys.argv[1:], [], []
while args:
    arg = args.pop(0)
    if arg == "--skip":
        skips.append(args.pop(0))
    elif arg in ("--format", "--test-threads", "--color"):
        args.pop(0)
    elif not arg.startswith("-"):
        filters.append(arg)
chosen = [name for name in names if (not filters or any(f in name for f in filters)) and not any(f in name for f in skips)]
if case == "parts-both" and filters:
    chosen.append("m::other")
if case == "parts-none" and skips:
    chosen.remove("m::more")
if "--list" in sys.argv:
    print("\n".join(f"{name}: test" for name in chosen if "--ignored" not in sys.argv or name in ignored))
    sys.exit()
with open(os.path.join(here, "ran"), "a") as ran:
    ran.write(" ".join(sys.argv[1:]) + "\n")
print(f"running {len(chosen)} tests")
for name in chosen:
    print(f"test {name} ... {'ignored' if name in ignored else 'ok'}")
done = sum(name not in ignored for name in chosen)
print(f"\ntest result: ok. {done} passed; 0 failed; {len(chosen) - done} ignored; 0 measured;"
      f" {len(names) - len(chosen)} filtered out; finished in 0.00s")
'''


def script(path, body, case):
    path.write_text("#!" + sys.executable + "\nimport json, os, subprocess, sys, time\ncase = "
                    + repr(case) + "\n" + textwrap.dedent(body), encoding="utf-8")
    path.chmod(0o755)


class _Keep:
    """A TemporaryDirectory stand-in for a folder the test made and cleans up itself."""

    def __init__(self, folder):
        self.folder = folder

    def __enter__(self):
        return str(self.folder)

    def __exit__(self, *_):
        return False


class RunnerTests(unittest.TestCase):
    def run_case(self, case, *extra, env=None, harness=(), times=None):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        script(folder / "cargo", CARGO, case)
        for name in ("a", "b", "c"):
            script(folder / name, PARTS_PROGRAM if case.startswith("parts") and name == "b" else PROGRAM, case)
        if case == "cannot-start":
            (folder / "b").chmod(0o644)
        (folder / "test-times.json").write_text(json.dumps(times or {}), encoding="utf-8")
        environment = dict(os.environ, PATH=str(folder) + os.pathsep + os.environ["PATH"], **(env or {}))
        if "RUST_TEST_THREADS" not in (env or {}):
            environment.pop("RUST_TEST_THREADS", None)  # A builder's own setting would win.
        result = subprocess.run(
            [sys.executable, str(RUNNER), "--jobs", "2", "--times", str(folder / "test-times.json"),
             "--write-list", str(folder / "list"), *extra, "--", "--locked", *(["--", *harness] if harness else [])],
            cwd=folder, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        output = result.stdout.decode("utf-8", errors="replace")
        ran = (folder / "ran").read_text().split() if (folder / "ran").exists() else []
        listed = (folder / "list").read_text() if (folder / "list").exists() else ""
        return result.returncode, output, ran, listed

    def assert_fails(self, case, says):
        code, output, _, _ = self.run_case(case)
        self.assertEqual(code, 1, output)
        self.assertIn(says, output)

    def test_a_good_run_passes_and_lists_every_test_and_doc_test(self):
        code, output, ran, listed = self.run_case("good")
        self.assertEqual(code, 0, output)
        self.assertEqual(sorted(ran), ["a", "b"])
        self.assertIn("==> All: 3 passed, 0 failed, 2 ignored", output)
        self.assertEqual(listed.splitlines(), [
            "doc tests\tp src/lib.rs - f (line 3)\trun",
            "p test a\tone\trun", "p test a\ttwo\tignored", "p test b\tone\trun", "p test b\ttwo\tignored"])

    def test_a_nested_summary_before_the_programs_own_passes(self):
        code, output, _, _ = self.run_case("nested")
        self.assertEqual(code, 0, output)

    def test_no_program_starts_before_the_build_has_ended_well(self):
        code, output, ran, _ = self.run_case("late")
        self.assertEqual(code, 1, output)
        self.assertEqual(ran, [])
        self.assertIn("cargo test --no-run exited with 101", output)

    def test_a_build_that_reports_no_end_fails(self):
        self.assert_fails("unfinished", "did not report a finished build")

    def test_a_line_from_cargo_that_is_no_message_fails(self):
        self.assert_fails("unreadable", "no message")

    def test_a_missing_program_fails(self):
        self.assert_fails("omit", "the selection names it 1 times")

    def test_a_program_reported_twice_fails(self):
        self.assert_fails("duplicate", "twice")

    def test_a_program_the_selection_does_not_name_fails(self):
        self.assert_fails("unexpected", "the selection names it 0 times")

    def test_a_program_cargo_runs_but_did_not_build_fails(self):
        self.assert_fails("noted-extra", "which this build did not report")

    def test_no_program_at_all_fails(self):
        self.assert_fails("no-artifacts", "the selection names it 1 times")

    def test_a_failed_summary_with_exit_code_0_fails(self):
        self.assert_fails("bad-summary", "its result is FAILED with 1 failed")

    def test_no_summary_fails(self):
        self.assert_fails("missing-summary", "printed no test result")

    def test_a_nonzero_exit_fails(self):
        self.assert_fails("nonzero", "exited with 101")

    def test_an_ignored_test_that_is_not_listed_fails(self):
        self.assert_fails("unlisted", "lists as ignored tests it does not list")

    def test_run_and_ignored_names_swapped_with_the_same_counts_fail(self):
        self.assert_fails("swap", "its test lines do not match its list")

    def test_one_case_reported_twice_instead_of_the_other_fails(self):
        self.assert_fails("double", "its test lines do not match its list")

    def test_a_child_writing_into_a_line_of_the_programs_output_fails_and_says_so(self):
        # All tests pass, but a child process's line landed inside the parent's: the names cannot
        # be proved from the lines, so the run fails, naming the cause.
        self.assert_fails("spliced", "a child process writing to this program's output")

    PARTS = {"timed": {"p test b [played]": "real clocks"},
             "parts": {"p test b": {"played": ["::played::"]}}}

    def test_a_program_in_parts_runs_each_part_and_lists_each_test_once(self):
        code, output, ran, listed = self.run_case("parts", times=self.PARTS)
        self.assertEqual(code, 0, output)
        self.assertIn("==> p test b: 4 tests in 2 parts, played 2, rest 2", output)
        self.assertIn("==> All: 5 passed, 0 failed, 2 ignored, 0 measured, 0 filtered", output)
        self.assertIn("p test b [played]: ok", output)
        self.assertIn("p test b [rest]: ok", output)
        self.assertIn("::played::", " ".join(ran))
        self.assertIn("--skip ::played::", " ".join(ran))
        self.assertEqual([row for row in listed.splitlines() if row.startswith("p test b")], [
            "p test b\tm::more\trun", "p test b\tm::other\trun",
            "p test b\tm::played::x\trun", "p test b\tm::played::y\tignored"])

    def test_each_part_leaves_out_the_tests_of_the_parts_before_it(self):
        times = {"timed": {"p test b [played]": "real clocks"},
                 "parts": {"p test b": {"stepped": ["::played::x"], "played": ["::played::"]}}}
        code, output, ran, _ = self.run_case("parts", times=times)
        self.assertEqual(code, 0, output)
        self.assertIn("==> p test b: 4 tests in 3 parts, stepped 1, played 1, rest 2", output)
        self.assertIn("::played:: --skip ::played::x", " ".join(ran))
        self.assertIn("--skip ::played::x --skip ::played::", " ".join(ran))

    def test_the_shares_together_run_every_program_and_part_once(self):
        times = dict(self.PARTS, seconds={"p test b [played]": 50, "p test a": 30, "doc tests": 15})
        whole = self.run_case("parts", times=times)[3].splitlines()
        rows = []
        for share, held in (("1/2", "p test b [played]"), ("2/2", "p test a, p test b [rest], doc tests")):
            code, output, _, listed = self.run_case("parts", "--share", share, times=times)
            self.assertEqual(code, 0, output)
            self.assertIn(f"Share {share[0]} of 2 (this run): {held}", output)
            rows += listed.splitlines()
        self.assertEqual(sorted(rows), whole)

    def test_a_share_still_checks_the_whole_selection(self):
        for share in ("1/2", "2/2"):
            for case, says in (("omit", "b"), ("parts-none", "1 in none ['m::more']"),
                               ("no-list", "p test b: could not list its tests (exit 17"),
                               ("unlisted", "p test b: lists as ignored tests it does not list: ['three']")):
                times = self.PARTS if case.startswith("parts") else None
                code, output, ran, _ = self.run_case(case, "--share", share, times=times)
                self.assertEqual(code, 1, output)
                self.assertIn(says, output)
                self.assertEqual(ran, [])

    def test_a_share_needs_the_times_file_and_real_numbers_in_it(self):
        for extra, times, says in ((("--times", "absent.json"), None, "which is not there"),
                                   ((), {"seconds": {"p test a": float("nan")}}, "no usable seconds for p test a"),
                                   ((), {"seconds": {"p test a": -1}}, "no usable seconds for p test a"),
                                   ((), {"seconds": {"p test a": "9"}}, "no usable seconds for p test a")):
            code, output, ran, _ = self.run_case("good", "--share", "1/2", *extra, times=times)
            self.assertEqual((code, ran), (1, []), output)
            self.assertIn(says, output)

    def test_a_share_that_is_none_or_holds_nothing_fails(self):
        for share in ("0/2", "3/2", "1", "a/b"):
            code, output, ran, _ = self.run_case("good", "--share", share)
            self.assertEqual((code, ran), (2, []), output)
        code, output, ran, _ = self.run_case("good", "--share", "9/9")
        self.assertEqual((code, ran), (1, []), output)
        self.assertIn("share 9 of 9 holds no program", output)

    def test_the_division_reads_no_machine_and_keeps_the_order_out(self):
        module = runner_module()
        programs = [module.Program(f"crate{n} lib x", [], ".", {}) for n in range(40)]
        seconds = {f"crate{n} lib x": n * n % 17 for n in range(30)}
        timed = {"crate3 lib x": "", "crate35 lib x": ""}
        divided = module.divide(programs, 3, seconds, timed)
        for n, program in enumerate(programs):
            program.threads, program.peak_mb = n + 1, n
        self.assertEqual(divided, module.divide(programs[::-1], 3, seconds, timed))
        self.assertEqual(sorted(p.key for share in divided for p in share), sorted(p.key for p in programs))

    def test_ci_runs_every_share_it_divides_into(self):
        workflow = (RUNNER.parents[2] / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        rows = [line.split("[", 1)[1].rstrip("]").split(", ") for line in workflow.splitlines()
                if line.strip().startswith("part: [")]
        self.assertEqual(len(rows), 2, "the Linux and Windows test jobs")
        for row in rows:
            self.assertIn("programs", row)
            units = [part for part in row if part.startswith("units")]
            count = len(units)
            self.assertEqual(units, [f"units {n}/{count}" for n in range(1, count + 1)])
        self.assertIn("script", rows[1])

    def test_a_test_in_two_parts_fails_before_any_test_runs(self):
        code, output, ran, _ = self.run_case("parts-both", times=self.PARTS)
        self.assertEqual(code, 1, output)
        self.assertIn("1 in two parts ['m::other']", output)
        self.assertEqual(ran, [])

    def test_a_test_in_no_part_fails_before_any_test_runs(self):
        code, output, ran, _ = self.run_case("parts-none", times=self.PARTS)
        self.assertEqual(code, 1, output)
        self.assertIn("1 in none ['m::more']", output)
        self.assertEqual(ran, [])

    def test_a_part_whose_filter_holds_no_test_fails(self):
        times = {"parts": {"p test b": {"played": ["::gone::"]}}}
        code, output, _, _ = self.run_case("parts", times=times)
        self.assertEqual(code, 1, output)
        self.assertIn("hold no test", output)

    def test_parts_that_are_no_filters_are_refused(self):
        for named in ({}, {"rest": ["x"]}, {"played": []}, {"played": ["--exact"]}):
            code, output, _, _ = self.run_case("parts", times={"parts": {"p test b": named}})
            self.assertEqual(code, 1, output)
            self.assertIn("are not named filters", output)

    def test_a_timed_program_that_waits_gets_its_threads_for_each_core(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        times = {"timed": {"p test a": "waits"}, "threads_per_core": {"p test a": 3}}
        with mock.patch.object(tempfile, "TemporaryDirectory", return_value=_Keep(folder)):
            code, output, _, _ = self.run_case("threads", times=times)
        self.assertEqual(code, 0, output)
        self.assertEqual(sorted((folder / "threads").read_text().splitlines()), ["a 6", "b 2"])

    def test_threads_per_core_rejects_bad_shapes_and_counts(self):
        for bad in [[], None, {"p test a": True}, {"p test a": 0}, {"p test a": 1.5}]:
            with self.subTest(bad=bad):
                code, output, _, _ = self.run_case("good", times={"timed": {"p test a": "waits"}, "threads_per_core": bad})
                self.assertEqual(code, 1, output)
                self.assertIn("error: threads_per_core", output)

    def test_threads_per_core_for_a_program_that_is_not_timed_are_refused(self):
        code, output, _, _ = self.run_case("good", times={"threads_per_core": {"p test a": 3}})
        self.assertEqual(code, 1, output)
        self.assertIn("threads_per_core in the times names programs that are not timed", output)

    def test_failing_doc_tests_fail(self):
        self.assert_fails("doc-failure", "cargo exited with 101")

    def test_doc_tests_missing_a_library_fail(self):
        self.assert_fails("doc-missing", "ran the doc tests of 0 libraries, not the 1 selected")

    def test_doc_tests_under_the_colour_ci_asks_for_pass(self):
        code, output, _, listed = self.run_case("good", env={"CARGO_TERM_COLOR": "always"})
        self.assertEqual(code, 0, output)
        self.assertIn("doc tests\tp src/lib.rs - f (line 3)\trun", listed)

    def test_doc_headers_in_colour_are_read_all_the_same(self):
        code, output, _, _ = self.run_case("doc-ansi")
        self.assertEqual(code, 0, output)

    def test_doc_tests_counted_without_their_lines_fail(self):
        self.assert_fails("doc-no-lines", "its doc test lines")

    def test_two_doc_results_for_one_library_fail(self):
        self.assert_fails("doc-twice", "2 doc test results, not one")

    def test_a_doc_result_outside_any_library_fails(self):
        self.assert_fails("doc-stray", "a doc test result outside any library")

    def test_uncaptured_output_passes_on_counts_and_lists(self):
        code, output, _, _ = self.run_case("good", harness=["--nocapture"])
        self.assertEqual(code, 0, output)

    def test_negative_jobs_are_refused(self):
        code, output, _, _ = self.run_case("good", "--jobs", "-1")
        self.assertEqual(code, 2, output)

    def test_a_program_that_cannot_start_fails_and_the_run_ends(self):
        self.assert_fails("cannot-start", "internal error while running it")

    def test_output_the_console_cannot_encode_neither_hangs_nor_fails(self):
        code, output, _, _ = self.run_case("encoding", env={"PYTHONIOENCODING": "cp1252"})
        self.assertEqual(code, 0, output)
        self.assertIn("\\u2192 arrow", output)

    def test_each_program_gets_the_folder_and_environment_cargo_gives_it(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        records = folder / "records"
        subprocess.run([sys.executable, "-S", str(RUNNER), "--record", str(records), "/bin/true", "--nocapture"],
                       cwd=folder, env=dict(os.environ, CARGO_BIN_EXE_x="/x"), check=True)
        entry = json.loads(records.read_text())
        self.assertEqual(entry["argv"], ["/bin/true", "--nocapture"])
        self.assertEqual(os.path.realpath(entry["cwd"]), os.path.realpath(folder))
        self.assertEqual(entry["env"]["CARGO_BIN_EXE_x"], "/x")


class SchedulerTests(unittest.TestCase):
    """The scheduler's limits, with programs that only wait and note who ran beside them."""

    def setUp(self):
        self.module = runner_module()
        self.lock = threading.Lock()
        self.now = set()
        self.most = 0
        self.beside = {}

    def program(self, key, threads=1, seconds=0.05):
        test = self
        module = self.module

        class Waiting(module.Program):
            def run(self, children, children_lock):
                with test.lock:
                    test.now.add(self.key)
                    test.most = max(test.most, len(test.now))
                    test.beside.setdefault(self.key, set()).update(test.now - {self.key})
                time.sleep(seconds)
                with test.lock:
                    test.now.discard(self.key)
                    test.beside[self.key].update(test.now - {self.key})
                self.code, self.results = 0, 1
        program = Waiting(key, ["x"], ".", {})
        program.threads = threads
        return program

    def schedule(self, programs, jobs=4, timed=(), peaks=None, available=None):
        with mock.patch.object(self.module, "memory_available_mb", return_value=available), \
                mock.patch.object(self.module, "report"):
            scheduler = self.module.Scheduler(programs, jobs, {}, dict.fromkeys(timed, "t"), peaks or {})
            done = scheduler.run()
        return scheduler, done

    def test_timed_programs_run_with_nothing_beside_them(self):
        programs = [self.program(name) for name in ("a", "b", "c", "d")] + [self.program("clock", threads=4)]
        _, done = self.schedule(programs, timed={"clock"})
        self.assertEqual(len(done), 5)
        self.assertEqual(self.beside["clock"], set())

    def test_test_threads_stay_within_the_cores(self):
        _, done = self.schedule([self.program(str(n), threads=2) for n in range(6)], jobs=4)
        self.assertEqual(len(done), 6)
        self.assertEqual(self.most, 2)

    def test_reserved_memory_counts_the_programs_already_started(self):
        # 2,600 MB available less the 1,500 MB reserve leaves room for one 1,000 MB program at a time.
        _, done = self.schedule([self.program(str(n)) for n in range(4)], available=2600)
        self.assertEqual(len(done), 4)
        self.assertEqual(self.most, 1)

    def test_memory_short_with_nothing_running_fails_the_run(self):
        with mock.patch.object(self.module, "SHORT_MEMORY_SECONDS", 0):
            scheduler, done = self.schedule([self.program("a")], available=500)
        self.assertEqual(done, [])
        self.assertTrue(any("memory stayed under" in text for text in scheduler.internal), scheduler.internal)

    def test_a_thread_that_cannot_start_fails_the_run_and_never_hangs_it(self):
        real_start = threading.Thread.start
        calls = []

        def start(thread):
            calls.append(thread)
            if len(calls) == 2:
                raise RuntimeError("can't start new thread")
            real_start(thread)
        with mock.patch.object(threading.Thread, "start", start):
            finished = []
            worker = threading.Thread(target=lambda: finished.append(self.schedule(
                [self.program("a"), self.program("b"), self.program("c")], jobs=1)))
            real_start(worker)
            worker.join(timeout=20)
        self.assertTrue(finished, "the scheduler hung")
        scheduler, done = finished[0]
        self.assertTrue(any("could not start" in text or "starting" in text for text in scheduler.internal))
        self.assertEqual(scheduler.running, [])
        self.assertEqual(scheduler.threads, 0)
        self.assertEqual(scheduler.reserved_mb, 0)


@unittest.skipUnless(shutil.which("cargo"), "needs cargo")
class FreshProgramTests(unittest.TestCase):
    """An integration test that starts its package's program must see this build's program,
    even when cargo reports the test before the program (here the program's compile is slowed)."""

    def test_a_test_sees_the_program_of_this_build_warm_and_cold(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (folder / "src").mkdir()
        (folder / "tests").mkdir()
        (folder / "Cargo.toml").write_text('[package]\nname = "x"\nversion = "0.1.0"\nedition = "2021"\n'
                                           '[workspace]\n', encoding="utf-8")
        (folder / "src" / "main.rs").write_text('fn main() { println!("old"); }\n', encoding="utf-8")
        (folder / "tests" / "check.rs").write_text(textwrap.dedent("""\
            #[test]
            fn the_program_says_what_its_source_says() {
                let said = std::process::Command::new(env!("CARGO_BIN_EXE_x")).output().unwrap();
                let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
                let word = String::from_utf8(said.stdout).unwrap();
                assert!(source.contains(&format!("\\"{}\\"", word.trim())), "{word} from {source}");
            }
            """), encoding="utf-8")
        slow = folder / "slow"
        slow.write_text('#!/bin/sh\ncase " $* " in *" --crate-name x "*"--crate-type bin"*) sleep 3;; esac\n'
                        'exec "$@"\n', encoding="utf-8")
        slow.chmod(0o755)
        environment = dict(os.environ, CARGO_TARGET_DIR=str(folder / "target"), RUSTC_WRAPPER=str(slow))
        environment.pop("CARGO_BUILD_JOBS", None)

        def runner():
            return subprocess.run([sys.executable, str(RUNNER), "--times", str(folder / "none.json"),
                                   "--", "--offline", "--bins", "--test", "*"], cwd=folder, env=environment,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
        cold = runner()
        self.assertEqual(cold.returncode, 0, cold.stdout.decode(errors="replace"))
        (folder / "src" / "main.rs").write_text('fn main() { println!("new"); }\n', encoding="utf-8")
        warm = runner()
        self.assertEqual(warm.returncode, 0, warm.stdout.decode(errors="replace"))


@unittest.skipUnless(shutil.which("cargo"), "needs cargo")
class DocFlagTests(unittest.TestCase):
    """cargo test --doc runs the doc tests of a library with doctest = false; a plain cargo test
    leaves them out, with the features the whole selection gives. The runner's --doc does as the
    first; without it, a selection with such a library is refused, never passed with fewer tests."""

    def workspace(self, off_example, on_extra_example="assert!(true);"):
        # on: a passing example, and one behind its feature extra. off: doctest = false, an example
        # of its own, and on with extra (so a plain cargo test of both builds on's doc tests with it).
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (folder / "Cargo.toml").write_text('[workspace]\nmembers = ["off", "on"]\nresolver = "2"\n', encoding="utf-8")
        manifests = {"on": "[features]\nextra = []\n",
                     "off": '[lib]\ndoctest = false\n[dependencies]\non = { path = "../on", features = ["extra"] }\n'}
        sources = {"on": f"/// ```\n/// assert!(true);\n/// ```\npub fn ok() {{}}\n"
                         f'/// ```\n/// {on_extra_example}\n/// ```\n#[cfg(feature = "extra")]\npub fn extra() {{}}\n',
                   "off": f"/// ```\n/// {off_example}\n/// ```\npub fn f() {{}}\n"}
        for name in ("off", "on"):
            (folder / name / "src").mkdir(parents=True)
            (folder / name / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n{manifests[name]}', encoding="utf-8")
            (folder / name / "src" / "lib.rs").write_text(sources[name] + "#[test]\nfn unit_works() {}\n", encoding="utf-8")
        return folder

    def run_runner(self, folder, *arguments):
        environment = dict(os.environ, CARGO_TARGET_DIR=str(folder / "target"))
        result = subprocess.run([sys.executable, str(RUNNER), "--times", str(folder / "none.json"), *arguments],
                                cwd=folder, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                timeout=600)
        return result.returncode, result.stdout.decode(errors="replace")

    def test_the_runners_doc_runs_a_disabled_librarys_failing_example_and_fails(self):
        folder = self.workspace("assert!(false);")
        for arguments in (["-p", "off", "--lib"], ["-p", "off"]):
            code, output = self.run_runner(folder, "--doc", "--", "--offline", *arguments)
            self.assertEqual(code, 1, output)
            self.assertIn("off: doc test result FAILED with 1 failed", output)

    def test_a_mixed_selection_runs_both_with_doc_and_is_refused_without(self):
        folder = self.workspace("assert!(true);")
        code, output = self.run_runner(folder, "--doc", "--", "--offline", "-p", "off", "-p", "on", "--lib")
        self.assertEqual(code, 0, output)
        self.assertIn("==> Doc tests: 3 passed", output)
        for arguments in (["-p", "off", "-p", "on"], ["--workspace"]):
            code, output = self.run_runner(folder, "--", "--offline", *arguments)
            self.assertEqual(code, 1, output)
            self.assertIn("off: doctest = false in a selection without target flags", output)

    def test_a_failing_example_behind_a_feature_the_selection_gives_is_never_passed(self):
        # cargo test -p off -p on fails here (on's extra example, built with extra); so must the runner.
        folder = self.workspace("assert!(true);", on_extra_example="assert!(false);")
        for arguments in (["-p", "off", "-p", "on"], ["--workspace"]):
            code, output = self.run_runner(folder, "--", "--offline", *arguments)
            self.assertEqual(code, 1, output)
        code, output = self.run_runner(folder, "--doc", "--", "--offline", "-p", "off", "-p", "on", "--lib")
        self.assertEqual(code, 1, output)
        self.assertIn("on: doc test result FAILED with 1 failed", output)
        code, output = self.run_runner(folder, "--", "--offline", "-p", "on")
        self.assertEqual(code, 0, output)  # on alone, without extra: cargo test passes too.


if __name__ == "__main__":
    unittest.main()
