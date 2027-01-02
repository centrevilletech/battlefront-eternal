import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import budgets


class RatchetTest(unittest.TestCase):
    def test_code_and_allowance_cannot_grow_together(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(budgets, "ROOT", Path(tmp)):
            def git(*args):
                subprocess.run(["git", "-C", tmp, *args], check=True, capture_output=True)

            git("init", "-q")
            path = "budget.json"
            file = Path(tmp) / path
            before = {"old": {"wide": 1}, "clean": {}}
            file.write_text(json.dumps(before))
            git("add", path)
            git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
            budgets.check(path, before, "HEAD")
            for rule in ["unsafe", "wide", "clippy::eq_op", "f32::sin"]:
                raised = {"old": {"wide": 1}, "clean": {rule: 1}}
                with self.subTest(rule=rule):
                    file.write_text(json.dumps(before))
                    with self.assertRaisesRegex(ValueError, "must match"):
                        budgets.check(path, raised, "HEAD")
                    file.write_text(json.dumps(raised))
                    with self.assertRaisesRegex(ValueError, "grew"):
                        budgets.check(path, raised, "HEAD")
            lower = {"old": {"wide": 0}, "clean": {}}
            file.write_text(json.dumps(before))
            with self.assertRaisesRegex(ValueError, "must match"):
                budgets.check(path, lower, "HEAD")
            file.write_text(json.dumps(lower))
            budgets.check(path, lower, "HEAD")
            with self.assertRaises(subprocess.CalledProcessError):
                budgets.check(path, lower, "missing-base")

    def test_measured_owners_alone_must_match_and_the_file_still_may_not_grow(self):
        """build/ci/quick.sh measures only the packages a change can affect."""
        with tempfile.TemporaryDirectory() as tmp, patch.object(budgets, "ROOT", Path(tmp)):
            def git(*args):
                subprocess.run(["git", "-C", tmp, *args], check=True, capture_output=True)

            git("init", "-q")
            path = "budget.json"
            file = Path(tmp) / path
            before = {"measured": {"wide": 2}, "other": {"wide": 5}}
            file.write_text(json.dumps(before))
            git("add", path)
            git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
            budgets.check(path, {"measured": {"wide": 2}}, "HEAD", owners={"measured"})
            with self.assertRaisesRegex(ValueError, "must match"):
                budgets.check(path, {"measured": {"wide": 2}}, "HEAD")
            with self.assertRaisesRegex(ValueError, "must match"):
                budgets.check(path, {"measured": {"wide": 1}}, "HEAD", owners={"measured"})
            # An entry the change did not measure still may not grow since the base.
            file.write_text(json.dumps({"measured": {"wide": 2}, "other": {"wide": 6}}))
            with self.assertRaisesRegex(ValueError, "grew"):
                budgets.check(path, {"measured": {"wide": 2}}, "HEAD", owners={"measured"})

    def test_split_package_keeps_the_total(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(budgets, "ROOT", Path(tmp)), \
                patch.object(budgets, "SPLITS", {"part": "whole"}):
            def git(*args):
                subprocess.run(["git", "-C", tmp, *args], check=True, capture_output=True)

            git("init", "-q")
            path = "budget.json"
            file = Path(tmp) / path
            file.write_text(json.dumps({"whole": {"wide": 3}}))
            git("add", path)
            git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
            for counts, grows in [({"whole": {"wide": 1}, "part": {"wide": 2}}, False),
                                  ({"whole": {"wide": 0}, "part": {"wide": 2}}, False),
                                  ({"whole": {"wide": 2}, "part": {"wide": 2}}, True),
                                  ({"whole": {}, "part": {"unsafe": 1}}, True)]:
                with self.subTest(counts=counts):
                    file.write_text(json.dumps(counts))
                    if grows:
                        with self.assertRaisesRegex(ValueError, "grew"):
                            budgets.check(path, counts, "HEAD")
                    else:
                        budgets.check(path, counts, "HEAD")

    def test_lower_writes_only_reductions(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(budgets, "ROOT", Path(tmp)):
            file = Path(tmp) / "budget.json"
            file.write_text(json.dumps({"a": {"unsafe": 3, "wide": 2}}))
            with self.assertRaisesRegex(ValueError, "nothing written"):
                budgets.lower("budget.json", {"a": {"unsafe": 1, "wide": 4}})
            self.assertEqual(json.loads(file.read_text()), {"a": {"unsafe": 3, "wide": 2}})
            budgets.lower("budget.json", {"a": {"unsafe": 1, "wide": 2}})
            self.assertEqual(json.loads(file.read_text()), {"a": {"unsafe": 1, "wide": 2}})


if __name__ == "__main__":
    unittest.main()
