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
from unittest import mock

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
# the renderer with sim, the client with both and bfe-ui; bfe-ui's tests use its test support;
# the desktop crate builds with content.
METADATA = {"packages": [
    package("bfe-wide"), package("sim-gen"), package("v8math"),
    package("sim", "bfe-wide", "v8math", "sim-gen:build"),
    package("bfe-render", "sim"),
    package("bfe-ui-test-support"),
    package("bfe-ui", "bfe-ui-test-support:dev"),
    package("bfe-client", "sim", "bfe-render", "bfe-ui", "bfe-wide:dev"),
    package("content"), package("bfe-desktop", "content"),
]}
METADATA["workspace_members"] = [p["id"] for p in METADATA["packages"]]
# Every crate is tested but the generator, whose tests are in sim.
EVERY = sorted(p["name"] for p in METADATA["packages"] if p["name"] != "sim-gen")


def select(*paths, all_budgets=True):
    crates = quick_select.workspace(METADATA)
    return quick_select.select(list(paths), crates, [c for c in STRICT if c in crates], BUDGETED, all_budgets)


class SelectTest(unittest.TestCase):
    def test_a_small_crate_budgets_only_what_builds_with_it(self):
        chosen = select("rust/bfe-wide/src/lib.rs")
        self.assertEqual(chosen["test"], ["bfe-wide"])
        self.assertEqual(chosen["strict"], ["bfe-wide"])
        # sim links it, the renderer and the client through sim; the client's tests use it too.
        self.assertEqual(chosen["clippy-budget"], ["bfe-client", "bfe-render", "sim"])
        self.assertEqual(chosen["determinism"], ["bfe-wide", "sim"])

    def test_by_default_only_the_edited_crates_are_measured_and_the_rest_named(self):
        chosen = select("rust/bfe-wide/src/lib.rs", all_budgets=False)
        self.assertEqual((chosen["clippy-budget"], chosen["determinism"]), ([], ["bfe-wide"]))
        self.assertEqual(chosen["clippy-budget-ci"], ["bfe-client", "bfe-render", "sim"])
        self.assertEqual(chosen["determinism-ci"], ["sim"])
        chosen = select("rust/sim/src/lib.rs", all_budgets=False)
        self.assertEqual((chosen["clippy-budget"], chosen["clippy-budget-ci"]), (["sim"], ["bfe-client", "bfe-render"]))
        # A budget's own change measures every crate; a manifest, only the edited ones.
        chosen = select("build/ci/clippy-budget.json", all_budgets=False)
        self.assertEqual((chosen["clippy-budget"], chosen["clippy-budget-ci"]), (sorted(BUDGETED), []))
        chosen = select("rust/Cargo.lock", "rust/bfe-render/src/lib.rs", all_budgets=False)
        self.assertEqual((chosen["clippy-budget"], chosen["determinism"]), (["bfe-render"], []))
        self.assertEqual(len(chosen["clippy-budget-ci"]) + 1, len(BUDGETED))
        self.assertEqual(chosen["determinism-ci"], sorted(quick_select.DETERMINISM))

    def test_a_dev_dependency_counts_for_clippy_not_for_the_libraries(self):
        chosen = select("rust/bfe-ui-test-support/src/lib.rs")
        self.assertEqual(chosen["clippy-budget"], [])
        self.assertEqual(chosen["determinism"], [])
        # The layout tests use it.
        self.assertEqual(chosen["test"], ["bfe-ui", "bfe-ui-test-support"])

    def test_the_renderer_budgets_itself_and_the_client(self):
        chosen = select("rust/bfe-render/src/lib.rs")
        self.assertEqual(chosen["clippy-budget"], ["bfe-client", "bfe-render"])
        self.assertEqual(chosen["determinism"], [])

    def test_the_menus_and_languages_run_the_layout_and_translation_tests(self):
        for path in ("rust/bfe-ui/ui/gallery.slint", "rust/bfe-ui/src/lib.rs", "rust/bfe-client/ui/overlay.slint",
                     "rust/bfe-client/src/app/catalogue-fr.json"):
            with self.subTest(path=path):
                chosen = select(path)
                self.assertIn("bfe-ui", chosen["test"])
                self.assertEqual(chosen["features"], ["bfe-ui/game"])
                self.assertEqual(chosen["require"], ["layout", "translation"])
        self.assertEqual(select("rust/bfe-ui-test-support/src/lib.rs")["require"], ["layout"])
        self.assertEqual(select("rust/bfe-wide/src/lib.rs")["features"], [])
        self.assertEqual(select("rust/bfe-wide/src/lib.rs")["require"], [])

    def test_a_language_runs_its_readers_and_the_translation_test_alone(self):
        chosen = select("rust/bfe-client/src/app/catalogue-fr.json")
        # The client and the layout tests read it, and the renderer's build script.
        self.assertEqual(chosen["test"], ["bfe-client", "bfe-render", "bfe-ui"])
        self.assertEqual(chosen["translation"], ["0"])
        # A source the translation test reads, outside the client: the test runs on its own.
        chosen = select("rust/bfe-desktop/src/menu.rs")
        self.assertEqual((chosen["test"], chosen["require"], chosen["translation"]),
                         (["bfe-desktop"], ["translation"], ["1"]))

    def test_a_file_outside_the_crates_tests_its_readers(self):
        # content includes it, and the desktop crate's tests run the tools.
        self.assertEqual(select("tools/swbf2-property-names.txt")["test"], ["bfe-desktop", "content"])
        chosen = select("docs/MODS.md")
        self.assertEqual(chosen["test"], ["bfe-desktop"])
        # No crate's sources changed: nothing for Clippy or the budgets.
        self.assertEqual((chosen["strict"], chosen["clippy-budget"], chosen["determinism"]), ([], [], []))
        self.assertEqual(select("tools/anything.py")["test"], ["bfe-desktop"])

    def test_an_unknown_file_or_a_manifest_tests_every_crate_and_says_which(self):
        for path in ("tests/fixtures/new/record.bin", "rust/bfe-wide/Cargo.toml", "rust/notes.txt", "art/x.png",
                     "notes.bin", "docs/images/shot.png", "tests/data.json"):
            with self.subTest(path=path):
                chosen = select("docs/development.md", path)
                self.assertEqual(chosen["all"], ["1"])
                self.assertEqual(chosen["whole"], [json.dumps(path)])
                self.assertEqual(chosen["test"], EVERY)
        for path in ("README.md", "tests/test_tool.py", "docs/new.md", ".github/workflows/x.yml", "LICENSE",
                     ".gitignore", "tests/check.mjs"):
            with self.subTest(path=path):
                self.assertEqual((select(path)["all"], select(path)["test"]), (["0"], []))

    def test_the_generator_runs_with_the_simulation(self):
        chosen = select("rust/sim-gen/src/lib.rs")
        self.assertEqual(chosen["test"], ["sim"])
        self.assertEqual(chosen["require"], ["generator"])
        self.assertEqual(chosen["strict"], ["sim-gen"])
        # Every crate, as for a manifest: still not sim-gen beside sim.
        chosen = select("rust/Cargo.lock")
        self.assertNotIn("sim-gen", chosen["test"])
        self.assertEqual(chosen["require"], ["generator", "layout", "translation"])

    def test_the_manifest_or_a_patched_crate_tests_and_budgets_everything(self):
        for path in ("rust/Cargo.lock", "rust/wgpu-stencil/src/lib.rs", "rust/.cargo/config.toml"):
            with self.subTest(path=path):
                chosen = select(path)
                self.assertEqual(chosen["all"], ["1"])
                self.assertEqual(chosen["test"], EVERY)
                self.assertEqual(chosen["clippy-budget"], sorted(BUDGETED))
                self.assertEqual(chosen["determinism"], sorted(quick_select.DETERMINISM))

    def test_a_budget_or_its_tools_measure_every_crate(self):
        chosen = select("build/ci/determinism/clippy.toml")
        self.assertEqual(chosen["test"], [])
        self.assertEqual(chosen["clippy-budget"], sorted(BUDGETED))
        self.assertEqual(chosen["determinism"], sorted(quick_select.DETERMINISM))

    def test_a_budget_is_measured_beside_a_change_that_tests_every_crate(self):
        for other in ("rust/Cargo.lock", "unknown.bin"):
            chosen = select("build/ci/determinism/clippy.toml", other, all_budgets=False)
            self.assertEqual(chosen["all"], ["1"], other)
            self.assertEqual(chosen["clippy-budget"], sorted(BUDGETED), other)
            self.assertEqual(chosen["determinism"], sorted(quick_select.DETERMINISM), other)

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
        for name in ("quick.sh", "quick_select.py", "test_quick_inputs.py", "linux.sh"):
            shutil.copy(HERE / name, tree / "build/ci" / name)
        shutil.copy(ROOT / "rust/rust-toolchain.toml", tree / "rust/rust-toolchain.toml")
        # The members, for the scan of what an edited Rust file reads.
        (tree / "rust/Cargo.toml").write_text(
            "[workspace]\nmembers = " + json.dumps([p["name"] for p in METADATA["packages"]]) + "\n")
        metadata = json.loads(json.dumps(METADATA).replace(str(ROOT), str(tree)))
        for entry in metadata["packages"]:
            Path(entry["manifest_path"]).parent.mkdir(parents=True, exist_ok=True)
            (Path(entry["manifest_path"]).parent / "lib.rs").write_text("// one\n")
        (self.tmp / "metadata.json").write_text(json.dumps(metadata))
        for script in ("policy.sh", "check-generated.sh"):
            write_executable(tree / "build/ci" / script,
                             f"echo {script} ${{BFE_POLICY_TOOL_TESTS:-unset}} >> \"$QUICK_LOG\"\n")
        # The files in the index the policy is given, one line each.
        with open(tree / "build/ci/policy.sh", "a") as script:
            script.write('GIT_INDEX_FILE="$BFE_POLICY_INDEX" git ls-files | sed "s/^/policy sees /" >> "$QUICK_LOG"\n')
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
        # The system tools the build needs: a C compiler, and pkg-config with the libraries,
        # but for the one QUICK_MISSING_LIBRARY names.
        write_executable(self.bin / "cc", "#!/bin/sh\nexit 0\n")
        write_executable(self.bin / "pkg-config",
                         '#!/bin/sh\n[ "$1" = --exists ] && [ "$2" = "${QUICK_MISSING_LIBRARY:-}" ] && exit 1\nexit 0\n')
        self.tree = tree
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "base")
        self.log = self.tmp / "log"

    def git(self, *arguments):
        subprocess.run(["git", *arguments], cwd=self.tree, check=True)

    def run_quick(self, *arguments, change="rust/bfe-wide/lib.rs", layout_ran=True, translation_ran=True,
                  shell="bash"):
        if change:
            (self.tree / change).parent.mkdir(parents=True, exist_ok=True)
            (self.tree / change).write_text("// two\n")
        environment = dict(os.environ, PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}",
                           QUICK_LOG=str(self.log), QUICK_METADATA=str(self.tmp / "metadata.json"),
                           QUICK_LAYOUT_RAN="1" if layout_ran else "0",
                           QUICK_TRANSLATION_RAN="1" if translation_ran else "0")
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
        order = [call.split()[0] for call in calls
                 if not call.startswith(("cargo clippy --version", "policy sees "))]
        self.assertEqual(order[:2], ["policy.sh", "check-generated.sh"])
        # bfe-wide is in no Clippy budget: the crates built with it are left to CI, and named.
        self.assertNotIn("clippy_budget.py", order)
        self.assertLess(order.index("determinism.py"), order.index("run-tests.py"))
        self.assertIn("Clippy budget: bfe-client bfe-render sim; determinism budget: sim", result.stdout)
        self.assertIn("(Clippy budget: bfe-client bfe-render sim)", result.stdout)
        self.assertIn("==> Budgets not measured here", result.stdout)
        self.assertIn("cargo clippy --manifest-path rust/Cargo.toml --locked --all-targets --no-deps -p bfe-wide",
                      "\n".join(calls))
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        self.assertIn("-p bfe-wide", tests)
        self.assertNotIn("--features", tests)
        pin = quick_select.ROOT.joinpath("rust/rust-toolchain.toml").read_text().split('channel = "')[1].split('"')[0]
        # The budgets each build in a folder of their own, everything else in cargo's own.
        for call in calls:
            if " | " in call:
                settings, _, folder = call.rpartition(" target=")
                self.assertTrue(settings.endswith(f" | toolchain={pin} debug="), call)
                expected = "/rust/target/quick-determinism" if call.startswith("determinism.py") else ""
                self.assertTrue(folder.endswith(expected) if expected else folder == "", call)
        self.assertIn("<== Tests:", result.stdout)
        self.assertIn("==> Budgets (at ", result.stdout)
        self.assertIn("policy.sh 0", calls)

    def test_all_budgets_measures_every_crate_built_with_the_change(self):
        result, calls = self.run_quick("--all-budgets")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        clippy = [c for c in calls if c.startswith("clippy_budget.py")][0]
        self.assertIn("--only bfe-client --only bfe-render --only sim", clippy)
        self.assertNotIn("Budgets not measured here", result.stdout)

    def test_the_policy_sees_files_not_yet_added_and_the_index_is_left_alone(self):
        (self.tree / "rust/content/lib.rs").write_text("// edited, not added\n")
        result, calls = self.run_quick(change="rust/bfe-wide/new.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("policy sees rust/bfe-wide/new.rs", calls)
        status = subprocess.run(["git", "status", "--porcelain"], cwd=self.tree, capture_output=True,
                                text=True, check=True).stdout
        self.assertIn("?? rust/bfe-wide/new.rs", status)
        self.assertIn(" M rust/content/lib.rs", status)

    def test_a_change_to_the_ci_scripts_runs_the_policy_checks_own_tests(self):
        result, calls = self.run_quick(change="build/ci/notes.txt")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("policy.sh 1", calls)

    def test_parallel_builds_the_budgets_in_their_own_folder(self):
        result, calls = self.run_quick("--parallel", "--all-budgets")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        budget = [c for c in calls if c.startswith("clippy_budget.py")][0]
        self.assertTrue(budget.endswith("/rust/target/quick-budgets/quick-clippy-budget"), budget)
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        self.assertTrue(tests.endswith(" target="), tests)

    def test_a_ui_change_needs_the_layout_and_translation_tests(self):
        result, calls = self.run_quick(change="rust/bfe-ui/lib.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertIn("-p bfe-ui --features bfe-ui/game", tests[0])
        self.assertIn("-p bfe-client --lib -- app::text_language::coverage::", tests[1])
        result, _ = self.run_quick(change="rust/bfe-ui/lib.rs", layout_ran=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no menu_layout:: test of bfe-ui test ui_suite ran", result.stderr)
        result, _ = self.run_quick(change="rust/bfe-ui/lib.rs", translation_ran=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the translation tests were not built or were skipped", result.stderr)

    def test_an_overlay_edit_runs_the_client_and_both_required_tests(self):
        result, calls = self.run_quick(change="rust/bfe-client/ui/overlay.slint")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertEqual(len(tests), 1)
        self.assertIn("-p bfe-client -p bfe-ui --features bfe-ui/game", tests[0])
        self.assertNotEqual(self.run_quick(change="rust/bfe-client/ui/overlay.slint", translation_ran=False)[0]
                            .returncode, 0)

    def test_a_catalogue_runs_the_client_and_both_required_tests(self):
        result, calls = self.run_quick(change="rust/bfe-client/src/app/catalogue-fr.json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertIn("-p bfe-client -p bfe-render -p bfe-ui --features bfe-ui/game", tests[0])
        self.assertNotEqual(self.run_quick(change="rust/bfe-client/src/app/catalogue-fr.json",
                                           layout_ran=False)[0].returncode, 0)

    def test_files_outside_the_crates_test_their_readers(self):
        for change, crate in (("tools/swbf2-property-names.txt", "content"), ("docs/MODS.md", "bfe-desktop")):
            with self.subTest(change=change):
                self.log.unlink(missing_ok=True)
                result, calls = self.run_quick(change=change)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                tests = [c for c in calls if c.startswith("run-tests.py")]
                self.assertIn(f"-p {crate} ", tests[0])

    def test_an_unknown_file_tests_every_crate_and_says_so(self):
        result, calls = self.run_quick(change="tests/fixtures/new/record.bin")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('every crate is tested: "tests/fixtures/new/record.bin"', result.stdout)
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        for name in EVERY:
            self.assertIn(f"-p {name} ", tests + " ")

    @unittest.skipUnless(sys.platform.startswith("linux"), "the Linux libraries")
    def test_a_missing_library_is_named_before_anything_builds(self):
        os.environ["QUICK_MISSING_LIBRARY"] = "alsa"
        self.addCleanup(os.environ.pop, "QUICK_MISSING_LIBRARY")
        result, calls = self.run_quick()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("error: the build needs the alsa development files", result.stderr)
        self.assertIn("libasound2-dev", result.stderr)
        self.assertEqual(calls, [])

    def test_the_result_is_called_partial(self):
        result, _ = self.run_quick()
        self.assertIn("It is a partial check", result.stdout)
        self.assertNotIn("all good", result.stdout.lower())

    def test_an_unchanged_tree_says_what_to_do(self):
        result, calls = self.run_quick(change=None)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("run it after an edit", result.stdout)
        self.assertFalse([c for c in calls if c.startswith("run-tests.py")])

    def test_the_generator_runs_with_the_simulation(self):
        result, calls = self.run_quick(change="rust/sim-gen/lib.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertEqual(len(tests), 1)
        self.assertIn("-p sim ", tests[0])
        self.assertNotIn("sim-gen", tests[0])
        # Its own tests run apart: beside sim, cargo would build sim's programs twice.
        self.assertTrue([c for c in calls if c.startswith("cargo test ") and "-p sim-gen" in c], calls)

    def test_a_crate_whose_tests_did_not_run_fails(self):
        (self.tree / "rust/v8math/lib.rs").write_text("// changed\n")
        for variable in ("QUICK_SILENT", "QUICK_IGNORED"):
            with self.subTest(variable=variable), mock.patch.dict(os.environ, {variable: "bfe-wide"}):
                result, _ = self.run_quick()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("no test of bfe-wide ran that is not ignored", result.stderr)
                self.assertNotIn("steps passed", result.stdout)

    def test_the_generator_needs_its_tests_in_sim(self):
        with mock.patch.dict(os.environ, {"QUICK_GEN": "ignored"}):
            result, _ = self.run_quick(change="rust/sim-gen/lib.rs")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no gen_tests:: test of sim lib bfe_sim ran", result.stderr)

    def test_an_edited_rust_file_that_reads_an_unlisted_file_stops_the_check(self):
        (self.tree / "docs").mkdir()
        (self.tree / "docs/new name.md").write_text("data\n")
        (self.tree / "rust/bfe-wide/lib.rs").write_text('const S: &str = include_str!("../../docs/new name.md");\n')
        result, calls = self.run_quick(change=None)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('bfe-wide reads "docs/new name.md", which INPUTS', result.stderr)
        self.assertFalse(any(c.startswith("run-tests.py") for c in calls))

    def test_empty_metadata_or_an_answer_without_its_fields_stops_the_check(self):
        (self.tmp / "metadata.json").write_text(json.dumps({"packages": [], "workspace_members": []}))
        result, calls = self.run_quick()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no workspace members", result.stderr)
        selector = self.tree / "build/ci/quick_select.py"
        for answer in ("oops", "all 0\ntest bfe-wide"):
            with self.subTest(answer=answer):
                selector.write_text(f"print({answer!r})\n")
                result, calls = self.run_quick()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("the selector's answer is incomplete or unexpected", result.stderr)
                self.assertFalse(any(c.startswith("run-tests.py") for c in calls))

    def test_failed_metadata_stops_the_check(self):
        (self.tmp / "metadata.json").write_text("broken")
        result, _ = self.run_quick()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("steps passed", result.stdout)

    def test_a_quoted_path_still_selects_the_crate(self):
        result, calls = self.run_quick(change="rust/bfe-wide/\u00e9t\u00e9.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(any(c.startswith("run-tests.py") and "-p bfe-wide" in c for c in calls))

    def test_moving_a_file_out_of_a_crate_tests_its_old_owner(self):
        self.git("mv", "rust/bfe-wide/lib.rs", "README.md")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "move")
        result, calls = self.run_quick("HEAD^", change="NOTES.md")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(any(c.startswith("run-tests.py") and "-p bfe-wide" in c for c in calls))

    def test_a_newline_in_a_path_keeps_its_owner(self):
        result, calls = self.run_quick(change="rust/bfe-wide/two\nlines.rs")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertEqual(len(tests), 1)
        self.assertIn("-p bfe-wide ", tests[0])
        self.assertNotIn("-p content", tests[0])
        # Outside every crate, the same name is unknown: every crate, and the name shown on one line.
        result, calls = self.run_quick(change="tests/fixtures/two\nlines.bin")
        self.assertIn('every crate is tested: "tests/fixtures/two\\nlines.bin"', result.stdout)

    def test_the_lock_file_tests_every_crate(self):
        (self.tree / "rust/Cargo.lock").write_text("# changed\n")
        result, calls = self.run_quick(change=None)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('every crate is tested: "rust/Cargo.lock"', result.stdout)
        tests = [c for c in calls if c.startswith("run-tests.py")][0]
        for name in EVERY:
            self.assertIn(f"-p {name} ", tests + " ")

    def test_deleting_a_file_tests_its_crate(self):
        self.git("rm", "-q", "rust/content/lib.rs")
        result, calls = self.run_quick(change=None)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("-p content ", [c for c in calls if c.startswith("run-tests.py")][0])

    def test_renaming_a_file_inside_a_crate_tests_the_crate(self):
        self.git("mv", "rust/content/lib.rs", "rust/content/main.rs")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "rename")
        result, calls = self.run_quick("HEAD^", change=None)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        tests = [c for c in calls if c.startswith("run-tests.py")]
        self.assertIn("-p content ", tests[0])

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

# run-tests.py: writes the list quick.sh reads, with the layout and translation tests of the
# crates it tests unless told they did not run.
RUN_TESTS = """
log()
if "--write-list" in arguments:
    crates = [arguments[i + 1] for i, a in enumerate(arguments) if a == "-p"]
    # Each crate's own test, but for the ones QUICK_SILENT names (none listed) or QUICK_IGNORED
    # names (listed as ignored); sim's library holds the generator's tests.
    silent = os.environ.get("QUICK_SILENT", "").split()
    ignored = os.environ.get("QUICK_IGNORED", "").split()
    rows = ["%s lib %s\\tsome_test\\t%s" % (c, c.replace("-", "_"), "ignored" if c in ignored else "run")
            for c in crates if c not in silent]
    if "sim" in crates and "sim" not in silent:
        rows.append("sim lib bfe_sim\\tgen_tests::a_test\\t" + os.environ.get("QUICK_GEN", "run"))
    # The layout tests are a module of the merged ui_suite: when they "did not run", another module
    # of that suite ran and a layout test was only listed as ignored.
    if "bfe-ui" in crates:
        rows.append("bfe-ui test ui_suite\\tsettings_page::a_test\\trun")
        rows.append("bfe-ui test ui_suite\\tmenu_layout::a_test\\t" + (
            "run" if os.environ.get("QUICK_LAYOUT_RAN") == "1" else "ignored"))
    if "bfe-client" in crates:
        rows.append("bfe-client lib bfe_client\\tapp::text_language::coverage::a_test\\t" + (
            "run" if os.environ.get("QUICK_TRANSLATION_RAN") == "1" else "ignored"))
    open(arguments[arguments.index("--write-list") + 1], "w").write("\\n".join(rows) + "\\n")
"""


if __name__ == "__main__":
    unittest.main()
