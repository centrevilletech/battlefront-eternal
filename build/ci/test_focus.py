from contextlib import ExitStack, redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import unittest
from unittest.mock import MagicMock, patch

import focus


def cargo(output, code=0):
    proc = MagicMock(stdout=StringIO(output), returncode=code)
    proc.__enter__.return_value = proc
    return proc


class FocusTests(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.out = stack.enter_context(redirect_stdout(StringIO()))
        self.err = stack.enter_context(redirect_stderr(StringIO()))
        self.launch = stack.enter_context(patch("focus.subprocess.Popen"))

    def test_selections_run_once_in_order_from_the_pinned_workspace(self):
        success = "running 1 test\ntest a ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored\n"
        self.launch.side_effect = [cargo(success) for _ in range(4)]
        args = ["--lib", "sim", "battle::script", "--ui", "ui_suite", "menu_layout::pause_menu",
                "--test", "bfe-client", "audio", "device_slices", "--lib", "bfe-ui"]
        self.assertEqual(focus.main(args), 0)
        prefix = ["cargo", "test", "--locked"]
        calls = self.launch.call_args_list
        self.assertEqual([call.args[0] for call in calls], [
            prefix + ["-p", "sim", "--lib", "--", "battle::script"],
            prefix + ["-p", "bfe-ui", "--features", "game", "--test", "ui_suite", "--", "menu_layout::pause_menu"],
            prefix + ["-p", "bfe-client", "--test", "audio", "--", "device_slices"],
            prefix + ["-p", "bfe-ui", "--lib"],
        ])
        for call in calls:
            self.assertEqual(call.kwargs["cwd"], Path(__file__).resolve().parents[2] / "rust")
        self.assertIn("cargo test --locked -p sim --lib -- battle::script", self.out.getvalue())
        self.assertEqual(self.out.getvalue().count(success), 4)

    def test_invalid_batch_is_rejected_before_building_anything(self):
        for args in [[], ["--lib"], ["--lib", "sim", "  "], ["--test", "sim"],
                     ["--ui", "*"], ["--lib", "s?"], ["--test", "sim", "a", "b", "c"],
                     ["--lib", "sim", "--ui"], ["--lib", "sim", "--workspace"]]:
            with self.subTest(args=args), self.assertRaises(SystemExit) as error:
                focus.main(args)
            self.assertEqual(error.exception.code, 2)
        self.launch.assert_not_called()

    def test_times_split_at_the_start_of_the_harness(self):
        self.launch.return_value = cargo("running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored\n")
        with patch("focus.time.monotonic", side_effect=[3, 7, 8.5]):
            self.assertEqual(focus.main(["--ui", "ui_suite"]), 0)
        self.assertIn("Build 4.00s, tests 1.50s", self.out.getvalue())

    def test_zero_tests_ignored_only_and_missing_summary_do_not_pass(self):
        for output in ["running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored\n",
                       "running 1 test\ntest result: ok. 0 passed; 0 failed; 1 ignored\n", ""]:
            with self.subTest(output=output):
                self.launch.return_value = cargo(output)
                self.assertEqual(focus.main(["--lib", "sim", "missing"]), 1)
        self.assertIn("No tests ran", self.err.getvalue())
        self.assertIn("No successful Rust test summary", self.err.getvalue())

    def test_cargo_failure_stops_the_batch_and_preserves_diagnostics(self):
        self.launch.return_value = cargo("running 1 test\ntest battle ... FAILED\n", 101)
        self.assertEqual(focus.main(["--lib", "sim", "--ui", "ui_suite"]), 101)
        self.launch.assert_called_once()
        self.assertIn("test battle ... FAILED", self.out.getvalue())

    def test_build_failure_takes_precedence_over_missing_summary(self):
        self.launch.return_value = cargo("", 101)
        self.assertEqual(focus.main(["--test", "sim", "nonexistent"]), 101)
        self.assertNotIn("No successful Rust test summary", self.err.getvalue())


if __name__ == "__main__":
    unittest.main()
