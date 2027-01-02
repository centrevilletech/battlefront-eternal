import contextlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import types
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("deps_only", ROOT / "build/ci/deps_only.py")
deps_only = importlib.util.module_from_spec(spec)
spec.loader.exec_module(deps_only)

SKIPPED = deps_only.SKIPPED
OWN = {"sim", "bfe-client"}


def failed(name):
    return f"error: could not compile `{name}` (lib)"


class CheckTest(unittest.TestCase):
    def test_only_the_workspace_crates_turned_away_pass(self):
        lines = ["   Compiling serde v1.0.0", SKIPPED, failed("sim"), SKIPPED, failed("bfe-client")]
        self.assertEqual(deps_only.check(101, lines, OWN), ["sim", "bfe-client"])

    def test_a_build_that_passed_did_not_use_the_wrapper(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(0, ["   Compiling sim v0.1.0"], OWN)

    def test_a_failure_with_no_crate_named_fails(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(101, ["error: failed to download"], OWN)

    def test_an_outside_crate_that_failed_fails(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(101, [SKIPPED, failed("sim"), failed("serde")], OWN)

    def test_an_outside_build_script_failed_beside_a_workspace_refusal(self):
        lines = [SKIPPED, failed("sim"), "error: failed to run custom build command for `outside v0.1.0`"]
        with self.assertRaises(deps_only.Failure):
            deps_only.check(101, lines, OWN)

    def test_a_killed_cargo_after_a_workspace_refusal_fails(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(-9, [SKIPPED, failed("sim")], OWN)

    def test_a_workspace_crate_that_failed_by_itself_fails(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(101, [SKIPPED, failed("sim"), failed("bfe-client")], OWN)


# Stands in for cargo: metadata names the workspace; build prints the wrapper's refusals and
# cargo's errors, coloured as cargo colours them unless --color never is given.
FAKE_CARGO = textwrap.dedent("""\
    #!/usr/bin/env python3
    import json, os, sys
    arguments = sys.argv[1:]
    if arguments[0] == "metadata":
        print(json.dumps({"packages": [{"name": "sim"}, {"name": "bfe-client"}]}))
        sys.exit(0)
    plain = "never" in arguments[arguments.index("--color") + 1:][:1] if "--color" in arguments else False
    colour = not plain and os.environ.get("CARGO_TERM_COLOR") == "always"
    for name in ("sim", "bfe-client"):
        print("deps_only: a workspace crate, not compiled", file=sys.stderr)
        error = "\\x1b[1m\\x1b[91merror\\x1b[0m\\x1b[1m:" if colour else "error:"
        print(f"{error} could not compile `{name}` (lib)", file=sys.stderr)
    sys.exit(101)
""")


class MainTest(unittest.TestCase):
    def test_cargo_errors_are_read_with_colour_forced_in_the_job(self):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        cargo = folder / "cargo"
        cargo.write_text(FAKE_CARGO.replace("\\\\x1b", "\\x1b"))
        # Started through Python: Windows runs no script by its first line.
        stand_in = types.SimpleNamespace(
            PIPE=subprocess.PIPE,
            run=lambda command, **options: subprocess.run([sys.executable, cargo, *command[1:]], **options),
            Popen=lambda command, **options: subprocess.Popen([sys.executable, cargo, *command[1:]], **options))
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict(os.environ, {"CARGO_TERM_COLOR": "always"}), \
                mock.patch.object(deps_only, "subprocess", stand_in), \
                mock.patch.object(deps_only, "build_wrapper", return_value=folder / "wrapper"), \
                contextlib.redirect_stdout(out), mock.patch.object(sys, "stderr", err):
            code = deps_only.main(["--", "build", "--release", "-p", "bfe-client"])
        self.assertEqual(code, 0, err.getvalue())
        self.assertIn("left 2 of the workspace's crates uncompiled", out.getvalue())


class ArmScriptTest(unittest.TestCase):
    """pr-deps in build/ci/linux-arm64-app.sh stops its memory watcher and gives Python's result."""

    def run_script(self, python_code):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        (folder / "build/ci").mkdir(parents=True)
        shutil.copy(ROOT / "build/ci/linux-arm64-app.sh", folder / "build/ci/linux-arm64-app.sh")
        log = folder / "log"
        (folder / "build/ci/memory.sh").write_text(
            f"watch_memory() {{ echo start >> '{log}'; }}\nstop_watching_memory() {{ echo stop >> '{log}'; }}\n")
        bin_folder = folder / "bin"
        bin_folder.mkdir()
        (bin_folder / "python3").write_text(f"#!/bin/sh\necho python >> '{log}'\nexit {python_code}\n")
        (bin_folder / "python3").chmod(0o755)
        environment = dict(os.environ, PATH=f"{bin_folder}{os.pathsep}{os.environ['PATH']}")
        environment.pop("GITHUB_OUTPUT", None)
        result = subprocess.run(["bash", str(folder / "build/ci/linux-arm64-app.sh"), "pr-deps"],
                                env=environment, capture_output=True, text=True)
        return result.returncode, log.read_text().split()

    @unittest.skipIf(os.name == "nt", "a POSIX shell script")
    def test_success_stops_the_watcher(self):
        self.assertEqual(self.run_script(0), (0, ["start", "python", "stop"]))

    @unittest.skipIf(os.name == "nt", "a POSIX shell script")
    def test_failure_stops_the_watcher_and_fails(self):
        code, log = self.run_script(3)
        self.assertEqual((code != 0, log), (True, ["start", "python", "stop"]))


if __name__ == "__main__":
    unittest.main()
