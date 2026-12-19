"""A mod's add-on maps prepared beside the library (tools/zero_mod2.py): the mod's
add-on folders named by BFE_MOD_ADDONS read like installed add-ons, its "dc:"
files found in them, its own armies before the game's, the missions its addme
script offers filtered as the game's shell offers them, and the files the
library already holds left to it. Nothing retail: folders, listings, manifests
and text are made here."""
import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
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

    def test_a_random_setup_loads_alternative_units_from_only_its_own_army(self):
        from test_addon_import import chunk, ucfb

        def script(name, *values):
            constants = b"".join(b"\x04" + (len(n) + 1).to_bytes(4, "little") + n + b"\0" for n in values)
            body = b"\x1bLua\x50\x01\x04\x04" + constants
            return chunk(b"scr_", chunk(b"NAME", name + b"\0") + chunk(b"BODY", body))

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            archive = touch(root / "mission.lvl", ucfb(
                script(b"Choose", b"random", b"red", b"Blue", b"absent", b"blue"),
                script(b"Unused", b"random", b"red", b"green"),
                script(b"Fixed", b"red", b"green")))
            army = ucfb(*(chunk(b"entc", chunk(b"TYPE", name + b"\0")) for name in (b"red", b"blue", b"green")))
            touch(root / "army.lvl", army)
            touch(root / "other.lvl", army)
            manifest = self.manifest(["dc:SIDE/army.lvl", "RED"], ["dc:SIDE/other.lvl", "green"],
                                     ["SIDE/stock.lvl", "red"])
            manifest["loaded_scripts"] = ["x", "choose", "Fixed"]
            names = zero_mod2._random_script_names(archive)
            expanded = zero_mod2._include_random_units(manifest, names, root, {})
            self.assertEqual(zero_mission2.mission_assets(expanded, "gld")["sides"],
                             {"army": ["red", "blue"], "other": ["green"], "stock": ["red"]})
            self.assertEqual(manifest["calls"][0]["args"], ["dc:SIDE/army.lvl", "RED"])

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

    def test_patch_addon_on_a_stock_shell_keeps_literal_and_localized_overrides(self):
        entry = {"mapluafile": "BAY%s_%s", "era_y": 1, "mode_siege_y": 1,
                 "change": {"era_y": {"name": "Późne lato"},
                            "mode_siege": {"name": "glade.mode", "about": "Defend the shore"}}}
        listing = {"lists": {"sp_missionselect_listbox_contents": [entry],
                             "mp_missionselect_listbox_contents": [{"mapluafile": "bay%s_%s", "mode_siege_y": 1}]}}
        addon = zero_addon.AddOn("gld", Path("GLD"), Path("."), Path("addme.script"))
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=Path("mission.lvl")), \
                mock.patch.object(Path, "read_bytes", return_value=b""), \
                mock.patch("zero_scripts2.script_index", return_value={"bayy_siege": b""}):
            rows, problems = zero_mod2.addon_missions(addon, zero_mission2.with_extended_tables(self.TABLES), {"bay"})
        self.assertEqual(problems, [])
        self.assertEqual(rows[0]["modeDescription"], "Defend the shore")
        locl = {fnv1a("glade.mode"): "High Tide"}
        self.assertFalse(zero_mod2.menu_missions(rows, {"map:bay"}, locl)[0]["plays"])
        mission, = zero_mod2.menu_missions(rows, {"map:bay", "effects:bay"}, locl)
        self.assertEqual((mission["id"], mission["eraName"], mission["modeName"], mission["addOn"]),
                         ("swbf2/bay:y:siege", "Późne lato", "High Tide", "gld"))
        self.assertTrue(mission["online"] and mission["plays"])

    def test_patch_alone_offers_only_recorded_extra_missions_in_receipt_and_overlay(self):
        from prepare import Ran

        def globals_for_shell(path, script, names, preload):
            if path.read_bytes() == b"stock":
                return {**self.TABLES, "sp_missionselect_listbox_contents": [
                    {"mapluafile": "bay%s_%s", "era_c": 1, "mode_con_c": 1}]}
            self.assertEqual(preload, ("ifs_era_handler",))
            self.assertIn("custom_sp_missionselect_listbox_contents", names)
            return {"custom_gMapModes": {"$bfe": "table", "entries": [
                        ["count", 1], [3, {"key": "mode_sail", "subst": "boat"}]]},
                    "custom_sp_missionselect_listbox_contents": {"$bfe": "table", "entries": [
                        [7, {"mapluafile": "bay%s_%s", "era_c": 1, "mode_c_c": 1}],
                        ["version", {}],
                        [2, {"mapluafile": "bay%s_%s", "era_1": 1, "mode_sail_1": 1}]]}}

        def index(data):
            if data == b"patch":
                return {"ifs_era_handler": b""}
            if data == b"scripts":
                return {name: b"" for name in ("bayc_con", "bay1_boat", "bayc_c")}
            return {}

        def record(archive, script):
            if script == "bayc_c":
                raise ValueError("unavailable")
            return {"script": script, "calls": []}

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game, out = root / "game/GameData/data/_lvl_pc", root / "out"
            touch(game / "shell.lvl", b"stock")
            touch(game / "mission.lvl", b"scripts")
            patch = touch(root / "mod/shell.lvl", b"patch")
            addon = touch(root / "mod/patch/addme.script").parent  # no add-on data directory
            touch(out / "missions.json", b'{"missions":[{"id":"stale"}]}')
            stale = touch(out / "audio/enhanced/old/manifest.json", b"{}")
            env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(root / "base"), zero_addon.MOD_ADDONS: str(addon)}
            with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", game), \
                    mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                    mock.patch("zero_mod2.load_replaces", return_value={"shell.lvl": patch}), \
                    mock.patch("zero_mission2.read_script_globals", side_effect=globals_for_shell), \
                    mock.patch("zero_scripts2.script_index", side_effect=index), \
                    mock.patch("zero_mod2.read_mission_manifest", side_effect=record), \
                    mock.patch("prepare.run_tool", return_value=Ran(True, [])):
                self.assertEqual(zero_mod2.prepare_mod(SimpleNamespace(jobs=1, no_enhanced_sound=True)), 0)
                self.assertFalse(stale.exists())
                with mock.patch.object(zero_mod2, "enhanced_sound_wanted", return_value=True), \
                        mock.patch.object(zero_mod2.zero_mod_sound, "make", return_value=Ran(False, ["encoder failed"])):
                    self.assertEqual(zero_mod2.prepare_mod(SimpleNamespace(jobs=1)), 0)
                self.assertFalse((out / "audio/enhanced").exists())
            receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
            self.assertTrue(receipt["complete"])
            self.assertTrue(any("encoder failed" in problem for problem in receipt["problems"]))
            self.assertTrue(any("bayc_c" in problem for problem in receipt["problems"]))
            for data in (receipt, json.loads((out / "missions.json").read_bytes())):
                mission, = data["missions"]
                self.assertEqual(mission["id"], "swbf2/bay:1:boat")
                self.assertTrue(mission["plays"])
                self.assertNotIn("addOn", mission)
            self.assertEqual((game / "shell.lvl").read_bytes(), b"stock")

    def test_addon_multiplayer_can_use_its_own_script_on_the_same_map(self):
        common = {"mapluafile": "GLD%s_%s", "era_g": 1, "mode_con_g": 1}
        solo = {**common, "era_b": 1, "mode_con_b": 1}
        online = {**common, "era_m": 1, "mode_con_m": 1}
        listing = {"lists": {"sp_missionselect_listbox_contents": [solo],
                             "mp_missionselect_listbox_contents": [online, online]}}
        addon = zero_addon.AddOn("gld", Path("GLD"), Path("."), Path("addme.script"))
        held = {f"gld{letter}_con": b"" for letter in "gbm"}
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=Path("mission.lvl")), \
                mock.patch.object(Path, "read_bytes", return_value=b""), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            rows, problems = zero_mod2.addon_missions(addon, zero_mission2.with_extended_tables(self.TABLES))
        self.assertEqual(problems, [])
        self.assertEqual([(r["script"], r["online"]) for r in rows],
                         [("gldg_con", True), ("gldb_con", False), ("gldm_con", True)])

    def test_the_missions_offered_are_those_listed_held_and_declared(self):
        entry = {"mapluafile": "GLD%s_%s", "era_c": 1, "era_g": 1, "mode_con_c": 1, "mode_ctf_c": 1, "mode_con_g": 1}
        stock = {"mapluafile": "BAY%s_%s", "era_c": 1, "era_g": 1, "mode_con_c": 1, "mode_con_g": 1}
        listing = {"lists": {"sp_missionselect_listbox_contents": [entry, stock],
                             "mp_missionselect_listbox_contents": [entry]},
                   "calls": {"calls": [{"name": "AddDownloadableContent", "args": ["GLD", s, 4]}
                                       for s in ("GLDc_con", "GLDg_con", "BAYg_con")]}}
        add_on = zero_addon.AddOn("gld", Path("GLD"), Path("."), Path("addme.script"))
        held = {"gldc_con": b"", "gldc_ctf": b"", "bayg_con": b""}
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=None), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            with mock.patch.object(Path, "read_bytes", return_value=b""):
                rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bay"}, {"bayc_con"})
        self.assertEqual(rows, [])  # no mission.lvl in the add-on: nothing is held
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=Path("mission.lvl")), \
                mock.patch.object(Path, "read_bytes", return_value=b""), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bay"}, {"bayc_con"})
        self.assertEqual(
            [(r["script"], r["online"], r["addOn"]) for r in rows],
            [("gldc_con", True, "gld"), ("bayg_con", False, "gld")],
            "add-on missions adding eras/modes to a stock map are kept alongside new maps",
        )
        self.assertIn("gldg_con: listed by gld but not in its mission.lvl", problems)
        self.assertFalse(any("bayc_con" in p for p in problems), "stock scripts omitted from add-on mission.lvl stay quiet")
        self.assertFalse(any("gldc_ctf" in p for p in problems), "listed but not declared: left out quietly")


