#!/usr/bin/env python3
"""Tests for build/ci/quick_select.py and build/ci/quick.sh (with stand-ins for cargo and the checks)."""
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import quick_select  # noqa: E402

STRICT = ["bfe-wide", "bfe-ui", "sim-gen", "bfe-ui-test-support"]
BUDGETED = ["sim", "bfe-client", "bfe-render"]


def package(name, *dependencies, folder=None):
    manifest = ROOT / "rust" / (folder or name) / "Cargo.toml"
    deps = []
    for dependency in dependencies:
        dep, _, kind = dependency.partition(":")
        deps.append({"name": dep, "path": str(ROOT / "rust" / dep), "kind": kind or None})
    return {"id": name, "name": name, "manifest_path": str(manifest), "dependencies": deps}


# A small workspace with the real shape: sim builds with the generator and the wide integers,
# the renderer with sim, the client with both and bfe-ui; bfe-ui's tests use its test support.
METADATA = {"packages": [
    package("bfe-wide"), package("sim-gen"), package("v8math"),
    package("sim", "bfe-wide", "v8math", "sim-gen:build"),
    package("bfe-render", "sim"),
    package("bfe-ui-test-support"),
    package("bfe-ui", "bfe-ui-test-support:dev"),
    package("bfe-client", "sim", "bfe-render", "bfe-ui", "bfe-wide:dev"),
]}
METADATA["workspace_members"] = [p["id"] for p in METADATA["packages"]]


def select(*paths):
    crates = quick_select.workspace(METADATA)
    return quick_select.select(list(paths), crates, [c for c in STRICT if c in crates], BUDGETED)


class SelectTest(unittest.TestCase):
    def test_a_small_crate_budgets_only_what_builds_with_it(self):
        chosen = select("rust/bfe-wide/src/lib.rs")
        self.assertEqual(chosen["test"], ["bfe-wide"])
        self.assertEqual(chosen["strict"], ["bfe-wide"])
        # sim links it, the renderer and the client through sim; the client's tests use it too.
        self.assertEqual(chosen["clippy-budget"], ["bfe-client", "bfe-render", "sim"])
        self.assertEqual(chosen["determinism"], ["bfe-wide", "sim"])

    def test_a_dev_dependency_counts_for_clippy_not_for_the_libraries(self):
        chosen = select("rust/bfe-ui-test-support/src/lib.rs")
        self.assertEqual(chosen["clippy-budget"], [])
        self.assertEqual(chosen["determinism"], [])
        self.assertEqual(chosen["test"], ["bfe-ui-test-support"])

    def test_the_renderer_budgets_itself_and_the_client(self):
        chosen = select("rust/bfe-render/src/lib.rs")
        self.assertEqual(chosen["clippy-budget"], ["bfe-client", "bfe-render"])
        self.assertEqual(chosen["determinism"], [])

    def test_either_ui_tree_runs_the_layout_tests(self):
        for path in ("rust/bfe-ui/ui/gallery.slint", "rust/bfe-client/ui/overlay.slint"):
            with self.subTest(path=path):
                chosen = select(path)
                self.assertIn("bfe-ui", chosen["test"])
                self.assertEqual(chosen["features"], ["bfe-ui/game"])
                self.assertEqual(chosen["require"], ["bfe-ui test menu_layout"])
        self.assertEqual(select("rust/bfe-ui/src/lib.rs")["features"], ["bfe-ui/game"])
        self.assertEqual(select("rust/bfe-wide/src/lib.rs")["features"], [])

    def test_the_generator_runs_its_tests_in_sim(self):
        chosen = select("rust/sim-gen/src/lib.rs")
        self.assertEqual(chosen["test"], [])
        self.assertEqual(chosen["extra"], ["-p", "sim", "--lib", "--", "gen_tests"])
        self.assertEqual(chosen["strict"], ["sim-gen"])
        both = select("rust/sim-gen/src/lib.rs", "rust/sim/src/lib.rs")
        self.assertEqual((both["test"], both["extra"]), (["sim"], []))

    def test_the_manifest_or_a_patched_crate_tests_and_budgets_everything(self):
        for path in ("rust/Cargo.lock", "rust/wgpu-stencil/src/lib.rs", "rust/.cargo/config.toml"):
            with self.subTest(path=path):
                chosen = select(path)
                self.assertEqual(chosen["all"], ["1"])
                self.assertEqual(len(chosen["test"]), len(METADATA["packages"]))
                self.assertEqual(chosen["clippy-budget"], sorted(BUDGETED))
                self.assertEqual(chosen["determinism"], sorted(quick_select.DETERMINISM))

    def test_a_budget_or_its_tools_measure_every_crate(self):
        chosen = select("build/ci/determinism/clippy.toml")
        self.assertEqual(chosen["test"], [])
        self.assertEqual(chosen["clippy-budget"], sorted(BUDGETED))
        self.assertEqual(chosen["determinism"], sorted(quick_select.DETERMINISM))

    def test_documents_measure_nothing(self):
        chosen = select("docs/development.md")
        self.assertEqual((chosen["test"], chosen["clippy-budget"], chosen["determinism"]), ([], [], []))
        self.assertEqual(select("tools/prepare.py")["python"], ["1"])

    def test_the_policy_checks_own_tests_run_only_when_a_file_they_read_changed(self):
        self.assertEqual(select("rust/bfe-wide/src/lib.rs")["policy-tests"], ["0"])
        self.assertEqual(select("docs/development.md")["policy-tests"], ["0"])
        for path in ("build/ci/linux.sh", ".github/workflows/ci.yml", "rust/rust-toolchain.toml",
                     "rust-toolchain.toml"):
            self.assertEqual(select(path)["policy-tests"], ["1"], path)


