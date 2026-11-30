"""A 2004 mod's add-on maps prepared beside the library (tools/zero_mod1.py): its own
armies are those its missions read with "dc:", the mod root's menu catalog is the
library's listing only the mod's maps, its sound index is the library's with the
mod's entries, and a mission plays once its map prepared. Nothing retail: folders,
catalogs and script calls are made here."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_mod1  # noqa: E402


def write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


class Mod2004(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.base, self.public = root / "library", root / "mod"
        write_json(self.base / "common/shell/shell.json", {
            "movies": ["intro"], "music": ["theme"], "whooshes": [], "load": {"x": 1},
            "maps": [{"id": "qq2", "name": "STOCK", "eras": {}}]})
        write_json(self.base / "audio/index.json", {"maps": {"qq2": "qq2cw"}, "missions": {"qq2c": "qq2cw"}})

    def tearDown(self):
        self.tmp.cleanup()

    def test_its_own_armies_are_those_read_with_dc(self):
        calls = [("ReadDataFile", ["dc:SIDE\\qrk.lvl", "qrk_fly_bus"]), ("ReadDataFile", ["SIDE\\rep.lvl", "rep_inf"]),
                 ("ReadDataFile", ["dc:sound\\qq1.lvl;qq1cw"]), ("ReadDataFile", ["dc:QQ1\\qq1.lvl"]), ("SetTeamName", [1, "rep"])]
        with mock.patch.object(zero_mod1, "calls", return_value=calls), mock.patch.object(zero_mod1, "load", return_value=None):
            self.assertEqual(zero_mod1.own_sides(b"chunk"), {"qrk"})

    def test_the_library_armies_are_those_with_units(self):
        write_json(self.base / "sides/rep/units.json", {"units": {"rep_inf": {}}})
        write_json(self.base / "sides/cor/units.json", {"units": {}})
        self.assertEqual(zero_mod1.library_sides(self.base), {"rep"})

    def test_the_root_catalog_lists_only_the_mods_maps(self):
        entries = [{"id": "qq1", "name": "QUARRY", "fly": "movies/qq1fly.webm", "eras": {}},
                   {"id": "qq3", "name": "QUAY", "fly": "movies/qq3fly.webm", "eras": {}}]
        write_json(self.public / "common/shell/movies/manifest.json", {"version": 2, "movies": {"qq1fly": {}}})
        zero_mod1.write_root_catalog(self.public, self.base, entries)
        shell = json.loads((self.public / "common/shell/shell.json").read_text())
        self.assertEqual([m["id"] for m in shell["maps"]], ["qq1", "qq3"])
        self.assertEqual([m["fly"] for m in shell["maps"]], ["movies/qq1fly.webm", None], "a flyover only with its movie")
        self.assertEqual((shell["music"], shell["load"]), (["theme"], {"x": 1}), "the rest is the library's")
        self.assertEqual(json.loads((self.base / "common/shell/shell.json").read_text())["maps"][0]["id"], "qq2")

    def test_the_root_sound_index_is_the_librarys_with_the_mods_entries(self):
        write_json(self.public / "audio/index.json", {"maps": {"qq1": "qq2cw"}, "missions": {"qq1c": "qq2cw"}})
        zero_mod1.write_root_sound_index(self.public, self.base)
        index = json.loads((self.public / "audio/index.json").read_text())
        self.assertEqual(index, {"maps": {"qq1": "qq2cw", "qq2": "qq2cw"}, "missions": {"qq1c": "qq2cw", "qq2c": "qq2cw"}})

    def test_a_mission_plays_once_its_map_prepared(self):
        entries = [{"id": "qq1", "name": "QUARRY", "eras": {"cw": {"mission": "qq1c", "extracted": True},
                                                           "gcw": {"mission": "qq1a", "extracted": False}}},
                   {"id": "qq3", "name": "QUAY", "eras": {"cw": {"mission": "qq3c", "extracted": True}}}]
        rows = zero_mod1.mission_rows(entries, {"qq1": "quarry", "qq3": "quarry"}, {"map:qq1"})
        self.assertEqual([(r["id"], r["script"], r["plays"]) for r in rows], [
            ("swbf1/qq1:cw:conquest", "qq1c", True), ("swbf1/qq1:gcw:conquest", "qq1a", False),
            ("swbf1/qq3:cw:conquest", "qq3c", False)])
        self.assertEqual(rows[0]["mapName"], "QUARRY")


if __name__ == "__main__":
    unittest.main()
