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
import zero_sun  # noqa: E402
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
            if script == "zero_cockpits.py":
                write(self.content / "common/cockpits/cockpits.json", b"{}")
                return prepare.Ran(True)
            if script == "zero_sun.py":
                zero_sun.write_suns(self.game, self.content)
                return prepare.Ran(True)
            data = zero_end_picture.zero_language.common_archive(self.game, family=zero_family.SWBF1).read_bytes()
            zero_end_picture.write_end_picture(data, self.content)
            return prepare.Ran(True)

        common = prepare.zero_language.common_archive
        with mock.patch.object(prepare, "PUBLIC", self.content), \
                mock.patch.object(prepare, "GAME", self.game), \
                mock.patch.object(prepare, "run_tool", tool), \
                mock.patch.object(prepare, "emit", lambda kind, **fields: self.events.append(kind)), \
                mock.patch.object(prepare.zero_language, "common_archive",
                                  lambda *a, **k: common(self.game, family=zero_family.SWBF1)):
            return prepare.add_missing(zero_family.profile(family))

    def test_adds_the_picture_the_cockpits_and_the_suns_once_and_leaves_the_record(self):
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, ["zero_end_picture.py", "zero_cockpits.py", "zero_sun.py"])
        self.assertTrue((self.content / zero_end_picture.FILE).is_file())
        self.assertEqual(json.loads((self.content / zero_sun.FILE).read_text()), {"maps": {}, "version": zero_sun.VERSION})
        self.assertEqual((self.content / ".prepare.json").read_bytes(), self.record)
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, ["zero_end_picture.py", "zero_cockpits.py", "zero_sun.py"], "nothing runs once all are there")
        self.assertEqual(self.events, ["finished", "finished"])

    def test_older_armies_get_their_drawings_once_only_in_the_first_game(self):
        write(self.content / "common/anims.json", b'{"bones":["root"]}')
        with mock.patch("extract.add_actor_drawings") as upgrade:
            self.assertEqual(self.run_additions(zero_family.SWBF2), 0)
            upgrade.assert_not_called()
            self.assertEqual(self.run_additions(), 0)
            upgrade.assert_called_once_with()
            write(self.content / "common/riders.bin", b"")
            write(self.content / "common/riders.json", b"{}")
            self.assertEqual(self.run_additions(), 0)
            upgrade.assert_called_once_with()
        self.assertEqual((self.content / ".prepare.json").read_bytes(), self.record)

    def test_existing_rider_files_do_not_hide_missing_body_scales(self):
        import extract
        from zero_hash import fnv1a

        write(self.content / "common/anims.json", b'{"bones":["bone_root"]}')
        write(self.content / "common/riders.bin", b"")
        write(self.content / "common/riders.json", b"{}")
        side = self.content / "sides/local"
        units = b'{"units":{"small":{"model":"short"},"other":{"model":"ordinary"},"shared":{"model":"human"}}}'
        write(side / "units.json", units)
        archive = self.game / "SIDE/local.lvl"
        prop = struct.pack("<I", fnv1a("SkeletonRootScale")) + b"0.5\0"
        skeleton = struct.pack("<I", fnv1a("SkeletonName")) + b"short\0"
        write(archive, ucfb(chunk(b"entc", chunk(b"TYPE", b"small\0") + chunk(b"PROP", skeleton) + chunk(b"PROP", prop))
                            + chunk(b"entc", chunk(b"TYPE", b"other\0"))
                            # A scale without a skeleton of its own changes nothing in the game.
                            + chunk(b"entc", chunk(b"TYPE", b"shared\0") + chunk(b"PROP", prop))))
        with mock.patch.object(extract, "PUBLIC", self.content), \
                mock.patch.object(extract, "side_archive", return_value=archive):
            self.assertEqual(self.run_additions(), 0)
        self.assertEqual(json.loads((side / "root-scales.json").read_bytes()), {"short": 0.5})
        self.assertEqual((side / "units.json").read_bytes(), units)
        self.assertEqual((self.content / ".prepare.json").read_bytes(), self.record)

    def test_a_damaged_side_archive_leaves_its_body_scales_to_a_later_start(self):
        import extract
        from zero_hash import fnv1a

        write(self.content / "common/anims.json", b'{"bones":["bone_root"]}')
        write(self.content / "common/riders.bin", b"")
        write(self.content / "common/riders.json", b"{}")
        side = self.content / "sides/local"
        write(side / "units.json", b'{"units":{"small":{"model":"short"}}}')
        archive = self.game / "SIDE/local.lvl"
        prop = struct.pack("<I", fnv1a("SkeletonRootScale")) + b"0.5\0"
        skeleton = struct.pack("<I", fnv1a("SkeletonName")) + b"short\0"
        whole = ucfb(chunk(b"entc", chunk(b"TYPE", b"small\0") + chunk(b"PROP", skeleton) + chunk(b"PROP", prop)))
        with mock.patch.object(extract, "PUBLIC", self.content), \
                mock.patch.object(extract, "side_archive", return_value=archive):
            write(archive, ucfb(b""))
            self.assertEqual(self.run_additions(), 0)
            self.assertFalse((side / "root-scales.json").exists())
            write(archive, whole)
            self.assertEqual(self.run_additions(), 0)
        self.assertEqual(json.loads((side / "root-scales.json").read_bytes()), {"short": 0.5})

    def test_the_second_game_gets_its_suns_alone_and_an_unprepared_folder_nothing(self):
        self.assertEqual(self.run_additions(zero_family.SWBF2), 0)
        self.assertEqual(self.ran, ["zero_sun.py"])
        self.assertFalse((self.content / "common/end").exists())
        (self.content / zero_sun.FILE).unlink()
        (self.content / "common/common.json").unlink()
        self.assertEqual(self.run_additions(), 0)
        self.assertEqual(self.ran, ["zero_sun.py"], "nothing runs in a folder with no prepared content")
        self.assertFalse((self.content / "common/end").exists())


class Suns(unittest.TestCase):
    """tools/zero_sun.py: a map's SunFlare settings as the list of suns gives them."""

    def test_a_flare_with_the_games_defaults_filled_in(self):
        flare = zero_sun.sun_flare([[
            ["SunFlare", [], [
                ["Angle", [90.0, 0.0], []],
                ["Color", [255.0, 170.0, 100.0], []],
                ["Size", [5.0], []],
                ["HaloMiddleRing", [3.0, 255.0, 170.0, 100.0, 200.0], []],
            ]],
        ]])
        for got, want in zip(flare["direction"], [-1.0, 0.0, 0.0]):
            self.assertAlmostEqual(got, want)
        self.assertEqual(flare["color"], [255.0, 170.0, 100.0, 255.0])
        self.assertEqual((flare["size"], flare["flareOuts"], flare["flareOutAlpha"]), (5.0, 40, 70.0))
        self.assertEqual(flare["rings"][1], {"radius": 3.0, "color": [255.0, 170.0, 100.0, 200.0]})
        self.assertEqual([ring["radius"] for ring in flare["rings"]], [0.0, 3.0, 40.0])

    def test_a_map_without_one_has_no_sun(self):
        self.assertIsNone(zero_sun.sun_flare([[["Effect", ["FogCloud"], []]]]))


if __name__ == "__main__":
    unittest.main()
