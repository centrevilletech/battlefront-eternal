"""build/ci/rustc-gate.sh with a stand-in compiler: which steps wait, in what order, and that a
step's room is free again exactly when its compiler and everything it started have ended."""
import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

GATE = Path(__file__).resolve().parent / "rustc-gate.sh"

# Writes "start|end <name> <seconds>" lines. FAKE_SLEEP: how long it runs; FAKE_LINGER: a child
# (the linker, say) that holds the inherited descriptors that long after the compiler has ended,
# its process number written to FAKE_CHILD if that is set.
FAKE = r'''
import os, subprocess, sys, time
args = sys.argv[1:]
if args == ["--print", "sysroot"]:
    print(os.environ["FAKE_SYSROOT"])
    sys.exit(0)
if os.environ.get("FAKE_ARGS_LOG"):
    with open(os.environ["FAKE_ARGS_LOG"], "a") as stream:
        stream.write(" ".join(args) + "\n")
name = args[args.index("--crate-name") + 1]
log = os.environ["FAKE_LOG"]
def note(what):
    with open(log, "a") as stream:
        stream.write("%s %s %.3f\n" % (what, name, time.time()))
note("start")
linger = float(os.environ.get("FAKE_LINGER", "0"))
if linger:
    child = subprocess.Popen([sys.executable, "-c", "import time, sys; time.sleep(%f)" % linger],
                             close_fds=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if os.environ.get("FAKE_CHILD"):
        with open(os.environ["FAKE_CHILD"], "w") as stream:
            stream.write(str(child.pid))
time.sleep(float(os.environ.get("FAKE_SLEEP", "0.5")))
note("end")
code = int(os.environ.get("FAKE_EXIT", "0"))
if code < 0:
    os.kill(os.getpid(), -code)
sys.exit(code)
'''


class GateTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.log = self.dir / "log"
        self.rustc = self.dir / "rustc"
        self.rustc.write_text("#!%s\n%s" % (sys.executable, FAKE))
        self.rustc.chmod(0o755)
        self.env = dict(os.environ, FAKE_LOG=str(self.log), BFE_RUSTC_GATE_DIR=str(self.dir / "gate"),
                        BFE_RUSTC_GATE_MB="2048")
        self.env.pop("RUNNER_OS", None)
        self.procs = []

    def tearDown(self):
        for proc in self.procs:
            if proc.poll() is None:
                proc.kill()
                proc.wait()

    def step(self, name, extern=None, test=False, stderr=None, **env):
        args = ["bash", str(GATE), str(self.rustc), "--crate-name", name, "--edition=2021",
                "--emit=dep-info,link"]
        if extern:
            args += ["--extern", "%s=/x/lib%s.rlib" % (extern, extern)]
        if test:
            args.append("--test")
        proc = subprocess.Popen(args, env=dict(self.env, **env), stderr=stderr, text=True)
        self.procs.append(proc)
        return proc

    def finish(self):
        for proc in self.procs:
            self.assertEqual(proc.wait(timeout=60), 0)

    def spans(self):
        spans = {}
        for line in self.log.read_text().splitlines():
            what, name, at = line.split()
            spans.setdefault(name, [None, None])[what == "end"] = float(at)
        return spans

    def overlap(self, a, b):
        spans = self.spans()
        return spans[a][0] < spans[b][1] and spans[b][0] < spans[a][1]

    def most_at_once(self):
        events = []
        for line in self.log.read_text().splitlines():
            what, _, at = line.split()
            events.append((float(at), what == "start"))
        events.sort()
        running = most = 0
        for _, starts in events:
            running += 1 if starts else -1
            most = max(most, running)
        return most

    def wait_until(self, ready):
        deadline = time.monotonic() + 30
        while not ready():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)

    def admission_held(self):
        path = self.dir / "gate" / "admission"
        if not path.exists():
            return False
        with open(path) as stream:
            try:
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return True
            fcntl.flock(stream, fcntl.LOCK_UN)
            return False

    def test_small_compiles_never_wait(self):
        self.step("bfe_ui", FAKE_SLEEP="2")
        time.sleep(0.5)
        began = time.monotonic()
        self.step("small").wait(timeout=30)
        self.assertLess(time.monotonic() - began, 1.5)
        self.finish()

    def test_a_budget_of_one_large_step_runs_them_one_at_a_time(self):
        for name, extern, test in [("bfe_ui", None, False), ("bfe_client", None, True),
                                   ("bfe_client_core", None, True), ("bfe_sim", None, False),
                                   ("suite", "bfe_client", True), ("core_suite", "bfe_client_core", True)]:
            self.step(name, extern, test)
        self.finish()
        self.assertEqual(self.most_at_once(), 1)

    def test_steps_that_fit_run_side_by_side_and_one_larger_than_the_budget_alone(self):
        env = {"BFE_RUSTC_GATE_MB": "65536", "FAKE_SLEEP": "1"}
        self.step("bfe_client", **env)
        self.step("bfe_sim", **env)
        self.finish()
        self.assertTrue(self.overlap("bfe_client", "bfe_sim"))
        self.log.unlink()
        self.procs = []
        # The UI needs more than 4 GB: it takes the whole budget.
        env["BFE_RUSTC_GATE_MB"] = "4096"
        self.step("bfe_ui", **env)
        self.wait_until(lambda: self.log.exists())
        self.step("suite", "bfe_client", **env)
        self.finish()
        self.assertFalse(self.overlap("bfe_ui", "suite"))

    def test_racing_waiters_never_share_the_room(self):
        for i in range(8):
            self.step("bfe_ui", FAKE_SLEEP="0.3")
        self.finish()
        self.assertEqual(self.most_at_once(), 1)

    def test_a_linker_left_running_keeps_the_room(self):
        self.step("bfe_sim", FAKE_SLEEP="0.1", FAKE_LINGER="2")
        time.sleep(0.5)
        began = time.monotonic()
        self.step("bfe_ui", FAKE_SLEEP="0.1").wait(timeout=30)
        self.assertGreater(time.monotonic() - began, 1.2)
        self.finish()

    def held(self, name):
        with open(self.dir / "gate" / name) as stream:
            try:
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return True
            fcntl.flock(stream, fcntl.LOCK_UN)
            return False

    def test_a_program_left_after_the_build_ends_the_wait_in_time_and_keeps_its_lock(self):
        # A compiler starts a program that is still there when the build has ended.
        child = self.dir / "child"
        first = self.step("bfe_sim", FAKE_SLEEP="0.1", FAKE_LINGER="60", FAKE_CHILD=str(child))
        self.assertEqual(first.wait(timeout=30), 0)
        self.procs.remove(first)
        self.wait_until(child.exists)
        pid = int(child.read_text())
        self.addCleanup(lambda: subprocess.run(["kill", "-9", str(pid)], stderr=subprocess.DEVNULL))
        os.kill(pid, 0)
        began = time.monotonic()
        late = self.step("bfe_ui", stderr=subprocess.PIPE, BFE_RUSTC_GATE_WAIT_S="2")
        _, error = late.communicate(timeout=30)
        self.assertNotEqual(late.returncode, 0)
        self.assertGreater(time.monotonic() - began, 1.5)
        self.assertLess(time.monotonic() - began, 10)
        self.assertIn(str(self.dir / "gate"), error)
        self.assertIn("token-0", error)
        # The lock stays with the program that holds it, and the step never ran.
        os.kill(pid, 0)
        self.assertTrue(self.held("token-0"))
        self.assertEqual(self.log.read_text().split().count("bfe_ui"), 0)
        self.assertFalse(self.held("admission"))
        # Once it ends, the next step runs at once.
        os.kill(pid, signal.SIGKILL)
        self.procs = []
        began = time.monotonic()
        self.assertEqual(self.step("bfe_ui", FAKE_SLEEP="0.1").wait(timeout=30), 0)
        self.assertLess(time.monotonic() - began, 3)

    def test_a_held_admission_ends_the_wait_in_time(self):
        (self.dir / "gate").mkdir()
        with open(self.dir / "gate" / "admission", "a") as holder:
            fcntl.flock(holder, fcntl.LOCK_EX)
            late = self.step("bfe_ui", stderr=subprocess.PIPE, BFE_RUSTC_GATE_WAIT_S="1")
            _, error = late.communicate(timeout=30)
            self.assertNotEqual(late.returncode, 0)
            self.assertIn("admission", error)
            self.assertIn(str(self.dir / "gate"), error)
            self.assertTrue(self.held("admission"))
        self.procs = []
        self.assertFalse(self.log.exists())
        # A step admitted before the time runs out is not stopped by it afterwards.
        self.assertEqual(self.step("bfe_ui", FAKE_SLEEP="2", BFE_RUSTC_GATE_WAIT_S="1").wait(timeout=30), 0)

    def test_a_parent_blocking_alarms_does_not_disable_the_deadline(self):
        (self.dir / "gate").mkdir()
        with open(self.dir / "gate" / "admission", "a") as holder:
            fcntl.flock(holder, fcntl.LOCK_EX)
            original = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGALRM})
            try:
                late = self.step("bfe_ui", stderr=subprocess.PIPE, BFE_RUSTC_GATE_WAIT_S="1")
            finally:
                signal.pthread_sigmask(signal.SIG_SETMASK, original)
            _, error = late.communicate(timeout=5)
            self.assertEqual(late.returncode, 1)
            self.assertIn("admission", error)
            self.assertTrue(self.held("admission"))
            self.assertFalse(self.log.exists())

    def test_a_ci_job_keeps_its_own_gate(self):
        runner = self.dir / "runner"
        runner.mkdir()
        env = dict(self.env, RUNNER_TEMP=str(runner))
        del env["BFE_RUSTC_GATE_DIR"]
        self.env = env
        self.assertEqual(self.step("bfe_ui", FAKE_SLEEP="0").wait(timeout=30), 0)
        self.procs = []
        self.assertTrue((runner / "bfe-rustc-gate" / "admission").exists())
        self.assertFalse((self.dir / "gate").exists())

    def test_a_killed_step_frees_its_room_at_once(self):
        first = self.step("bfe_sim", FAKE_SLEEP="30")
        time.sleep(1)
        first.send_signal(signal.SIGKILL)
        first.wait()
        self.procs.remove(first)
        began = time.monotonic()
        self.step("bfe_ui", FAKE_SLEEP="0.1").wait(timeout=30)
        self.assertLess(time.monotonic() - began, 2)

    def test_links_are_served_in_the_order_they_came(self):
        env = {"BFE_RUSTC_GATE_MB": "65536", "BFE_RUSTC_GATE_LINKS": "2"}
        self.step("a", "bfe_client", FAKE_SLEEP="1.5", **env)
        self.step("b", "bfe_client", FAKE_SLEEP="3", **env)
        self.wait_until(lambda: self.log.exists() and len(self.log.read_text().splitlines()) == 2)
        self.step("c", "bfe_client", FAKE_SLEEP="0.5", **env)
        # c waits for a link while it holds the admission lock.
        self.wait_until(self.admission_held)
        for name in "def":
            self.step(name, "bfe_client", FAKE_SLEEP="0.2", **env)
        self.finish()
        spans = self.spans()
        self.assertEqual(self.most_at_once(), 2)
        self.assertTrue(all(spans["c"][0] <= spans[n][0] for n in "def"), spans)

    def test_the_compiler_status_reaches_cargo(self):
        self.assertEqual(self.step("bfe_sim", FAKE_EXIT="73", FAKE_SLEEP="0").wait(timeout=30), 73)
        self.assertEqual(self.step("bfe_sim", FAKE_EXIT="-15", FAKE_SLEEP="0").wait(timeout=30),
                         -signal.SIGTERM)
        self.assertEqual(self.step("small", FAKE_EXIT="73", FAKE_SLEEP="0").wait(timeout=30), 73)
        self.procs = []

    def test_settings_that_cannot_work_are_refused(self):
        for env in ({"BFE_RUSTC_GATE_LINKS": "0"}, {"BFE_RUSTC_GATE_MB": "lots"},
                    {"BFE_RUSTC_GATE_WAIT_S": "0"}, {"BFE_RUSTC_GATE_WAIT_S": "soon"}):
            proc = self.step("suite", "bfe_client", **env)
            self.assertEqual(proc.wait(timeout=10), 2)
        self.procs = []
        self.assertFalse(self.log.exists())

    def test_mac_release_uses_release_peaks_and_keeps_the_nested_wrapper(self):
        wrapper = self.dir / "workspace-wrapper"
        wrapper.write_text('#!/bin/sh\nexec "$@"\n')
        wrapper.chmod(0o755)
        # Each invocation has its own empty directory. Count the token files
        # created by the real wrapper with enough room to show the whole request.
        for crate, binary, expected in [
            ("bfe_client", "bfe-client", 6), ("bfe_client", "", 3),
            ("bfeserver", "bfeserver", 5), ("bfe_desktop", "", 2),
            ("bfe_sim", "", 5), ("bfe_ui", "", 6), ("bfe_client_core", "", 3),
            ("small", "", 0),
        ]:
            gate = self.dir / (crate + binary)
            env = dict(self.env, BFE_RUSTC_GATE_PROFILE="mac-release",
                       BFE_RUSTC_GATE_DIR=str(gate), BFE_RUSTC_GATE_MB="11264",
                       CARGO_BIN_NAME=binary, FAKE_SLEEP="0")
            args = ["--crate-name", crate, "--emit=dep-info,link"]
            log = self.dir / (gate.name + ".args")
            subprocess.run(["bash", str(GATE), str(wrapper), str(self.rustc), *args],
                           env=dict(env, FAKE_ARGS_LOG=str(log)), check=True, timeout=15)
            self.assertEqual(log.read_text().split(), args)
            self.assertEqual(len(list(gate.glob("token-*"))), expected, crate)

    def test_mac_release_on_a_small_runner_serializes_desktop_and_server(self):
        env = dict(BFE_RUSTC_GATE_PROFILE="mac-release", BFE_RUSTC_GATE_MB="2048")
        self.step("bfe_desktop", **env)
        self.step("bfeserver", **env)
        self.finish()
        self.assertFalse(self.overlap("bfe_desktop", "bfeserver"))

    def test_arm64_linux_uses_lld_for_every_test_binary_only(self):
        sysroot = self.dir / "sysroot"
        lld_dir = sysroot / "lib/rustlib/aarch64-unknown-linux-gnu/bin/gcc-ld"
        lld_dir.mkdir(parents=True)
        lld = lld_dir / "ld.lld"
        lld.write_text("#!/bin/sh\n")
        lld.chmod(0o755)
        args_log = self.dir / "args.log"
        arm_env = dict(
            self.env,
            FAKE_SYSROOT=str(sysroot),
            FAKE_ARGS_LOG=str(args_log),
            FAKE_SLEEP="0",
            RUNNER_OS="Linux",
            RUNNER_ARCH="ARM64",
        )
        want = ["-C", f"link-arg=-B{lld_dir}/", "-C", "link-arg=-fuse-ld=lld"]

        def run_case(extra_args, env_override=None):
            if args_log.exists():
                args_log.unlink()
            env = dict(arm_env, **(env_override or {}))
            proc = subprocess.run(
                ["bash", str(GATE), str(self.rustc), *extra_args],
                env=env,
                check=True,
            )
            self.assertEqual(proc.returncode, 0)
            return args_log.read_text().strip().split()

        # Unweighted and weighted test binaries both get LLD on ARM64 Linux.
        for crate in ("small_test", "bfe_sim"):
            got = run_case(["--crate-name", crate, "--edition=2021", "--emit=dep-info,link", "--test"])
            self.assertEqual(got[-4:], want, crate)

        # An outer wrapper receives the workspace wrapper, then the compiler.
        wrapper = self.dir / "nested"
        wrapper.write_text('#!/bin/sh\nexec "$@"\n')
        wrapper.chmod(0o755)
        args_log.unlink()
        subprocess.run(["bash", str(GATE), str(wrapper), str(self.rustc),
                        "--crate-name", "small_test", "--emit=link", "--test"],
                       env=arm_env, check=True, timeout=15)
        self.assertEqual(args_log.read_text().strip().split()[-4:], want)

        # Shipped binaries (no --test), checks (no link emit), and x64 do not.
        for extra, override in [
            (["--crate-name", "bfe_server", "--edition=2021", "--emit=dep-info,link"], None),
            (["--crate-name", "small_test", "--edition=2021", "--emit=metadata", "--test"], None),
            (["--crate-name", "small_test", "--edition=2021", "--emit=dep-info,link", "--test"], {"RUNNER_ARCH": "X64"}),
        ]:
            got = run_case(extra, override)
            self.assertNotIn("link-arg=-fuse-ld=lld", got)

        # An unweighted ARM64 test still bypasses the memory gate.
        self.step("bfe_ui", FAKE_SLEEP="2")
        time.sleep(0.5)
        began = time.monotonic()
        subprocess.run(
            ["bash", str(GATE), str(self.rustc), "--crate-name", "small_test",
             "--edition=2021", "--emit=dep-info,link", "--test"],
            env=arm_env,
            check=True,
        )
        self.assertLess(time.monotonic() - began, 1.5)
        self.finish()


if __name__ == "__main__":
    unittest.main()
