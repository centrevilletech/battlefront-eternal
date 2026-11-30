"""A mod's add-on maps prepared beside the library (tools/zero_mod2.py): the mod's
add-on folders named by BFE_MOD_ADDONS read like installed add-ons, its "dc:"
files found in them, its own armies before the game's, the missions its addme
script offers filtered as the game's shell offers them, and the files the
library already holds left to it. Nothing retail: folders, listings, manifests
and text are made here."""
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_addon  # noqa: E402
import zero_mission2  # noqa: E402
import zero_mod2  # noqa: E402
from zero_hash import fnv1a  # noqa: E402


def touch(path, data=b"x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


class ModAddOns(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.game = root / "game/GameData/data/_lvl_pc"
        touch(self.game / "side/qrk.lvl", b"game army")
        self.addon = root / "mods/glade/source/GLD"
        touch(self.addon / "addme.script")
        touch(self.addon / "data/_LVL_PC/mission.lvl")
        touch(self.addon / "data/_LVL_PC/GLD/gld.lvl", b"world")
        touch(self.addon / "data/_LVL_PC/SIDE/qrk.lvl", b"add-on army")
        self.env = mock.patch.dict(os.environ, {zero_addon.MOD_ADDONS: str(self.addon), zero_addon.MOD_SIDES: ""})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        self.tmp.cleanup()

    def test_the_mods_folders_are_add_ons_and_its_dc_files_are_found_in_them(self):
        found = zero_addon.mod_add_ons()
        self.assertEqual([(a.name, a.folder) for a in found], [("gld", self.addon)])
        self.assertIn(found[0], zero_addon.add_ons(self.game))
        self.assertEqual(zero_addon.data_file("dc:GLD\\gld.lvl;gld_conquest", None, self.game).read_bytes(), b"world")
        self.assertIsNone(zero_addon.data_file("dc:GLD\\absent.lvl", None, self.game))
        self.assertEqual(zero_addon.map_archive("gld", self.game).read_bytes(), b"world")
        self.assertEqual(zero_mission2.mission_archive("gld"), self.addon / "data/_LVL_PC/mission.lvl")

    def test_its_own_armies_come_before_the_games(self):
        self.assertEqual(zero_addon.side_archive("qrk", self.game).read_bytes(), b"game army")
        os.environ[zero_addon.MOD_SIDES] = "qrk"
        self.assertEqual(zero_addon.side_archive("qrk", self.game).read_bytes(), b"add-on army")

    def test_without_a_mod_nothing_changes(self):
        os.environ[zero_addon.MOD_ADDONS] = ""
        os.environ[zero_addon.MOD_SIDES] = "qrk"
        self.assertEqual(zero_addon.mod_add_ons(), [])
        self.assertIsNone(zero_addon.data_file("dc:GLD\\gld.lvl", None, self.game))
        self.assertEqual(zero_addon.side_archive("qrk", self.game).read_bytes(), b"game army")

    def test_a_mods_surface_without_its_texture_gets_a_white_stand_in(self):
        import extract_swbf2
        part = {"texture": "kam_bldg_chamber_floor", "bump": None, "material": {}}
        kept = {"texture": "gld_wall", "bump": None, "material": {}}
        textures = {"gld_wall": (1, 1, b"\0\0\0\xff")}
        extract_swbf2._fix_material_textures(({"m": [part, kept]},), textures)
        self.assertEqual(part["texture"], extract_swbf2.UNTEXTURED)
        self.assertEqual(part["material"], {"missingTexture": "kam_bldg_chamber_floor", "textureMode": "missing"})
        self.assertEqual(textures[extract_swbf2.UNTEXTURED], (4, 4, bytes([255]) * 64))
        self.assertEqual((kept["texture"], kept["material"]["textureMode"]), ("gld_wall", "image"))
        # The game's own maps keep the untextured surface as it was.
        os.environ[zero_addon.MOD_ADDONS] = ""
        stock = {"texture": "kam_bldg_chamber_floor", "bump": None, "material": {}}
        plain = {"gld_wall": (1, 1, b"\0\0\0\xff")}
        extract_swbf2._fix_material_textures(({"m": [stock]},), plain)
        self.assertEqual((stock["texture"], list(plain)), ("", ["gld_wall"]))

    def test_a_soldier_rooted_at_another_dummy_gets_its_root_named_dummyroot(self):
        import extract_swbf2
        skeleton = {"names": ["GroundDummy", "bone_pelvis", "bone_b_spine"], "parents": [None, "GroundDummy", "GroundDummy"],
                    "local": [[1], [2], [3]], "model": [[1], [2], [3]]}
        parts = [{"bone": "GroundDummy", "positions": []}, {"bone": "bone_pelvis", "positions": []}]
        named, moved = extract_swbf2._soldier_root_named(skeleton, parts)
        self.assertEqual(named["names"], ["DummyRoot", "bone_pelvis", "bone_b_spine"])
        self.assertEqual(named["parents"], [None, "DummyRoot", "DummyRoot"])
        self.assertEqual([p["bone"] for p in moved], ["DummyRoot", "bone_pelvis"])
        self.assertEqual(skeleton["names"][0], "GroundDummy", "the model read stays as it was")
        stock = {"names": ["DummyRoot", "bone_pelvis"], "parents": [None, "DummyRoot"], "local": [[1], [2]], "model": [[1], [2]]}
        self.assertIs(extract_swbf2._soldier_root_named(stock, parts)[0], stock)
        two_roots = {"names": ["a", "b"], "parents": [None, None], "local": [[1], [2]], "model": [[1], [2]]}
        self.assertIs(extract_swbf2._soldier_root_named(two_roots, parts)[0], two_roots, "no single root: unchanged")


class Missions(unittest.TestCase):
    TABLES = {
        "gMapModes": [{"key": "mode_con", "subst": "con"}, {"key": "mode_ctf", "subst": "ctf"}],
        "gMapEras": [{"key": "era_c", "subst": "c"}, {"key": "era_g", "subst": "g"}],
    }

    def manifest(self, *paths):
        return {"script": "x", "calls": [{"name": "ReadDataFile", "args": list(p)} for p in paths]}

    def test_a_missions_dc_files_count_as_its_maps_layers_and_armies(self):
        manifest = self.manifest(["dc:GLD\\gld.lvl", "gld_conquest"], ["dc:SIDE\\qrk.lvl", "qrk_inf_one"],
                                 ["SIDE\\bnd.lvl", "bnd_inf_two"], ["dc:sound\\gld.lvl;gld1cw"])
        assets = zero_mission2.mission_assets(manifest, "gld")
        self.assertEqual(assets["layers"], ["gld_conquest"])
        self.assertEqual(assets["sides"], {"qrk": ["qrk_inf_one"], "bnd": ["bnd_inf_two"]})
        self.assertEqual(assets["sound"], ["gld1cw"])
        self.assertEqual(zero_mod2.dc_sides(manifest), {"qrk"})

    def test_an_army_read_from_the_game_and_the_add_on_is_one_archive_of_both(self):
        manifest = self.manifest(["SIDE\\qrk.lvl", "qrk_one"], ["dc:SIDE\\qrk.lvl", "qrk_two"], ["SIDE\\bnd.lvl"])
        self.assertEqual(zero_mod2.game_sides(manifest), {"qrk", "bnd"})
        self.assertEqual(zero_mod2.dc_sides(manifest), {"qrk"})
        chunk = lambda tag, body: tag + len(body).to_bytes(4, "little") + body
        first = chunk(b"ucfb", chunk(b"lvl_", b"AAAA"))
        second = chunk(b"ucfb", chunk(b"lvl_", b"BBBBBB") + b"\0\0")
        joined = zero_mod2.joined_archive(first, second)
        self.assertEqual(joined, chunk(b"ucfb", chunk(b"lvl_", b"AAAA") + chunk(b"lvl_", b"BBBBBB") + b"\0\0"))
        with self.assertRaises(ValueError):
            zero_mod2.joined_archive(b"RIFF", second)

    def test_the_missions_offered_are_those_listed_held_and_declared(self):
        entry = {"mapluafile": "GLD%s_%s", "era_c": 1, "era_g": 1, "mode_con_c": 1, "mode_ctf_c": 1, "mode_con_g": 1}
        stock = {"mapluafile": "BAY%s_%s", "era_c": 1, "mode_con_c": 1}
        listing = {"lists": {"sp_missionselect_listbox_contents": [entry, stock],
                             "mp_missionselect_listbox_contents": [entry]},
                   "calls": {"calls": [{"name": "AddDownloadableContent", "args": ["GLD", s, 4]}
                                       for s in ("GLDc_con", "GLDg_con", "BAYc_con")]}}
        add_on = zero_addon.AddOn("gld", Path("GLD"), Path("."), Path("addme.script"))
        held = {"gldc_con": b"", "gldc_ctf": b"", "bayc_con": b""}
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=None), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            with mock.patch.object(Path, "read_bytes", return_value=b""):
                rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bay"})
        self.assertEqual(rows, [])  # no mission.lvl in the add-on: nothing is held
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=Path("mission.lvl")), \
                mock.patch.object(Path, "read_bytes", return_value=b""), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bay"})
        self.assertEqual([(r["script"], r["online"], r["addOn"]) for r in rows], [("gldc_con", True, "gld")])
        self.assertIn("gldg_con: listed by gld but not in its mission.lvl", problems)
        self.assertTrue(any("bay" in p and "game's own maps" in p for p in problems), problems)
        self.assertFalse(any("gldc_ctf" in p for p in problems), "listed but not declared: left out quietly")