class Worlds(unittest.TestCase):
    """An add-on's missions fought in worlds that are not named for their map: a pack whose "qq12" is fought in
    the game's QQQ\\qq8.lvl with its own QQ9\\extra.lvl beside it, and whose "qq0" missions read two
    different worlds."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.game = root / "game/GameData/data/_lvl_pc"
        touch(self.game / "qqq/qq8.lvl", b"game world")
        touch(self.game / "qqq/qq5.lvl", b"other game world")
        touch(self.game / "qqq/qq6.lvl", b"third game world")
        touch(self.game / "qqq/spa_sky.lvl", b"game sky")
        self.addon = root / "mods/pack/source/QQ9"
        self.own = self.addon / "data/_LVL_PC"
        touch(self.addon / "addme.script")
        touch(self.own / "mission.lvl")
        touch(self.own / "QQ9/extra.lvl", b"own world")
        touch(self.own / "QQ9/hall.lvl", b"hall world")
        self.env = mock.patch.dict(os.environ, {zero_addon.MOD_ADDONS: str(self.addon), zero_addon.MOD_SIDES: ""})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        zero_addon._MOD_WORLDS.clear()
        self.tmp.cleanup()

    @staticmethod
    def manifest(script, *paths):
        return {"script": script, "calls": [{"name": "ReadDataFile", "args": list(p)} for p in paths]}

    def entry(self, map_id, script, *paths):
        return ({"map": map_id, "script": script, "addOn": "qq9"}, self.manifest(script, *paths), self.own,
                self.own / "mission.lvl")

    def test_nested_world_reads_exclude_shared_resources_and_keep_the_overlay(self):
        entry = self.entry("hall", "hallg_con", ["dc:Core/ingame.lvl"], ["dc:Core/mapmask.lvl", "mapmask"],
                           ["dc:Levels/Grove/Sound/hall.lvl"], ["dc:Levels/Grove/World/hall.lvl"],
                           ["dc:Levels/Grove/World/extra.lvl", "hall_conquest"])
        ingame = touch(self.own / "Core/Ingame.lvl")
        touch(self.own / "Core/mapmask.lvl")
        for name in ["hall", "extra"]:
            touch(self.own / "Levels/Grove/World" / f"{name}.lvl")
        plans, _, problems = zero_mod2.world_plans([entry], self.game)
        self.assertEqual(problems, [])
        self.assertEqual(plans["hall"]["shared"], [ingame.as_posix()])
        worlds = plans["hall"]["worlds"]
        self.assertEqual([w["read"] for w in worlds],
                         ["dc:levels/grove/world/hall.lvl", "dc:levels/grove/world/extra.lvl"])
        self.assertEqual(worlds[1]["key"], "world.levels.grove.world.extra")

    def test_nested_armies_can_be_shared_across_addons_without_colliding(self):
        addon = zero_addon.mod_add_ons()[0]
        joined = Path(self.tmp.name) / "joined"
        joined.mkdir()
        one = touch(self.own / "Entity/Guard/Reed.lvl", b"first")
        two = touch(self.own / "Entity/Locals/Reed.lvl", b"second")
        own = self.manifest("hallg_con", ["dc:entity/guard/reed.lvl", "sentry"],
                            ["dc:entity/locals/reed.lvl", "scout"])
        shared = self.manifest("groveg_con", ["../../addon/QQ9/data/_LVL_PC/Entity/Guard/Reed.lvl", "sentry"])
        own = zero_mod2._entity_sides(own, addon, {"qq9": addon}, joined)
        shared = zero_mod2._entity_sides(shared, None, {"qq9": addon}, joined)
        sides = zero_mission2.mission_assets(own, "hall")["sides"]
        self.assertEqual(list(sides.values()), [["sentry"], ["scout"]])
        self.assertEqual([(joined / f"{name}.lvl").read_bytes() for name in sides], [one.read_bytes(), two.read_bytes()])
        self.assertEqual(zero_mod2.dc_sides(shared), {next(iter(sides))})

    def test_a_missing_mode_package_is_reported_for_its_mission_alone(self):
        body = struct.pack("<4sIII", b"lvl_", 8, fnv1a("hall_flag"), 0)
        world = touch(self.own / "QQ9/hall.lvl", struct.pack("<4sI", b"ucfb", len(body)) + body)
        plan = {"worlds": [{"path": str(world)}]}
        cache = {}
        self.assertEqual(zero_mod2._missing_world_layers(plan, ["hall_flag"], cache), [])
        self.assertEqual(zero_mod2._missing_world_layers(plan, ["hall_flag", "hall_duel"], cache), ["hall_duel"])
        self.assertEqual(zero_mod2._missing_world_layers(plan, [], cache), [])

    def test_addon_read_of_missing_game_side_does_not_schedule_a_phantom_army(self):
        manifest = self.manifest("qq9g_con", ["SIDE/absent.lvl"], ["SIDE/qrk.lvl", "qrk_soldier"])
        touch(self.game / "SIDE/qrk.lvl")
        problems = []
        result = zero_mod2._sanitize_addon_manifest(manifest, zero_addon.mod_add_ons()[0], self.game, {}, problems)
        self.assertEqual(zero_mod2.game_sides(result), {"qrk"})
        self.assertIn("absent.lvl", problems[0])

    def test_a_mission_reads_its_worlds_in_order_and_its_sky_apart(self):
        manifest = self.manifest("qq12g_ass", ["ingame.lvl"], ["SIDE\\qrk.lvl", "qrk_fly"], ["sound\\qqq.lvl;qq1gcw"],
                                 ["QQQ\\spa_sky.lvl", "end"], ["qqq\\QQ8.lvl", "qq8_Ass"],
                                 ["dc:QQ9\\extra.lvl", "qq1_ass"], ["dc:LOAD\\gcw.lvl"], ["qqq\\qq8.lvl", "qq8_more"])
        self.assertEqual(zero_mission2.world_reads(manifest),
                         [("qqq/qq8.lvl", ["qq8_ass", "qq8_more"]), ("dc:qq9/extra.lvl", ["qq1_ass"])])
        self.assertEqual(zero_mission2.sky_read(manifest), ("qqq/spa_sky.lvl", "end"))
        self.assertIsNone(zero_mission2.sky_read(self.manifest("x", ["qqq\\qq8.lvl"])))

    def test_a_file_spelled_from_the_games_folder_into_an_add_on_is_that_add_ons(self):
        relative = "..\\..\\addon\\QQ9\\data\\_LVL_PC\\QQ9\\Hall.lvl;sub"
        self.assertEqual(zero_mission2.read_spelling(relative, "qq9"), "dc:qq9/hall.lvl")
        self.assertEqual(zero_mission2.read_spelling(relative), "dc:qq9/hall.lvl")
        self.assertEqual(zero_mission2.read_spelling(relative, "other"), "addon:qq9/qq9/hall.lvl")
        self.assertEqual(zero_mod2.read_path("addon:qq9/qq9/hall.lvl", None, self.game).read_bytes(), b"hall world")
        self.assertEqual(zero_mod2.dc_sides(self.manifest("x", ["../../addon/QQ9/data/_LVL_PC/SIDE/qrk.lvl"])), {"qrk"})
        # Its missions reading one world in both spellings are fought on one map.
        plans, moved, _ = zero_mod2.world_plans([
            self.entry("hall", "hallg_con", ["dc:QQ9\\hall.lvl", "hall_conquest"]),
            self.entry("hall", "hallc_con", [relative, "hall_conquest"]),
        ], self.game)
        self.assertEqual(([w["read"] for w in plans["hall"]["worlds"]], moved, plans["hall"]["addOn"]),
                         (["dc:qq9/hall.lvl"], {}, "qq9"))

    def test_the_worlds_a_maps_missions_read_make_its_plan_whatever_their_names(self):
        missions = [
            self.entry("qq12", "qq12g_ass", ["QQQ\\spa_sky.lvl", "end"], ["QQQ\\qq8.lvl", "qq8_ass"],
                       ["dc:QQ9\\extra.lvl", "qq1_ass"]),
            self.entry("hall", "hallg_con", ["dc:QQ9\\hall.lvl", "hall_conquest"]),
            self.entry("hall", "hallc_con", ["dc:QQ9\\hall.lvl", "hall_conquest"]),
            self.entry("qq0", "qq0g_ass", ["QQQ\\spa_sky.lvl", "spa"], ["QQQ\\qq5.lvl", "qq5_ass"]),
            self.entry("qq0", "qq0c_ass", ["QQQ\\spa_sky.lvl", "spa"], ["QQQ\\qq6.lvl", "qq6_obj"]),
            self.entry("gone", "goneg_ass", ["dc:QQ9\\absent.lvl"]),
        ]
        plans, moved, problems = zero_mod2.world_plans(missions, self.game)
        self.assertEqual([w["read"] for w in plans["qq12"]["worlds"]], ["qqq/qq8.lvl", "dc:qq9/extra.lvl"])
        self.assertEqual([w["key"] for w in plans["qq12"]["worlds"]], [None, "world.qq9.extra"])
        self.assertEqual(Path(plans["qq12"]["worlds"][1]["path"]).read_bytes(), b"own world")
        self.assertEqual(Path(plans["qq12"]["sky"]["path"]).read_bytes(), b"game sky")
        self.assertEqual(Path(plans["qq12"]["mission"]), self.own / "mission.lvl")
        self.assertEqual([w["read"] for w in plans["hall"]["worlds"]], ["dc:qq9/hall.lvl"])
        self.assertIsNone(plans["hall"]["sky"])
        # Two missions of one map that share no world: the second is fought on a map of its own.
        self.assertEqual([w["read"] for w in plans["qq0"]["worlds"]], ["qqq/qq5.lvl"])
        self.assertEqual([w["read"] for w in plans["qq0c"]["worlds"]], ["qqq/qq6.lvl"])
        self.assertEqual(moved, {"qq0c_ass": "qq0c"})
        self.assertEqual((plans["qq0c"]["nameOf"], "nameOf" in plans["qq0"]), ("qq0", False))
        # A map whose world is not there keeps its mission.lvl alone.
        self.assertEqual(plans["gone"], {"worlds": [], "sky": None, "mission": (self.own / "mission.lvl").as_posix()})
        self.assertEqual(problems, ["gone: dc:qq9/absent.lvl is read by its missions but is not there"])

    def test_a_plan_names_the_maps_world_mission_archive_and_layers(self):
        missions = [self.entry("qq12", "qq12g_ass", ["QQQ\\spa_sky.lvl", "end"], ["QQQ\\qq8.lvl", "qq8_ass"],
                               ["dc:QQ9\\extra.lvl", "qq1_ass"])]
        plans, _, _ = zero_mod2.world_plans(missions, self.game)
        plan_file = Path(self.tmp.name) / "worlds.json"
        plan_file.write_text(json.dumps(plans), encoding="utf-8")
        manifest = missions[0][1]
        self.assertEqual(zero_mission2.mission_assets(manifest, "qq12")["layers"], [])
        os.environ[zero_addon.MOD_WORLDS] = str(plan_file)
        self.assertEqual(zero_addon.map_archive("qq12", self.game).read_bytes(), b"game world")
        self.assertEqual(zero_mission2.mission_archive("qq12"), self.own / "mission.lvl")
        self.assertEqual(zero_mission2.own_world("qq12"), "qqq/qq8.lvl")
        self.assertEqual(zero_mission2.mission_assets(manifest, "qq12")["layers"], ["qq8_ass"])
        self.assertEqual(zero_mission2.own_world("hall"), "hal/hall.lvl", "a map without a plan keeps the convention")
        # A map the plan does not name is one of the game's: its missions are in the game's mission.lvl, not
        # in the mod's first add-on's.
        touch(self.game / "mission.lvl", b"game missions")
        with mock.patch.object(zero_mission2, "GAME", self.game):
            self.assertEqual(zero_mission2.mission_archive("qq3").read_bytes(), b"game missions")

    def test_a_replaced_space_sky_prepares_every_space_battle_of_its_folder(self):
        maps = ["qq1", "qq3", "spa1", "spa6", "tat2"]
        self.assertEqual(zero_mod2.sky_replaced_maps({"spa/spa_sky.lvl": Path("x")}, maps), ["spa1", "spa6"])
        self.assertEqual(zero_mod2.sky_replaced_maps({"spa/spa1.lvl": Path("x")}, maps), [])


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

    def test_a_changed_index_keeps_the_unchanged_data_it_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            mod, base = Path(tmp) / "mod", Path(tmp) / "base"
            for folder, index in (("sides/qrk", b'{"data": "banks.bin", "v": 2}'), ("sides/zul", b'{"data": "banks.bin"}')):
                touch(mod / folder / "banks.json", index)
                touch(base / folder / "banks.json", b'{"data": "banks.bin"}')
                touch(mod / folder / "banks.bin", b"clips")
                touch(base / folder / "banks.bin", b"clips")
                touch(mod / folder / "other.bin", b"same")
                touch(base / folder / "other.bin", b"same")
            zero_mod2.drop_library_copies(mod, base)
            left = sorted(p.relative_to(mod).as_posix() for p in mod.rglob("*") if p.is_file())
            self.assertEqual(left, ["sides/qrk/banks.bin", "sides/qrk/banks.json"])

    def test_a_class_the_library_took_from_a_package_is_asked_for_by_its_package(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            touch(base / "sides/qrk/units.json", b'{"requested": ["qrk_pack", "QRK_Lone", "qrk_held"], "units": '
                                                 b'{"qrk_held": {"package": "qrk_pack"}, "qrk_lone": {}, "qrk_more": {}}}')
            self.assertEqual(zero_mod2.library_requested_units(base, "qrk"), ["qrk_pack", "qrk_lone", "qrk_more"])
            self.assertEqual(zero_mod2.library_requested_units(base, "zzz"), [])
            # An army neither the library nor a recorded mission reads is not prepared.
            replaced = {"qrk", "zzz", "yyy"}
            self.assertEqual(zero_mod2.unread_sides(replaced, base, {"yyy": ["yyy_inf"]}, {}), ["zzz"])

    def test_names_come_from_the_text_tables(self):
        locl = {fnv1a("mapname.name.gld"): "Glade Ridge", fnv1a("modename.name.con"): "Conquest"}
        self.assertEqual(zero_mod2.map_name(locl, "gld"), "Glade Ridge")
        self.assertEqual(zero_mod2.map_name(locl, "zzz"), "ZZZ")
        self.assertEqual(zero_mod2.text(locl, "modename.name.con", "con"), "Conquest")
        self.assertEqual(zero_mod2.text(locl, None, "con"), "con")


if __name__ == "__main__":
    unittest.main()
