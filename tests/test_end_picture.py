"""tools/zero_end_picture.py and tools/prepare.py --additions: the 2004 end of
battle's picture, from a new preparation or added to content prepared before it
was made. Synthetic archives only, nothing retail."""
import json
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import prepare  # noqa: E402
import zero_end_picture  # noqa: E402
import zero_family  # noqa: E402
from test_addon_import import chunk, ucfb, write  # noqa: E402
from zero_texture import A8R8G8B8  # noqa: E402


def texture(name, width, height, bgra):
    """A tex_ chunk with one uncompressed face."""
    info = struct.pack("<IHHHHI", A8R8G8B8, width, height, 1, 1, 1)
    fmt = chunk(b"FMT_", chunk(b"INFO", info) + chunk(b"FACE", chunk(b"LVL_", chunk(b"BODY", bgra))))
    return chunk(b"tex_", chunk(b"NAME", name.encode() + b"\0") + fmt)


def png(path):
    """(width, height, RGBA bytes) of a PNG with unfiltered rows."""
    data = path.read_bytes()
    width, height = struct.unpack_from(">II", data, 16)
    at, packed = 8, b""
    while at < len(data):
        size, tag = struct.unpack_from(">I4s", data, at)
        if tag == b"IDAT":
            packed += data[at + 8:at + 8 + size]
        at += size + 12
    rows = zlib.decompress(packed)
    stride = width * 4 + 1
    return width, height, b"".join(rows[y * stride + 1:(y + 1) * stride] for y in range(height))


# Two texels: blue then red, as the archive holds them (blue first).
BGRA = bytes([255, 0, 0, 255, 0, 0, 255, 128])
RGBA = bytes([0, 0, 255, 255, 255, 0, 0, 128])


class Picture(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_written_from_the_archive(self):
        archive = ucfb(texture("other", 2, 1, bytes(8)), texture("IG_Victory_Defeat", 2, 1, BGRA))
        self.assertTrue(zero_end_picture.write_end_picture(archive, self.root))
        self.assertEqual(png(self.root / zero_end_picture.FILE), (2, 1, RGBA))
        self.assertEqual([p.name for p in (self.root / "common/end").iterdir()], ["ig_victory_defeat.png"])

    def test_an_archive_without_it_writes_nothing(self):
        self.assertFalse(zero_end_picture.write_end_picture(ucfb(texture("other", 2, 1, BGRA)), self.root))
        self.assertFalse((self.root / "common").exists())


class Additions(unittest.TestCase):
    """prepare.py --additions on content prepared before the picture was made."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        self.game = root / "GameData" / "Data" / "_LVL_PC"
        write(self.game / "Common/ENG/common.lvl", ucfb(texture("ig_victory_defeat", 2, 1, BGRA)))
        self.content = root / "content"
        write(self.content / "common/common.json", b"{}")
        self.record = json.dumps({"complete": True, "done": ["common"]}).encode()
        write(self.content / ".prepare.json", self.record)
        self.events, self.ran = [], []

    def run_additions(self, family=zero_family.SWBF1):
        def tool(script, *args, **kwargs):
            self.ran.append(script)
            data = zero_end_picture.zero_language.common_archive(self.game, family=zero_family.SWBF1).read_bytes()
            zero_end_picture.write_end_picture(data, self.content)
            return prepare.Ran(True)

        common = prepare.zero_language.common_archive
        with mock.patch.object(prepare, "PUBLIC", self.content), \
                mock.patch.object(prepare, "run_tool", tool), \
                mock.patch.object(prepare, "emit", lambda kind, **fields: self.events.append(kind)), \
                mock.patch.object(prepare.zero_language, "common_archive",
                                  lambda *a, **k: common(self.game, family=zero_family.SWBF1)):
            return prepare.add_missing(zero_family.profile(family))

    def test_adds_the_picture_once_and_leaves_the_record(self):
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, ["zero_end_picture.py"])
        self.assertTrue((self.content / zero_end_picture.FILE).is_file())
        self.assertEqual((self.content / ".prepare.json").read_bytes(), self.record)
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, ["zero_end_picture.py"], "nothing runs once the picture is there")
        self.assertEqual(self.events, ["finished", "finished"])

    def test_nothing_for_the_second_game_or_an_unprepared_folder(self):
        self.assertEqual(self.run_additions(zero_family.SWBF2), 0)
        (self.content / "common/common.json").unlink()
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, [])
        self.assertFalse((self.content / "common/end").exists())


if __name__ == "__main__":
    unittest.main()