class Vehicles(unittest.TestCase):
    def test_a_vehicle_whose_fire_point_has_no_place_is_found(self):
        import zero_vehicle2
        placed = {"points": [{"matrix": [1] * 16}, {"offset": [0, 1, 0]}],
                  "seats": [{"weapons": [{"firePoints": [0, 1]}]}]}
        self.assertTrue(zero_vehicle2.fire_points_placed(placed))
        lost = {"points": [{"matrix": None}], "seats": [{"weapons": [{"firePoints": [0]}]}]}
        self.assertFalse(zero_vehicle2.fire_points_placed(lost))
        self.assertTrue(zero_vehicle2.fire_points_placed({"points": [], "seats": []}))


class Folder(unittest.TestCase):
    def test_files_the_library_holds_byte_for_byte_are_left_to_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            mod, base = Path(tmp) / "mod", Path(tmp) / "base"
            touch(mod / "audio/streams/vo.bin", b"same")
            touch(base / "audio/streams/vo.bin", b"same")
            touch(mod / "sides/qrk/units.json", b"mod")
            touch(base / "sides/qrk/units.json", b"base")
            touch(mod / "maps/gld/map.json", b"{}")
            touch(mod / zero_mod2.RECEIPT, b"{}")
            self.assertEqual(zero_mod2.drop_library_copies(mod, base), 4)
            left = sorted(p.relative_to(mod).as_posix() for p in mod.rglob("*") if p.is_file())
            self.assertEqual(left, [zero_mod2.RECEIPT, "maps/gld/map.json", "sides/qrk/units.json"])
            self.assertFalse((mod / "audio").exists())

    def test_names_come_from_the_text_tables(self):
        locl = {fnv1a("mapname.name.gld"): "Glade Ridge", fnv1a("modename.name.con"): "Conquest"}
        self.assertEqual(zero_mod2.map_name(locl, "gld"), "Glade Ridge")
        self.assertEqual(zero_mod2.map_name(locl, "zzz"), "ZZZ")
        self.assertEqual(zero_mod2.text(locl, "modename.name.con", "con"), "Conquest")
        self.assertEqual(zero_mod2.text(locl, None, "con"), "con")


if __name__ == "__main__":
    unittest.main()
