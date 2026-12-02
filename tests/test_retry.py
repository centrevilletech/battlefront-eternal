"""Renames and removals wait out another program holding the file for a moment (tools/zero_retry.py)."""
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_retry  # noqa: E402


def refusal(winerror):
    error = PermissionError(13, "made up")
    error.winerror = winerror
    return error


def hold(path, seconds, ready):
    """Keep path open the way an antivirus scan does (Python's open shares neither rename nor removal on
    Windows) for a while, from another thread."""
    def run():
        with open(path, "rb"):
            ready.set()
            time.sleep(seconds)
    thread = threading.Thread(target=run)
    thread.start()
    return thread


class RetryTests(unittest.TestCase):
    def test_a_held_file_is_tried_again_and_anything_else_is_not(self):
        calls = []

        def busy_twice():
            calls.append(1)
            if len(calls) < 3:
                raise refusal(32)
            return "done"
        self.assertEqual(zero_retry.retried(busy_twice, waits=(0, 0, 0, 0)), "done")
        self.assertEqual(len(calls), 3)
        for error in (refusal(None), refusal(2), FileNotFoundError(2, "absent")):
            calls.clear()

            def fails(error=error):
                calls.append(1)
                raise error
            with self.subTest(error=error), self.assertRaises(type(error)):
                zero_retry.retried(fails, waits=(0, 0, 0))
            self.assertEqual(len(calls), 1)
        calls.clear()

        def always_busy():
            calls.append(1)
            raise refusal(5)
        with self.assertRaises(PermissionError):
            zero_retry.retried(always_busy, waits=(0, 0, 0))
        self.assertEqual(len(calls), 4)
        # The whole wait stays short: a file held longer is a real failure.
        self.assertLess(sum(zero_retry.WAITS), 4)

    @unittest.skipUnless(os.name == "nt", "only Windows refuses to rename or remove a file another program holds")
    def test_a_file_another_program_holds_for_a_moment_is_still_replaced_and_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target, part = root / "units.json", root / ".units.json.part"
            target.write_bytes(b"old")
            part.write_bytes(b"new")
            ready = threading.Event()
            holder = hold(target, 0.6, ready)
            ready.wait()
            # What every rename did before: refused at once.
            with self.assertRaises(PermissionError) as refused:
                part.replace(target)
            self.assertIn(refused.exception.winerror, zero_retry.BUSY)
            started = time.monotonic()
            zero_retry.replace(part, target)
            waited = time.monotonic() - started
            holder.join()
            self.assertEqual(target.read_bytes(), b"new")
            self.assertGreater(waited, 0.2)
            # A step's working folder with a file still held is removed once it is let go.
            work = root / "products-abcdefgh" / "maps" / "zz1"
            work.mkdir(parents=True)
            (work / "geom.bin").write_bytes(b"geometry")
            ready.clear()
            holder = hold(work / "geom.bin", 0.6, ready)
            ready.wait()
            zero_retry.rmtree(root / "products-abcdefgh")
            holder.join()
            self.assertFalse((root / "products-abcdefgh").exists())


if __name__ == "__main__":
    unittest.main()
