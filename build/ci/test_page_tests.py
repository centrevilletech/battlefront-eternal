#!/usr/bin/env python3
"""Tests for build/ci/page-tests.sh: when the two tests that read pages under docs/ run."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
GUIDE = "mods::catalogue::tests::the_remaster_file_page_matches_the_guide_and_can_change_online"
PAGE = "the_committed_parity_page_was_made_by_this_harness"
# cargo: logs that it ran, and prints both results unless told not to.
CARGO = f"""#!/bin/sh
echo ran >> "$PAGE_LOG"
[ "${{PAGE_OUTPUT:-1}}" = 1 ] && printf 'test {GUIDE} ... ok\\ntest {PAGE} ... ok\\n'
exit 0
"""


@unittest.skipIf(os.name == "nt" or not shutil.which("git"), "a POSIX shell script and git")
class PageTestsTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.tree = self.tmp / "repo"
        (self.tree / "build/ci").mkdir(parents=True)
        (self.tree / "docs").mkdir()
        for name in ("page-tests.sh", "policy-base.sh"):
            shutil.copy(HERE / name, self.tree / "build/ci" / name)
        (self.tree / "docs/MODS.md").write_text("one\n")
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        (self.bin / "cargo").write_text(CARGO)
        (self.bin / "cargo").chmod(0o755)
        self.log = self.tmp / "log"
        self.git("init", "-q")
        self.commit("base")
        self.base = self.git("rev-parse", "HEAD").strip()

    def git(self, *arguments):
        return subprocess.run(["git", *arguments], cwd=self.tree, check=True, capture_output=True,
                              text=True).stdout

    def commit(self, message, *files):
        for name in files:
            (self.tree / name).parent.mkdir(parents=True, exist_ok=True)
            (self.tree / name).write_text(message + "\n")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", message)

    def run_pages(self, base=True, **environment):
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GITHUB_", "BFE_POLICY"))}
        env.update(PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}", PAGE_LOG=str(self.log), **environment)
        if base:
            env["BFE_POLICY_BASE"] = self.base
        result = subprocess.run(["bash", "build/ci/page-tests.sh"], cwd=self.tree, env=env,
                                capture_output=True, text=True)
        return result, self.log.exists()

    def test_a_page_change_runs_both_tests(self):
        self.commit("two", "docs/MODS.md")
        result, ran = self.run_pages()
        self.assertEqual((result.returncode, ran), (0, True), result.stdout + result.stderr)

    def test_a_page_beside_a_document_with_an_accented_name_still_runs(self):
        self.commit("two", "docs/MODS.md", "docs/\u00e9t\u00e9.md", "CHANGES \u00e9.md")
        result, ran = self.run_pages()
        self.assertEqual((result.returncode, ran), (0, True), result.stdout + result.stderr)

    def test_a_page_beside_code_is_left_to_ci(self):
        for other in ("rust/x.rs", "tools/\u00e9.py", "tools/two\nlines.py"):
            with self.subTest(other=other):
                self.log.unlink(missing_ok=True)
                self.commit("change " + other.replace("\n", " "), "docs/MODS.md", other)
                self.base = self.git("rev-parse", "HEAD^").strip()
                result, ran = self.run_pages()
                self.assertEqual((result.returncode, ran), (0, False), result.stdout + result.stderr)
                self.assertIn("ci.yml runs them", result.stdout)

    def test_another_document_runs_nothing(self):
        self.commit("two", "docs/other.md")
        result, ran = self.run_pages()
        self.assertEqual((result.returncode, ran), (0, False))

    def test_missing_results_fail(self):
        self.commit("two", "docs/parity.md")
        result, _ = self.run_pages(PAGE_OUTPUT="0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not run", result.stderr)

    def test_a_manual_run_or_no_earlier_commit_runs_both(self):
        self.commit("code", "rust/x.rs")
        result, ran = self.run_pages(GITHUB_EVENT_NAME="workflow_dispatch")
        self.assertEqual((result.returncode, ran), (0, True), result.stdout + result.stderr)
        # The root commit alone: nothing to compare with.
        self.log.unlink()
        self.git("checkout", "-q", self.base)
        result, ran = self.run_pages(base=False)
        self.assertEqual((result.returncode, ran), (0, True), result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
