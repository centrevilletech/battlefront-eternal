import importlib.util
import io
from pathlib import Path
import sys
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("together", ROOT / "build" / "native" / "together.py")
together = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(together)


def python(code):
    return [sys.executable, "-c", code]


class TogetherTests(unittest.TestCase):
    def test_commands_run_at_once_and_print_in_order(self):
        out = io.StringIO()
        started = time.monotonic()
        failed = together.run_all([python("import time; time.sleep(1); print('first')"),
                                   python("import time; time.sleep(1); print('second')")], out=out)
        self.assertLess(time.monotonic() - started, 1.9)
        self.assertEqual(failed, [])
        text = out.getvalue()
        self.assertLess(text.index("first"), text.index("second"))

    def test_any_failure_is_reported_after_all_have_ended(self):
        out = io.StringIO()
        failed = together.run_all([python("import sys; sys.exit(3)"), python("print('done')"),
                                   ["/no/such/program"]], out=out)
        self.assertEqual([status for _, status in failed], [3, 127])
        self.assertIn("done", out.getvalue())
        self.assertEqual(together.split(["--", "a", "b", "--", "c"]), [["a", "b"], ["c"]])
        with self.assertRaises(SystemExit):
            together.split(["a", "--", "b"])
        with self.assertRaises(SystemExit):
            together.split(["--", "a", "--"])


if __name__ == "__main__":
    unittest.main()
