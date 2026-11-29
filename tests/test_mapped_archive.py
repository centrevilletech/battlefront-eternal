"""Game archives read through a file mapping answer like the bytes they used to be read into."""

import hashlib
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_paths  # noqa: E402

BODY = b"ucfb\x10\x00\x00\x00lvl_hello world, hello again" + bytes(range(256))


class MappedArchiveTests(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.path = Path(self.folder.name) / "invented.lvl"
        self.path.write_bytes(BODY)
        self.data = zero_paths.read_archive(self.path)

    def tearDown(self):
        self.data = None
        self.folder.cleanup()

    @unittest.skipIf(sys.version_info < (3, 12), "mapped from Python 3.12 on")
    def test_it_is_mapped_not_read(self):
        self.assertIsInstance(self.data, zero_paths.Mapped)

    def test_it_answers_as_the_bytes_do(self):
        data, body = self.data, BODY
        self.assertEqual(len(data), len(body))
        self.assertEqual(data[0:4], body[0:4])
        self.assertEqual(data[9], body[9])
        self.assertEqual(data[-3:], body[-3:])
        self.assertEqual(data[0:20:3], body[0:20:3])
        self.assertEqual(struct.unpack_from("<I", data, 4), struct.unpack_from("<I", body, 4))
        self.assertEqual(hashlib.sha256(data).hexdigest(), hashlib.sha256(body).hexdigest())
        self.assertEqual(bytes(memoryview(data)[8:12]), body[8:12])
        for needle in (b"hello", b"absent", b"\x00\x01", 0x6c):
            self.assertEqual(needle in data, needle in body, needle)
            self.assertEqual(data.find(needle), body.find(needle), needle)
            self.assertEqual(data.rfind(needle), body.rfind(needle), needle)
        self.assertEqual(data.find(b"hello", 20), body.find(b"hello", 20))
        self.assertEqual(data.count(b"hello"), body.count(b"hello"))
        self.assertEqual(data.index(b"world"), body.index(b"world"))
        with self.assertRaises(ValueError):
            data.index(b"absent")
        self.assertTrue(data.startswith(b"ucfb"))
        self.assertTrue(data.startswith((b"xx", b"ucfb")))
        self.assertTrue(data.startswith(b"lvl_", 8))
        self.assertFalse(data.startswith(b"ucfc"))
        self.assertEqual(data[:40].decode("latin-1"), body[:40].decode("latin-1"))
        self.assertTrue(data == body)
        self.assertEqual(bytes(data), body)

    def test_numpy_reads_it_in_place(self):
        try:
            import numpy as np
        except ImportError:
            self.skipTest("numpy")
        self.assertEqual(np.frombuffer(self.data, np.uint8, 4, 0).tolist(), list(BODY[:4]))

    def test_an_empty_file_is_empty_bytes(self):
        empty = Path(self.folder.name) / "empty.lvl"
        empty.write_bytes(b"")
        self.assertEqual(zero_paths.read_archive(empty), b"")


if __name__ == "__main__":
    unittest.main()
