"""build/ci/cache_key.py: no compiled dependency cache is used unless the digest vouches for the
build inputs, and any doubt means no cache at all."""
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "build" / "ci"))
import cache_key  # noqa: E402

RUSTC = "rustc 1.99.0 (aaaaaaaaa 2026-12-01)\nbinary: rustc\nhost: x86_64-unknown-linux-gnu\nrelease: 1.99.0\n"
CARGO = "cargo 1.99.0 (bbbbbbbbb 2026-11-20)\n"


def tools(rustc=RUSTC, at_root=None):
    """A stand-in for running rustc and cargo: at_root answers for the repository root."""
    def run(command, folder, toolchain):
        text = rustc if command[0] == "rustc" else CARGO
        if at_root is not None and command[0] == "rustc" and folder.name != "rust":
            text = at_root
        return text
    return run


class Tree:
    """A checkout with two patched crates, a wrapper and an unrelated script."""

    def __init__(self, directory):
        self.root = Path(directory).resolve()
        self.write("rust/rust-toolchain.toml", '[toolchain]\nchannel = "1.99.0"\n')
        self.write("rust/Cargo.toml", '[workspace]\nmembers = ["app"]\n[profile.release]\nlto = true\n'
                                      '[patch.crates-io]\nfirst = { path = "first" }\n'
                                      'second = { path = "../second" }\n')
        self.write("rust/Cargo.lock", "# one\n")
        for name, folder in (("first", "rust/first"), ("second", "second")):
            self.write(f"{folder}/Cargo.toml", f'[package]\nname = "{name}"\nversion = "1.0.0"\n')
            self.write(f"{folder}/src/lib.rs", "pub fn answer() -> i32 { 1 }\n")
        self.write("build/ci/rustc-gate.sh", "exec \"$@\"\n")
        self.write("build/ci/linux.sh", "echo tests\n")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def digest(self, environment=None, run=None, target=None):
        # Cargo's home of its own, so that the machine's does not count.
        environment = {"CARGO_HOME": str(self.root / "cargo-home"), **(environment or {})}
        return cache_key.digest(self.root, target, environment, run or tools())

    def times(self):
        return {p: p.stat().st_mtime for p in self.root.rglob("*") if p.is_file() and not p.is_symlink()}


class DigestTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.tree = Tree(self.directory.name)
        self.before = self.tree.digest()

    def tearDown(self):
        self.directory.cleanup()

    def test_it_is_64_hex_characters_and_repeats(self):
        self.assertRegex(self.before, r"^[0-9a-f]{64}$")
        self.assertEqual(self.tree.digest(), self.before)

    def test_a_changed_wrapper_changes_it(self):
        """A wrapper passes other flags under the same name: Cargo sees the same command."""
        self.tree.write("build/ci/rustc-gate.sh", "exec \"$@\" --cfg wrapper_b\n")
        self.assertNotEqual(self.tree.digest(), self.before)

    def test_a_wrapper_named_by_a_variable_counts_by_its_contents(self):
        wrapper = self.tree.write("elsewhere/wrap.sh", "exec \"$@\"\n")
        named = self.tree.digest({"RUSTC_WRAPPER": str(wrapper)})
        wrapper.write_text("exec \"$@\" -Dmissing-docs\n")
        self.assertNotEqual(self.tree.digest({"RUSTC_WRAPPER": str(wrapper)}), named)
        with self.assertRaises(cache_key.Doubt):
            self.tree.digest({"RUSTC_WRAPPER": str(self.tree.root / "missing.sh")})

    def test_a_wrapper_cargo_names_from_elsewhere_is_refused(self):
        """Cargo's own variables and configuration name wrappers too: the digest saw only the
        name, so a changed wrapper under it kept the key and a stale library was linked."""
        wrapper = self.tree.write("wrap.sh", "exec \"$@\"\n")
        for name in ("CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC",
                     "RUSTC", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER"):
            with self.assertRaises(cache_key.Doubt, msg=name):
                self.tree.digest({name: str(wrapper)})
        for place in ("rust/.cargo", ".cargo", "cargo-home"):
            for file in ("config.toml", "config"):
                for text in (f'[build]\nrustc-wrapper = "{wrapper.as_posix()}"\n', f'[build]\nrustc = "{wrapper.as_posix()}"\n',
                             f'[build]\nrustc-workspace-wrapper = "{wrapper.as_posix()}"\n',
                             f'[target.x86_64-unknown-linux-gnu]\nlinker = "{wrapper.as_posix()}"\n'):
                    config = self.tree.write(f"{place}/{file}", text)
                    with self.assertRaises(cache_key.Doubt, msg=f"{place}/{file}: {text}"):
                        self.tree.digest()
                    config.unlink()
        self.assertEqual(self.tree.digest(), self.before)

    def test_every_cargo_configuration_counts(self):
        """Extensionless ones, the folders above the checkout's rust/ and Cargo's home."""
        for place in ("rust/.cargo/config", ".cargo/config", "cargo-home/config.toml"):
            config = self.tree.write(place, '[env]\nRUST_MIN_STACK = "8388608"\n')
            self.assertNotEqual(self.tree.digest(), self.before, place)
            config.unlink()

    def test_flags_runner_target_profile_and_compiler_change_it(self):
        self.assertNotEqual(self.tree.digest({"RUSTFLAGS": "--cfg flag"}), self.before)
        self.assertNotEqual(self.tree.digest({"CARGO_PROFILE_RELEASE_LTO": "off"}), self.before)
        self.assertNotEqual(self.tree.digest({"ImageVersion": "20270101.1"}), self.before)
        self.assertNotEqual(self.tree.digest(target="aarch64-unknown-linux-gnu"), self.before)
        self.assertNotEqual(self.tree.digest(run=tools(RUSTC.replace("aaaaaaaaa", "ccccccccc"))), self.before)
        self.tree.write("rust/Cargo.toml", self.tree.root.joinpath("rust/Cargo.toml").read_text()
                        .replace("lto = true", "lto = false"))
        self.assertNotEqual(self.tree.digest(), self.before)

    def test_a_patched_crate_change_changes_it(self):
        self.tree.write("second/src/lib.rs", "pub fn answer() -> i32 { 2 }\n")
        self.assertNotEqual(self.tree.digest(), self.before)

    @unittest.skipIf(os.name == "nt", "file permissions")
    def test_a_patched_crate_permission_change_changes_it(self):
        os.chmod(self.tree.root / "second/src/lib.rs", 0o755)
        self.assertNotEqual(self.tree.digest(), self.before)

    def test_what_cargo_tracks_itself_or_does_not_build_keeps_it(self):
        """An unrelated script, the job count, Cargo.lock (the key's last part) and the members."""
        self.tree.write("build/ci/linux.sh", "echo other tests\n")
        self.tree.write("rust/Cargo.lock", "# two\n")
        self.tree.write("rust/Cargo.toml", self.tree.root.joinpath("rust/Cargo.toml").read_text()
                        .replace('members = ["app"]', 'members = ["app", "tool"]'))
        self.assertEqual(self.tree.digest({"CARGO_BUILD_JOBS": "6", "CARGO_TARGET_DIR": "x"}), self.before)

    def test_another_compiler_than_the_pin_is_refused(self):
        with self.assertRaises(cache_key.Doubt):
            self.tree.digest(run=tools(RUSTC.replace("release: 1.99.0", "release: 1.98.0")))
        # The Mac package builds from the repository root, where the toolchain file does not apply.
        with self.assertRaises(cache_key.Doubt):
            self.tree.digest(run=tools(at_root=RUSTC.replace("aaaaaaaaa", "ccccccccc")))

    def test_a_toolchain_pin_that_is_not_one_release_is_refused(self):
        self.tree.write("rust/rust-toolchain.toml", '[toolchain]\nchannel = "stable"\n')
        with self.assertRaises(cache_key.Doubt):
            self.tree.digest()

    def test_the_key_check_before_a_save(self):
        key = f"deps-v2-linux-x64-{self.before}-0123"
        self.assertTrue(cache_key.carries(key, self.before))
        self.assertFalse(cache_key.carries(key, self.tree.digest({"RUSTFLAGS": "-Copt-level=1"})))
        self.assertFalse(cache_key.carries("deps-v2-linux-x64--0123", ""))


class SettleTest(unittest.TestCase):
    """settle checks every input before it changes any file time."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.tree = Tree(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def settle(self):
        return cache_key.settle(self.tree.root, None, {"CARGO_HOME": str(self.tree.root / "cargo-home")}, tools())

    def refused(self):
        before = self.tree.times()
        with self.assertRaises(cache_key.Doubt):
            self.settle()
        self.assertEqual(self.tree.times(), before, "a file time changed before the refusal")

    def test_the_patched_files_get_the_fixed_time(self):
        self.assertRegex(self.settle(), r"^[0-9a-f]{64}$")
        for name in ("rust/first/src/lib.rs", "second/Cargo.toml"):
            self.assertEqual((self.tree.root / name).stat().st_mtime, cache_key.SETTLED)
        self.assertNotEqual((self.tree.root / "build/ci/linux.sh").stat().st_mtime, cache_key.SETTLED)

    @unittest.skipIf(os.name == "nt", "symbolic links need rights on Windows")
    def test_a_linked_file_is_refused(self):
        """Two sources behind one link gave one key and two different programs."""
        self.tree.write("second/src/variant.rs", "pub fn answer() -> i32 { -2 }\n")
        (self.tree.root / "second/src/lib.rs").unlink()
        os.symlink("variant.rs", self.tree.root / "second/src/lib.rs")
        self.refused()

    @unittest.skipIf(os.name == "nt", "symbolic links need rights on Windows")
    def test_a_linked_folder_is_refused(self):
        shutil.move(str(self.tree.root / "second"), str(self.tree.root / "real"))
        os.symlink("real", self.tree.root / "second")
        self.refused()
        os.unlink(self.tree.root / "second")
        (self.tree.root / "second").mkdir()
        self.tree.write("second/Cargo.toml", '[package]\nname = "second"\nversion = "1.0.0"\n')
        os.symlink(self.tree.root / "real/src", self.tree.root / "second/src")
        self.refused()

    def test_a_crate_outside_the_checkout_is_refused(self):
        self.tree.write("rust/Cargo.toml", self.tree.root.joinpath("rust/Cargo.toml").read_text()
                        .replace('path = "../second"', 'path = "../../second"'))
        self.refused()

    @unittest.skipUnless(hasattr(os, "mkfifo"), "named pipes")
    def test_a_file_that_is_not_plain_is_refused(self):
        os.mkfifo(self.tree.root / "second/src/pipe")
        self.refused()

    @unittest.skipIf(os.name == "nt" or os.geteuid() == 0, "permissions do not stop this user")
    def test_an_unreadable_file_or_folder_is_refused(self):
        secret = self.tree.write("second/src/hidden.rs", "pub fn hidden() {}\n")
        secret.chmod(0)
        try:
            self.refused()
        finally:
            secret.chmod(0o644)
        folder = self.tree.root / "second/src/inner"
        folder.mkdir()
        self.tree.write("second/src/inner/deep.rs", "\n")
        folder.chmod(0)
        try:
            self.refused()
        finally:
            folder.chmod(0o755)

    def test_a_build_script_or_an_outside_include_is_refused(self):
        self.tree.write("second/build.rs", "fn main() {}\n")
        self.refused()
        (self.tree.root / "second/build.rs").unlink()
        self.tree.write("second/src/lib.rs", 'pub const TEXT: &str = include_str!("../../notes.txt");\n')
        self.refused()

    def test_a_missing_crate_is_refused(self):
        shutil.rmtree(self.tree.root / "second")
        self.refused()


@unittest.skipIf(os.name == "nt" or not shutil.which("bash"), "the step runs in bash on the runners")
class DigestStepTest(unittest.TestCase):
    """build/ci/cache-digest.sh, the actions' step: a failure writes no digest."""

    def run_step(self, settle):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            stub = folder / "python"
            stub.write_text(f"#!/bin/sh\nif [ \"$2\" = pin ]; then echo 1.99.0; exit 0; fi\n{settle}\n")
            stub.chmod(0o755)
            output, environment = folder / "output", folder / "env"
            output.write_text("")
            environment.write_text("")
            result = subprocess.run(["bash", str(ROOT / "build/ci/cache-digest.sh")], stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True,
                                    env=dict(os.environ, BFE_CACHE_PYTHON=str(stub), GITHUB_OUTPUT=str(output),
                                             GITHUB_ENV=str(environment)))
            return result.returncode, output.read_text(), environment.read_text()

    def test_a_failing_helper_fails_the_step_and_writes_nothing(self):
        status, output, _ = self.run_step("exit 1")
        self.assertNotEqual(status, 0)
        self.assertEqual(output, "")

    def test_a_malformed_digest_fails_the_step_and_writes_nothing(self):
        for text in ("", "abc", "A" * 64, "0" * 63, "0" * 64 + "0"):
            status, output, _ = self.run_step(f"echo '{text}'")
            self.assertNotEqual(status, 0, text)
            self.assertEqual(output, "", text)

    def test_a_digest_is_written_and_the_job_pinned(self):
        status, output, environment = self.run_step(f"echo {'0a' * 32}")
        self.assertEqual(status, 0)
        self.assertEqual(output, f"digest={'0a' * 32}\n")
        self.assertEqual(environment, "RUSTUP_TOOLCHAIN=1.99.0\n")


class ActionsTest(unittest.TestCase):
    """Every restore of compiled output is behind the digest step, and every key carries it."""

    def steps(self, action):
        text = (ROOT / ".github/actions" / action / "action.yml").read_text()
        return re.split(r"\n    - ", text.split("\n  steps:\n", 1)[1])

    def test_compiled_restores_need_the_digest_in_every_key(self):
        for action in ("restore-cargo-deps", "restore-release-deps"):
            compiled = [s for s in self.steps(action) if "rust/target/" in s and "cache/restore" in s]
            self.assertEqual(len(compiled), 1, action)
            step = compiled[0]
            self.assertIn("if: steps.compat.outcome == 'success'", step)
            keys = re.findall(r"^\s+key: (.*)$", step, re.M)
            prefixes = re.findall(r"^\s{10}(\S.*)$", step.split("restore-keys:")[1], re.M) \
                if "restore-keys:" in step else []
            for key in keys + prefixes:
                self.assertIn("steps.compat.outputs.digest", key, f"{action}: {key}")
                self.assertRegex(key, r"deps-v2-", f"{action}: {key}")
            compat = [s for s in self.steps(action) if re.search(r"\bid: compat\n", s)]
            self.assertEqual(len(compat), 1, action)
            self.assertIn("continue-on-error: true", compat[0])
            self.assertIn("build/ci/cache-digest.sh", compat[0])

    def test_release_compiled_output_is_exact_or_nothing(self):
        compiled = [s for s in self.steps("restore-release-deps") if "rust/target/" in s]
        self.assertTrue(compiled)
        for step in compiled:
            self.assertNotIn("restore-keys", step)
            self.assertNotIn(".cargo/registry", step)

    def test_saves_check_the_digest_again(self):
        for action in ("save-cargo-deps", "save-release-deps"):
            steps = self.steps(action)
            check = [s for s in steps if re.search(r"\bid: check\n", s)]
            self.assertEqual(len(check), 1, action)
            self.assertIn("cache_key.py check", check[0])
            for step in steps:
                if "prune_target.py" in step or ("cache/save" in step and "rust/target/" in step):
                    self.assertIn("if: steps.check.outcome == 'success'", step, action)


def workflow(name):
    """The block mappings and lists of a workflow file, with scalars as text: enough of YAML for
    the keys, environments, runners and steps read here (no PyYAML on every runner)."""
    lines = []
    for line in (ROOT / ".github/workflows" / name).read_text().splitlines():
        stripped = line.strip()
        if stripped and not stripped.startswith("#"):
            lines.append((len(line) - len(line.lstrip(" ")), line.strip()))

    def scalar(text):
        text = text.split(" #", 1)[0].strip()
        return text[1:-1] if len(text) > 1 and text[0] == text[-1] and text[0] in "'\"" else text

    def node(index, indent):
        if lines[index][1].startswith("- "):
            items = []
            while index < len(lines) and lines[index][0] == indent and lines[index][1].startswith("- "):
                rest = lines[index][1][2:]
                if re.match(r"^[\w-]+:( |$)", rest):
                    lines[index] = (indent + 2, rest)
                    item, index = mapping(index, indent + 2)
                else:
                    item, index = scalar(rest), index + 1
                items.append(item)
            return items, index
        return mapping(index, indent)

    def mapping(index, indent):
        result = {}
        while index < len(lines) and lines[index][0] == indent and not lines[index][1].startswith("- "):
            key, _, value = lines[index][1].partition(":")
            value = value.strip()
            index += 1
            if value in ("|", ">", "|-", ">-"):
                block = []
                while index < len(lines) and lines[index][0] > indent:
                    block.append(lines[index][1])
                    index += 1
                result[key] = "\n".join(block)
            elif value:
                result[key] = scalar(value)
            elif index < len(lines) and lines[index][0] > indent:
                result[key], index = node(index, lines[index][0])
            elif index < len(lines) and lines[index][0] == indent and lines[index][1].startswith("- "):
                result[key], index = node(index, indent)
            else:
                result[key] = None
        return result, index

    return node(0, 0)[0]


# The runners' own variables, the same for one label whichever workflow runs on it.
RUNNERS = {
    "ubuntu-24.04": {"RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "ImageOS": "ubuntu24"},
    "ubuntu-24.04-arm": {"RUNNER_OS": "Linux", "RUNNER_ARCH": "ARM64", "ImageOS": "ubuntu24"},
    "windows-latest": {"RUNNER_OS": "Windows", "RUNNER_ARCH": "X64", "ImageOS": "win25"},
    "macos-15": {"RUNNER_OS": "macOS", "RUNNER_ARCH": "ARM64", "ImageOS": "macos15"},
}


class WorkflowKeysTest(unittest.TestCase):
    """The CI app jobs read the compiled release dependencies that only the release workflow writes,
    under exact keys: for each platform they share, both must ask for the same key."""

    def restores(self, name, action="restore-release-deps", writers=False):
        """For each cache name, the (runner, target, environment) of the jobs that restore it, or
        with writers only of those that also save it."""
        found = {}
        top = workflow(name)
        for job in top["jobs"].values():
            steps = job.get("steps") or []
            saves = any(str(step.get("uses", "")).startswith("./.github/actions/save-") for step in steps)
            for step in steps:
                if step.get("uses") == f"./.github/actions/{action}" and (saves or not writers):
                    environment = {**(top.get("env") or {}), **(job.get("env") or {}), **(step.get("env") or {})}
                    with_ = step.get("with") or {}
                    use = (job["runs-on"], with_.get("target"), environment)
                    found.setdefault(with_["name"], []).append(use)
                    if with_.get("fallback") and not writers:
                        found.setdefault(with_["fallback"], []).append(use)
        return found

    def key(self, runner, target, environment):
        self.assertIn(runner, RUNNERS)
        home = tempfile.mkdtemp()
        try:
            environment = {**environment, **RUNNERS[runner], "ImageVersion": "20270101.1", "CARGO_HOME": home}
            return cache_key.digest(ROOT, target, environment, tools())
        finally:
            os.rmdir(home)

    def test_each_ci_reader_asks_for_the_release_writers_key(self):
        readers, writers = self.restores("ci.yml"), self.restores("release.yml")
        self.assertTrue(readers)
        for name, uses in readers.items():
            self.assertEqual(len(writers.get(name, [])), 1, f"{name}: one release job writes it")
            wanted = {self.key(*writer) for writer in writers[name]}
            for reader in uses:
                self.assertEqual(reader[:2], writers[name][0][:2], f"{name}: runner and target")
                self.assertEqual({self.key(*reader)}, wanted, f"{name}: compiled key")

    def test_each_ci_cache_reader_asks_for_its_writers_key(self):
        """Including a fallback to another job's cache, whose digest must be the reader's too."""
        readers = self.restores("ci.yml", "restore-cargo-deps")
        writers = self.restores("ci.yml", "restore-cargo-deps", writers=True)
        self.assertIn("linux-x64-lint", readers)
        for name, uses in readers.items():
            self.assertTrue(writers.get(name), f"{name}: a job saves it")
            wanted = {self.key(*writer) for writer in writers[name]}
            self.assertEqual(len(wanted), 1, f"{name}: its writers agree")
            for reader in uses:
                self.assertEqual({self.key(*reader)}, wanted, f"{name}: compiled key")

    def test_the_pull_requests_release_caches_are_built_as_the_pull_requests_build(self):
        """Their key cannot tell how the job that saves them builds: the same script must."""
        jobs = workflow("ci.yml")["jobs"]
        for writer, reader, name, script in (
                ("windows-app-deps", "windows-app", "windows-x64-app-pr", "build/ci/windows-app.sh"),
                ("linux-arm64-app-deps", "linux-arm64", "linux-arm64-app-pr", "build/ci/linux-arm64-app.sh")):
            for job in (writer, reader):
                steps = jobs[job]["steps"]
                self.assertIn(name, [(step.get("with") or {}).get("name") for step in steps], job)
                self.assertIn(script, cache_key.FILES)
                self.assertTrue(any(script in str(step.get("run", "")) for step in steps), job)
            runs = [str(step.get("run", "")).strip() for step in jobs[writer]["steps"]]
            self.assertIn(f"bash {script} pr-deps", runs)
            runs = [str(step.get("run", "")).strip() for step in jobs[reader]["steps"]]
            self.assertTrue([run for run in runs if run.startswith(f"bash {script} ")], reader)

    def test_only_the_release_workflow_writes_release_dependencies(self):
        self.assertNotIn("save-release-deps", (ROOT / ".github/workflows/ci.yml").read_text())


if __name__ == "__main__":
    unittest.main()
