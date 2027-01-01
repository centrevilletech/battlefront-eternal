import importlib.util
from pathlib import Path
import unittest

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

    def test_a_workspace_crate_that_failed_by_itself_fails(self):
        with self.assertRaises(deps_only.Failure):
            deps_only.check(101, [SKIPPED, failed("sim"), failed("bfe-client")], OWN)


if __name__ == "__main__":
    unittest.main()
