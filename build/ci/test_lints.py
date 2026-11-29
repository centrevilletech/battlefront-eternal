"""The determinism and Clippy budgets fire on planted violations and pass clean code.

Runs the real compiler over build/ci/fixtures/lints, a small workspace of its own."""
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import budgets
import clippy_budget
import determinism

FIXTURE = Path(__file__).resolve().parent / "fixtures" / "lints"


@unittest.skipUnless(shutil.which("cargo"), "needs cargo")
class FixtureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.root = Path(cls.tmp.name) / "lints"
        shutil.copytree(FIXTURE, cls.root)
        shutil.copy(budgets.ROOT / "rust" / "rust-toolchain.toml", cls.root)
        cls.env = patch.dict(os.environ, {"CARGO_TARGET_DIR": str(cls.root / "target")})
        cls.env.start()

    @classmethod
    def tearDownClass(cls):
        cls.env.stop()
        cls.tmp.cleanup()

    def test_determinism_counts_each_planted_violation_and_nothing_clean(self):
        totals = determinism.measure(self.root, whole=["planted", "clean"], modules={"scoped": ["auth"]},
                                      mir=["planted", "clean"])
        self.assertEqual(totals["clean"], {})
        # Without MIR, Clippy's for-loop lint stands in for the hash walk.
        loops = determinism.measure(self.root, whole=["planted"], modules={}, mir=[])
        self.assertEqual(loops["planted"].get(determinism.LOOP_RULE), 1)
        self.assertNotIn(determinism.HASH_RULE, loops["planted"])
        self.assertEqual(totals["planted"], {
            "f32::sin": 1,
            "f64::mul_add": 1,
            "std::time::SystemTime::now": 1,
            "std::time::SystemTime::elapsed": 1,
            "std::thread::available_parallelism": 1,
            "std::collections::HashSet::union": 1,
            "std::collections::HashMap::retain": 1,
            "std::hash::RandomState::new": 1,
            # walk (for loop), gather (into_iter().collect()), joined (union).
            determinism.HASH_RULE: 3,
        })
        # Only the measured module: draw's sine, cosine and key walk are presentation.
        self.assertEqual(totals["scoped"], {"f64::max": 1, "std::collections::HashMap::values": 2,
                                            determinism.LOOP_RULE: 1})

    def test_clippy_budget_counts_findings_including_deny_by_default(self):
        totals = clippy_budget.measure(["scoped", "clean"], manifest_dir=self.root)
        self.assertEqual(totals["clean"], {})
        self.assertEqual(totals["scoped"].get("clippy::approx_constant"), 1)
        self.assertEqual(totals["scoped"].get("clippy::needless_return"), 1)
        with self.assertRaisesRegex(ValueError, "move to the strict clippy list.*clean"):
            clippy_budget.check_strict(totals, [], ["scoped", "clean"])
        with self.assertRaisesRegex(ValueError, "neither \\['other'\\]"):
            clippy_budget.check_strict({"scoped": totals["scoped"]}, ["clean"], ["scoped", "clean", "other"])
        clippy_budget.check_strict({"scoped": totals["scoped"]}, ["clean"], ["scoped", "clean"])


if __name__ == "__main__":
    unittest.main()
