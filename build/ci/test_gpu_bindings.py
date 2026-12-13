import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import budgets
import gpu_bindings


class NativeLimitsTest(unittest.TestCase):
    def test_only_the_reviewed_files_can_use_unsafe(self):
        for owner, files in gpu_bindings.FILES.items():
            gpu_bindings.check_files(owner, {path: (n, 0) for path, n in files.items()})
            for path in [*files, "src/lib.rs", "src/native/extra.rs", "tests/smoke.rs"]:
                with self.subTest(owner=owner, path=path), self.assertRaisesRegex(ValueError, "unsafe"):
                    gpu_bindings.check_files(owner, {path: (files.get(path, 0) + 1, 0)})

    def test_first_introduction_does_not_raise_any_other_limit(self):
        initial = {"bfe-metalfx": {"unsafe": 11}, "bfe-xess": {"unsafe": 46}}
        with patch.object(budgets, "previous", return_value=None):
            self.assertEqual(gpu_bindings.initial("base"), initial)
        with patch.object(budgets, "previous", return_value=b"already introduced"):
            self.assertEqual(gpu_bindings.initial("base"), {})
        with tempfile.TemporaryDirectory() as tmp, patch.object(budgets, "ROOT", Path(tmp)):
            def check(old, new):
                Path(tmp, "budget.json").write_text(json.dumps(new))
                with patch.object(budgets, "previous", return_value=json.dumps(old)):
                    budgets.check("budget.json", new, "base", initial=initial)

            check({}, initial)
            for name in [*initial, "bfe-upscale", "bfe-fsr", "bfe-client"]:
                for rule in ["wide", "unsafe"]:
                    raised = initial.get(name, {}).get(rule, 0) + 1
                    with self.subTest(name=name, rule=rule), self.assertRaisesRegex(ValueError, "grew"):
                        check({}, {name: {rule: raised}})
            with self.assertRaisesRegex(ValueError, "grew"):
                check({"bfe-metalfx": {"unsafe": 10}}, initial)