def write_executable(path, text):
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


# Every stand-in logs its name, its arguments and what decides which build it gets.
LOGGER = """#!/usr/bin/env python3
import os, sys
arguments = sys.argv[1:]
def log():
    with open(os.environ["QUICK_LOG"], "a") as out:
        out.write("{name} " + " ".join(arguments) + " | toolchain=%s debug=%s target=%s\\n" % (
            os.environ.get("RUSTUP_TOOLCHAIN", ""), os.environ.get("CARGO_PROFILE_DEV_DEBUG", ""),
            os.environ.get("CARGO_TARGET_DIR", "")))
{body}
"""

@unittest.skipIf(os.name == "nt" or not shutil.which("git"), "a POSIX shell script and git")
class QuickShTest(unittest.TestCase):
    """quick.sh in a copy of the repository's scripts, with cargo and every check stood in for."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        tree = self.tmp / "repo"
        (tree / "build/ci").mkdir(parents=True)
        (tree / "rust").mkdir()
        for name in ("quick.sh", "quick_select.py", "linux.sh"):
            shutil.copy(HERE / name, tree / "build/ci" / name)
        shutil.copy(ROOT / "rust/rust-toolchain.toml", tree / "rust/rust-toolchain.toml")
        metadata = json.loads(json.dumps(METADATA).replace(str(ROOT), str(tree)))
        for entry in metadata["packages"]:
            Path(entry["manifest_path"]).parent.mkdir(parents=True, exist_ok=True)
            (Path(entry["manifest_path"]).parent / "lib.rs").write_text("// one\n")
        (self.tmp / "metadata.json").write_text(json.dumps(metadata))
        for script in ("policy.sh", "check-generated.sh"):
            write_executable(tree / "build/ci" / script,
                             f"echo {script} ${{BFE_POLICY_TOOL_TESTS:-unset}} >> \"$QUICK_LOG\"\n")
        for script, body in (("clippy_budget.py", "log()"), ("python-tests.py", "log()"),
                             ("run-tests.py", RUN_TESTS)):
            write_executable(tree / "build/ci" / script, LOGGER.format(name=script, body=body))
        # determinism.py: its crate lists, for quick_select.py, and a logged run.
        import determinism
        write_executable(tree / "build/ci/determinism.py", LOGGER.format(name="determinism.py", body=(
            f"WHOLE = {determinism.WHOLE!r}\nMODULES = {determinism.MODULES!r}\n"
            "if __name__ == '__main__':\n    log()")))
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        write_executable(self.bin / "cargo", LOGGER.format(name="cargo", body=CARGO))
        self.tree = tree
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "base")
        self.log = self.tmp / "log"

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.tree, check=True)

    def run_quick(self, *arguments, change="rust/bfe-wide/lib.rs", layout_ran=True, shell="bash"):
        (self.tree / change).write_text("// two\n")
        environment = dict(os.environ, PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}",
                           QUICK_LOG=str(self.log), QUICK_METADATA=str(self.tmp / "metadata.json"),
                           QUICK_LAYOUT_RAN="1" if layout_ran else "0")
        # The caller's own build settings are not what is under test.
        for name in ("RUSTUP_TOOLCHAIN", "CARGO_TARGET_DIR", "CARGO_INCREMENTAL", "CARGO_PROFILE_DEV_DEBUG",
                     "CARGO_PROFILE_TEST_DEBUG"):
            environment.pop(name, None)
        result = subprocess.run([shell, "build/ci/quick.sh", *arguments, "HEAD"], cwd=self.tree,
                                env=environment, capture_output=True, text=True)
        calls = self.log.read_text().splitlines() if self.log.exists() else []
        return result, calls

    def test_a_small_crate_runs_in_series_with_the_pin_and_no_debug_override(self):
        result, calls = self.run_quick()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        order = [call.split()[0] for call in calls if not call.startswith("cargo clippy --version")]
        self.assertEqual(order[:2], ["policy.sh", "check-generated.sh"])
        self.assertLess(order.index("clippy_budget.py"), order.index("run-tests.py"))
        clippy = [c for c in calls if c.startswith("clippy_budget.py")][0]
        self.assertIn("--only bfe-client --only bfe-render --only sim", clippy)
        self.assertIn("cargo clippy --manifest-path rust/Cargo.toml --locked --all-targets --no-deps -p bfe-wide",
                      "\n".join(calls))
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        self.assertIn("-p bfe-wide", tests)
        self.assertNotIn("--features", tests)
        pin = quick_select.ROOT.joinpath("rust/rust-toolchain.toml").read_text().split('channel = "')[1].split('"')[0]
        for call in calls:
            if " | " in call:
                self.assertTrue(call.endswith(f" | toolchain={pin} debug= target="), call)
        self.assertIn("<== Tests:", result.stdout)
        self.assertIn("==> Budgets (at ", result.stdout)
        self.assertIn("policy.sh 0", calls)

    def test_a_change_to_the_ci_scripts_runs_the_policy_checks_own_tests(self):
        result, calls = self.run_quick(change="build/ci/notes.txt")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("policy.sh 1", calls)

    def test_parallel_builds_the_budgets_in_their_own_folder(self):
        result, calls = self.run_quick("--parallel")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        budget = [c for c in calls if c.startswith("clippy_budget.py")][0]
        self.assertTrue(budget.endswith("/rust/target/quick-budgets"), budget)
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        self.assertTrue(tests.endswith(" target="), tests)

    def test_a_ui_change_needs_the_layout_tests(self):
        result, calls = self.run_quick(change="rust/bfe-ui/lib.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        self.assertIn("-p bfe-ui --features bfe-ui/game", tests)
        result, _ = self.run_quick(change="rust/bfe-ui/lib.rs", layout_ran=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("bfe-ui test menu_layout ran no test", result.stderr)

    def test_the_generator_runs_the_simulations_generator_tests(self):
        result, calls = self.run_quick(change="rust/sim-gen/lib.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertEqual(len(tests), 1)
        self.assertIn("-p sim --lib -- gen_tests", tests[0])

    @unittest.skipUnless(Path("/bin/bash").exists() and subprocess.run(
        ["/bin/bash", "-c", "[[ ${BASH_VERSINFO[0]} -lt 4 ]]"]).returncode == 0, "no bash 3 here")
    def test_the_system_bash_of_macos(self):
        result, _ = self.run_quick(shell="/bin/bash")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


# cargo: the version check passes, metadata is the small workspace, the rest is logged.
CARGO = """
if arguments[:2] == ["clippy", "--version"]:
    sys.exit(0)
if arguments[0] == "metadata":
    print(open(os.environ["QUICK_METADATA"]).read())
    sys.exit(0)
log()
"""

# run-tests.py: writes the list quick.sh reads, with the layout program when asked to.
RUN_TESTS = """
log()
if "--write-list" in arguments:
    rows = ["bfe-wide lib bfe_wide\\tsome_test\\trun"]
    if os.environ.get("QUICK_LAYOUT_RAN") == "1":
        rows.append("bfe-ui test menu_layout\\tlayout_test\\trun")
    open(arguments[arguments.index("--write-list") + 1], "w").write("\\n".join(rows) + "\\n")
"""


if __name__ == "__main__":
    unittest.main()
