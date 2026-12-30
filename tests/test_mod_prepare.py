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


def export_script_products(tool, *args, env):
    """Run the script part of a map step against the actual world plan, without geometry."""
    from prepare import Ran
    from zero_scripts2 import script_chain, script_index
    if tool == "extract.py" and "--manifest" in args:
        work = Path(env["BFE_CONTENT_DIR"])
        key = args[0]
        plan = zero_addon.mod_worlds()[key]
        index = script_index(zero_mission2.mission_archive(key).read_bytes())
        missions = {}
        for i, flag in enumerate(args):
            if flag == "--manifest":
                setup = json.loads(Path(args[i + 1]).read_bytes())
                chain = script_chain(key, setup, index, named_for=plan.get("nameOf"))
                chain.write(work)
                missions[setup["script"]] = chain.record()
        touch(work / "maps" / key / "map.json", json.dumps({"missions": missions}).encode())
    return Ran(True, [])


class BaseLibrary(unittest.TestCase):
    def test_mod_preparation_requires_the_current_complete_game_data_before_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base, output = root / "base", root / "mod"
            receipt = base / ".prepare-swbf2.json"
            current = zero_mod2.PREPARED_VERSION
            with mock.patch.dict(os.environ, {"BFE_BASE_CONTENT": str(base)}), mock.patch.object(zero_mod2, "PUBLIC", output):
                for bad in (b"{", b"{}", b"[]", json.dumps({"swbf2Version": current - 1, "complete": True}).encode(),
                            json.dumps({"swbf2Version": current, "complete": False}).encode()):
                    touch(receipt, bad)
                    with self.assertRaisesRegex(ValueError, "Prepare the Battlefront II game data"):
                        zero_mod2.prepare_mod(None)
                    self.assertFalse(output.exists())
                touch(receipt, json.dumps({"swbf2Version": current, "complete": True}).encode())
                zero_mod2.check_base_version(base)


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

    def test_direct_map_folder_resolves_its_original_name_and_bare_data_tree(self):
        source = self.addon.parent
        (self.addon / "addme.script").rename(source / "addme.script")
        (self.addon / "data/_LVL_PC").rename(source / "_LVL_PC")
        with mock.patch.dict(os.environ, {zero_addon.MOD_ADDONS: str(source)}):
            addon, = zero_addon.mod_add_ons()
            self.assertEqual((addon.name, addon.root), ("source", source / "_LVL_PC"))
            self.assertEqual(zero_mod2.read_path("addon:gld/gld/gld.lvl", None, self.game).read_bytes(), b"world")

            for name in ("My_Map", "My Map.1"):
                raw = f"../../addon/{name}/data/_lvl_pc/GLD/gld.lvl"
                self.assertEqual(zero_mission2.read_spelling(raw, addon.name), "dc:gld/gld.lvl")
                self.assertEqual(zero_addon.data_file(raw, None, self.game).read_bytes(), b"world")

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
        from test_swbf2_readers import lvl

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
            manifest["calls"][0]["args"] = ["dc:SIDE/army.lvl;RED"]
            expanded = zero_mod2._include_random_units(manifest, names, root, {})
            self.assertEqual(zero_mission2.mission_assets(expanded, "gld")["sides"]["army"], ["red", "blue"])
            touch(root / "army.lvl", ucfb(lvl("red", chunk(b"entc", chunk(b"TYPE", b"first\0"))),
                                         lvl("blue", chunk(b"entc", chunk(b"TYPE", b"second\0")))))
            expanded = zero_mod2._include_random_units(manifest, names, root, {})
            self.assertEqual(zero_mission2.mission_assets(expanded, "gld")["sides"]["army"], ["red", "blue"])

    def test_alternate_legions_keep_requested_model_only_packages(self):
        from test_addon_import import chunk, ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root)
            paths = ("dc:side/sun.lvl", "dc:side/moon.lvl")
            formation = lvl("flyover", chunk(b"modl", chunk(b"NAME", b"craft\0")))
            for path in paths:
                touch(root / path[3:], ucfb(lvl("crew", _make_entc("pilot", "soldier", [])), formation))
            touch(root / "side/extra.lvl", ucfb(formation))
            choices = {"x": ("random", "readdatafile", *paths, "dc:side/extra.lvl;flyover",
                             "dc:side/extra.lvl;absent", "crew", "flyover")}
            for first in paths:
                manifest = self.manifest([first, "crew", "flyover"])
                manifest["loaded_scripts"] = ["x"]
                expanded = zero_mod2._include_random_files(manifest, choices, addon, {"bay": addon}, {}, set())
                sides = zero_mission2.mission_assets(expanded, "bay")["sides"]
                self.assertEqual(sides, {"sun": ["crew", "flyover"], "moon": ["crew", "flyover"],
                                         "extra": ["flyover"]})

    def test_random_armies_use_only_recorded_scripts_and_their_named_packages(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_scripts2 import script, script_chain, script_index
        from test_swbf2_readers import lvl

        def choices(*names):
            values = ("random", "ReadDataFile", *names)
            return b"\x1bLua\x50\x01\x04\x04" + b"".join(
                b"\x04" + (len(n) + 1).to_bytes(4, "little") + n.encode() + b"\0" for n in values)

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root)
            for file, package, name in [("First", "a_pack", "A"), ("second", "b_pack", "b"), ("third", "c_pack", "c"),
                                        ("duplicate", "d_pack", "a"), ("unrelated", "e", "e"), ("absent", "f", "f")]:
                touch(root / f"Side/{file}.lvl", ucfb(lvl(package, _make_entc(name, "soldier", []))))
            archive = touch(root / "mission.lvl", ucfb(
                script("bayr_con", choices("dc:SIDE\\First.lvl;a_pack", "dc:SIDE/second.lvl;B_pack",
                                          "dc:SIDE/third.lvl", "C_PACK", "dc:SIDE/duplicate.lvl;d_pack",
                                          "dc:SIDE/absent.lvl;not_in_file", "dc:SIDE/missing.lvl;missing",
                                          "dc:SIDE/../Side/unrelated.lvl;e", "dc:SIDE/second.lvl;B_pack")),
                script("helper", choices("dc:SIDE/second.lvl;b_pack", "dc:SIDE/unrelated.lvl;e")),
                script("unused", choices("dc:SIDE/first.lvl;a_pack", "dc:SIDE/unrelated.lvl;e"))))
            manifest = self.manifest(["dc:side/first.lvl;a_pack"])
            manifest.update(script="bayr_con", loaded_scripts=["bayr_con", "helper"])
            manifest["calls"].append({"name": "ScriptCB_DoFile", "args": ["Helper"]})
            names = zero_mod2._random_script_names(archive)
            cache = {}
            expanded = zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, cache, set())
            self.assertEqual(zero_mission2.mission_assets(expanded, "bay")["sides"],
                             {"first": ["a_pack"], "second": ["b_pack"], "third": ["c_pack"],
                              "duplicate": ["d_pack"]})
            scoped = zero_mod2._sanitize_addon_manifest(expanded, addon, root / "game",
                                                       {"first": "bay__first", "duplicate": "bay__duplicate"}, [])
            scoped = zero_mod2._entity_sides(scoped, addon, {"bay": addon}, root)
            self.assertEqual(scoped["sideReads"], [{"recorded": "bay__first", "paths": {
                "dc:side/first.lvl": "bay__first", "dc:side/duplicate.lvl": "bay__duplicate"}}])
            self.assertEqual(len(manifest["calls"]), 2)
            chain = script_chain("bay", expanded, script_index(archive.read_bytes()))
            chain.require_entry()
            self.assertEqual(chain.manifest["chunks"], ["bayr_con", "helper"])
            self.assertNotIn((root / "Side/unrelated.lvl").resolve(), cache)
            many = {"bayr_con": ("random", "readdatafile", "dc:side/first.lvl;a_pack",
                                 *(f"dc:side/alt{n}.lvl;unit" for n in range(33)))}
            with self.assertRaisesRegex(ValueError, "more than 32 alternate army files"):
                zero_mod2._include_random_files(manifest, many, addon, {"bay": addon}, cache, set())

    def test_a_loaded_helper_can_name_two_legions_with_different_models_for_one_soldier(self):
        import zero_swbf2
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_scripts2 import script
        from test_swbf2_readers import lvl

        def constants(*names):
            return b"\x1bLua\x50\x01\x04\x04" + b"".join(
                b"\x04" + (len(n) + 1).to_bytes(4, "little") + n.encode() + b"\0" for n in names)

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root / "addon")
            joined = root / "joined"
            joined.mkdir()
            for variant in ("blue", "gold"):
                soldier = _make_entc("trooper", "soldier", [("GeometryName", variant + "_armor")])
                touch(addon.root / f"Sides/Legions/{variant}.lvl", ucfb(lvl("trooper", soldier)))
            blue = "dc:SIDES\\Legions\\Blue.lvl"
            gold = "DC:SIDES\\Legions\\Gold.lvl"
            fixed = "dc:SIDES\\Defenders.lvl"
            touch(addon.root / "Sides/Defenders.lvl", ucfb(lvl("sentry", _make_entc("sentry", "soldier", []))))
            archive = touch(addon.root / "mission.lvl", ucfb(
                script("bayr_con", constants("random", "trooper")),
                script("Names", constants(blue, gold, fixed, "dc:probes/alternate.txt")),
                script("Reader", constants("ReadDataFile", "ScriptCB_IsFileExist")),
                script("Unused", constants(blue, "dc:probes/unused.txt"))))
            names = zero_mod2._random_script_names(archive)
            for first in (blue, gold):
                manifest = self.manifest([first, "Trooper"], [fixed, "sentry"])
                manifest["loaded_scripts"] = ["bayr_con", "nAMES", "reader"]
                queried = set()
                expanded = zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, {}, queried)
                self.assertIn("dc:probes/alternate.txt", queried)
                self.assertNotIn("dc:probes/unused.txt", queried)
                groups = zero_mod2._world_groups("bay", [({"addOn": "bay"}, expanded, addon.root, archive)])
                self.assertIsNone(next(groups)[0], "the SIDES folder does not supply a world")
                sanitized = zero_mod2._sanitize_addon_manifest(expanded, addon, root / "game", {}, [])
                scoped = zero_mod2._entity_sides(sanitized, addon, {"bay": addon}, joined)
                sides = zero_mission2.mission_assets(scoped, "bay")["sides"]
                self.assertEqual(list(sides.values()), [["trooper"], ["sentry"], ["trooper"]])
                selection, = scoped["sideReads"]
                self.assertEqual(selection["recorded"], next(iter(sides)))
                self.assertNotIn("dc:sides/defenders.lvl", selection["paths"])
                for variant in ("blue", "gold"):
                    side = selection["paths"][f"dc:sides/legions/{variant}.lvl"]
                    data = (joined / f"{side}.lvl").read_bytes()
                    sections = zero_swbf2.package_sections(data, sides[side])
                    unit = zero_swbf2.resolve_class("entc", "trooper", zero_swbf2.class_catalog([(data, sections)]))
                    self.assertIn(("GeometryName", variant + "_armor"), unit["ownProps"])
            manifest["loaded_scripts"] = ["Names", "reader"]
            self.assertEqual(zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, {}, set()), manifest)

    def test_shared_equipment_does_not_make_a_legion_replace_the_enemy(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            game = root / "game"
            addon = SimpleNamespace(name="bay", root=root / "addon")
            joined = root / "joined"
            joined.mkdir()
            stock, guard, enemy = "side/rep.lvl", "dc:side/legion/ash.lvl", "side/cis.lvl"
            trooper, droid = "rep_inf_trooper", "cis_inf_droid"
            files = {"x": ("random", "readdatafile", stock, guard, enemy, trooper, droid)}
            for army, unit in [(game / stock, trooper), (addon.root / guard[3:], trooper), (game / enemy, droid)]:
                touch(army, ucfb(lvl(unit, _make_entc(unit, "soldier", []),
                                     _make_entc("com_weap_inf_remotedroid_ord", "droid", []),
                                     _make_entc("com_weap_inf_landmine", "mine", []))))
            for first in (stock, guard):
                for whole, declared in ((False, False), (False, True), (True, False), (True, True)):
                    manifest = self.manifest([first] if whole else [first, trooper], [enemy] if whole else [enemy, droid])
                    manifest["loaded_scripts"] = ["x"]
                    if declared:
                        manifest["calls"].extend({"name": "AddUnitClass", "args": [team, name, 1, 5]}
                                                  for team, name in enumerate((trooper, droid), 1))
                    expanded = zero_mod2._include_random_files(
                        manifest, files, addon, {"bay": addon}, {}, set(), active_lvl_pc=game)
                    ready = zero_mod2._sanitize_addon_manifest(expanded, addon, game, {}, [])
                    ready = zero_mod2._entity_sides(ready, addon, {"bay": addon}, joined)
                    choice, = ready["sideReads"]
                    self.assertEqual(set(choice["paths"]), {stock, guard})
                    self.assertEqual(choice["recorded"], choice["paths"][first])
                    self.assertEqual(choice["paths"][stock], "rep")
                    sides = zero_mission2.mission_assets(ready, "bay")["sides"]
                    self.assertEqual(sides["cis"], [] if whole else [droid])
                    self.assertEqual(sides[choice["paths"][guard]], [] if whole else [trooper])

            # Common equipment alone cannot identify a team. A file with
            # soldiers from both teams is ambiguous too.
            for units in ([], [trooper, droid]):
                entries = [_make_entc(unit, "soldier", []) for unit in units]
                entries.append(_make_entc("com_weap_inf_remotedroid_ord", "droid", []))
                touch(addon.root / guard[3:], ucfb(lvl("shared", *entries)))
                manifest = self.manifest([stock], [enemy])
                manifest["loaded_scripts"] = ["x"]
                expanded = zero_mod2._include_random_files(
                    manifest, files, addon, {"bay": addon}, {}, set(), active_lvl_pc=game)
                self.assertEqual(expanded, manifest)

    def test_a_stock_fallback_and_an_addon_legion_can_trade_places(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            game = root / "game"
            addon = SimpleNamespace(name="bay", root=root / "addon")
            rifleman = "rep_inf_rifleman"
            for parent, key in [(game, "rep"), (addon.root, "guard")]:
                unit = _make_entc(rifleman, "soldier", [("GeometryName", key)])
                touch(parent / f"Side/{key}.lvl", ucfb(lvl(rifleman, unit)))
            for plain in ("side/rep.lvl", "dc:side/rep.lvl"):
                paths = {plain: "rep", "dc:side/guard.lvl": "bay__guard"}
                names = {"x": ("random", "readdatafile", *paths, rifleman)}
                for first in paths:
                    manifest = self.manifest([first, rifleman])
                    manifest["loaded_scripts"] = ["x"]
                    expanded = zero_mod2._include_random_files(
                        manifest, names, addon, {"bay": addon}, {}, set(), active_lvl_pc=game)
                    sanitized = zero_mod2._sanitize_addon_manifest(expanded, addon, game, {"guard": "bay__guard"}, [])
                    choices = zero_mod2._entity_sides(sanitized, addon, {"bay": addon}, root)
                    self.assertEqual(choices["sideReads"], [{"recorded": paths[first], "paths": paths}])
                    self.assertEqual(zero_mission2.mission_assets(choices, "bay")["sides"],
                                     {side: [rifleman] for side in paths.values()})
                    self.assertEqual(zero_mod2.game_sides(choices), {"rep"})

    def test_plain_game_army_and_new_roster_are_both_kept_for_either_seed(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root / "addon")
            paths = {"side/rep.lvl": "rep_inf_a", "dc:side/legion.lvl": "legion_inf_a"}
            for path, soldier in paths.items():
                parent = addon.root if path.startswith("dc:") else root / "game"
                touch(parent / path.removeprefix("dc:"), ucfb(lvl(soldier, _make_entc(soldier, "soldier", []))))
            # A plain path must prefer the active game's file even if a mod has a same-named side.
            touch(addon.root / "side/rep.lvl", ucfb(lvl("other", _make_entc("other", "soldier", []))))
            names = {"x": ("random", "readdatafile", *paths, *paths.values())}
            for first, unit in paths.items():
                manifest = self.manifest([first, unit])
                manifest["loaded_scripts"] = ["x"]
                expanded = zero_mod2._include_random_files(
                    manifest, names, addon, {"bay": addon}, {}, set(), active_lvl_pc=root / "game")
                scoped = zero_mod2._sanitize_addon_manifest(expanded, addon, root / "game", {"rep": "bay__rep"}, [])
                self.assertEqual(zero_mission2.mission_assets(scoped, "bay")["sides"],
                                 {"rep": ["rep_inf_a"], "legion": ["legion_inf_a"]})

    def test_whole_file_legions_can_share_no_classes_with_the_recorded_armies(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root)
            paths = [f"dc:side/{name}.lvl" for name in ("blue", "gold", "enemy")]
            for team in ("blue", "gold", "enemy"):
                def package(role):
                    name = f"{team}_{role}"
                    return lvl(name, _make_entc(name, "soldier", []))
                touch(root / f"side/{team}.lvl", ucfb(package("trooper"), package("pilot")))
            for fixed in ([], ["enemy_trooper"]):
                for first in paths[:2]:
                    for extras in ((), ("blue_trooper", "gold_trooper")):
                        manifest = self.manifest([first], [paths[2], *fixed])
                        manifest["loaded_scripts"] = ["pick", "roster"]
                        names = {"pick": ("random", "readdatafile", *paths, *extras),
                                 "roster": ("addunitclass", "blue_trooper", "gold_trooper")}
                        expanded = zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, {}, set())
                        self.assertEqual(zero_mission2.mission_assets(expanded, "bay")["sides"],
                                         {"blue": [], "gold": [], "enemy": fixed})
                        self.assertNotIn("sideReads", zero_mod2._entity_sides(expanded, addon, {"bay": addon}, root))

    def test_missing_optional_recording_keeps_the_surviving_legions(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root)
            paths = {"dc:side/blue.lvl": "blue", "dc:side/gold.lvl": "gold"}
            for team in paths.values():
                touch(root / f"side/{team}.lvl", ucfb(lvl("trooper", _make_entc("trooper", "soldier", []))))
            missing = "dc:side/missing.lvl"
            manifest = self.manifest([missing, "trooper"])
            manifest["loaded_scripts"] = ["pick"]
            for count in (1, 2):
                available = dict(list(paths.items())[:count])
                names = {"pick": ("random", "readdatafile", missing, *available, "trooper")}
                expanded = zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, {}, set())
                problems = []
                scoped = zero_mod2._sanitize_addon_manifest(expanded, addon, root / "game", {}, problems)
                result = zero_mod2._entity_sides(scoped, addon, {"bay": addon}, root)
                self.assertIn("skipped missing optional archive", problems[0])
                self.assertEqual(zero_mission2.mission_assets(result, "bay")["sides"],
                                 {team: ["trooper"] for team in available.values()})
                self.assertEqual(result.get("sideReads", []),
                                 [] if count == 1 else [{"recorded": "blue", "paths": paths}])

    def test_whole_legions_keep_units_beyond_script_constants_alongside_a_fixed_army(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root / "addon")
            sides = addon.root / "side"
            paths = {"dc:side/blue.lvl": "blue", "dc:side/gold.lvl": "gold"}
            enemy = "dc:side/defender.lvl"
            for variant in paths.values():
                hero = _make_entc("hero", "soldier", [])
                trooper = _make_entc("trooper", "soldier", [("GeometryName", variant)])
                turret = _make_entc("tower", "turret", [])
                touch(sides / f"{variant}.lvl", ucfb(lvl("hero", hero), lvl("trooper", trooper), lvl("tower", turret)))
            touch(sides / "defender.lvl", ucfb(lvl("sentry", _make_entc("sentry", "soldier", []))))
            for fixed in ([], [[enemy]], [[enemy, "sentry"]]):
                for extra in ((), ("hero",)):
                    for first in paths:
                        manifest = self.manifest([first], *fixed)
                        manifest["loaded_scripts"] = ["x", "setup"]
                        manifest["calls"].append({"name": "AddUnitClass", "args": [1, "trooper", 1, 2]})
                        filenames = [*paths, enemy] if fixed else list(paths)
                        names = {"x": ("random", "readdatafile", *filenames, *extra),
                                 "setup": ("addunitclass", "trooper")}
                        expanded = zero_mod2._include_random_files(manifest, names, addon, {"bay": addon}, {}, set())
                        scoped = zero_mod2._entity_sides(expanded, addon, {"bay": addon}, root)
                        units = zero_mod2._include_random_units(scoped, names, sides, {})
                        ready = zero_mod2._include_declared_units(units, sides)
                        self.assertEqual(ready["sideReads"], [{"recorded": paths[first], "paths": paths}])
                        loaded = zero_mission2.mission_assets(ready, "bay")["sides"]
                        self.assertEqual(loaded["blue"], [])
                        self.assertEqual(loaded["gold"], [])
                        if fixed:
                            self.assertEqual(loaded["defender"], fixed[0][1:])

    def test_each_army_variant_keeps_its_declared_and_random_class_requests(self):
        import zero_swbf2
        from extract_swbf2 import selected_side_classes
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        paths = ["dc:sides/legions/blue.lvl", "dc:sides/legions/gold.lvl"]
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="bay", root=root / "addon")
            joined = root / "joined"
            joined.mkdir()
            for path in paths:
                def soldier(name):
                    return _make_entc(name, "soldier", [("GeometryName", Path(path).stem + "_" + name.lower())])

                touch(addon.root / path[3:], ucfb(
                    soldier("Chief"), lvl("trooper", soldier("trooper"), soldier("Medic")),
                    lvl("scout", soldier("scout")), lvl("other", soldier("unread"))))

            for first in paths:
                for extra in [(), ("medic",)]:
                    # The class selector and filenames come from different
                    # scripts. A declaration can also name a class in the root.
                    scripts = {"x": ("random", "readdatafile", *paths), "roles": ("trooper", "scout", *extra)}
                    manifest = self.manifest([first, "Trooper"])
                    manifest["loaded_scripts"] = ["x", "roles"]
                    manifest["calls"].extend([
                        {"name": "AddUnitClass", "args": [1, "MEDIC"]},
                        {"name": "SetHeroClass", "args": [1, "chief"]},
                        {"name": "AddUnitClass", "args": [1, "unread"]},
                    ])
                    cache = {}
                    expanded = zero_mod2._include_random_files(manifest, scripts, addon, {"bay": addon}, cache, set())
                    scoped = zero_mod2._sanitize_addon_manifest(expanded, addon, root / "game", {}, [])
                    scoped = zero_mod2._entity_sides(scoped, addon, {"bay": addon}, joined)
                    random_units = zero_mod2._include_random_units(scoped, scripts, joined, cache)
                    complete = zero_mod2._include_declared_units(random_units, joined)
                    sides = zero_mission2.mission_assets(complete, "bay")["sides"]
                    group, = complete["sideReads"]
                    self.assertEqual(group["paths"][first], group["recorded"])
                    self.assertEqual(len(sides), 2)
                    for path, side in group["paths"].items():
                        requested = sides[side]
                        self.assertEqual(requested, ["trooper", "scout", "medic", "chief"])
                        data = (joined / f"{side}.lvl").read_bytes()
                        sections = zero_swbf2.package_sections(data, requested)
                        self.assertEqual(sections, zero_swbf2.package_sections(data, ["trooper", "scout"]))
                        catalog = zero_swbf2.class_catalog([(data, sections)])
                        names, _ = selected_side_classes(data, sections, requested, catalog)
                        self.assertEqual(names, requested)
                        for name in names:
                            unit = zero_swbf2.resolve_class("entc", name, catalog)
                            self.assertIn(("GeometryName", Path(path).stem + "_" + name), unit["ownProps"])

    def test_duplicate_packages_come_from_the_side_the_mission_named(self):
        import zero_swbf2
        from test_addon_import import chunk, ucfb

        def army(model):
            ent = chunk(b"entc", chunk(b"TYPE", b"trooper\0") + chunk(b"BASE", b"soldier\0")
                        + chunk(b"PROP", struct.pack("<I", fnv1a("GeometryName")) + model + b"\0"))
            return ucfb(chunk(b"lvl_", struct.pack("<II", fnv1a("trooper"), 0) + ent))

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            addon = SimpleNamespace(name="gld", root=root / "addon")
            touch(root / "game/side/qrk.lvl", army(b"standard"))
            touch(root / "sides/gld__qrk.lvl", army(b"custom"))
            manifest = self.manifest(["SIDE\\qrk.lvl", "trooper"], ["dc:SIDE\\qrk.lvl", "trooper"],
                                     ["../../addon/GLD/data/_lvl_pc/side/qrk.lvl", "local"])
            result = zero_mod2._sanitize_addon_manifest(manifest, addon, root / "game", {"qrk": "gld__qrk"}, [])
            sides = zero_mission2.mission_assets(result, "gld")["sides"]
            self.assertEqual(sides, {"qrk": ["trooper"], "gld__qrk": ["trooper", "local"]})
            shared = self.manifest(["../../addon/GLD/data/_lvl_pc/side/qrk.lvl;trooper"])
            self.assertEqual(list(zero_mod2._addon_side_reads(shared)), [("gld", "qrk")])
            result = zero_mod2._sanitize_addon_manifest(shared, SimpleNamespace(name="bay"), root / "game", {}, [],
                                                       {"gld": {"qrk": "gld__qrk"}})
            self.assertEqual(result["calls"][0]["args"], ["dc:SIDE/gld__qrk.lvl;trooper"])
            with mock.patch.dict(os.environ, {zero_addon.MOD_SIDE_DIR: str(root / "sides")}):
                for name, model in (("qrk", "standard"), ("gld__qrk", "custom")):
                    data = zero_addon.side_archive(name, root / "game").read_bytes()
                    sections = zero_swbf2.package_sections(data, sides[name])
                    catalog = zero_swbf2.class_catalog([(data, sections)])
                    unit = zero_swbf2.resolve_class("entc", "trooper", catalog)
                    self.assertIn(("GeometryName", model), unit["ownProps"])

    def test_roster_classes_in_a_named_package_or_root_keep_their_own_side(self):
        import zero_swbf2
        from extract_swbf2 import selected_side_classes
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl

        def soldier(name):
            return _make_entc(name, "soldier", [])

        with tempfile.TemporaryDirectory() as tmp:
            joined = Path(tmp)
            army = ucfb(soldier("Medic"), soldier("unlisted"), soldier("reserved"),
                        lvl("pilot", soldier("pilot"), soldier("crew"), soldier("chief")),
                        lvl("absent", soldier("specialist")), lvl("reserved", soldier("other")))
            touch(joined / "isle__air.lvl", army)
            aux = ucfb(lvl("guard", soldier("Captain")))
            touch(joined / "isle__aux.lvl", aux)
            manifest = self.manifest(["dc:SIDE/isle__air.lvl;pilot"], ["dc:SIDE/isle__aux.lvl", "guard"],
                                     ["SIDE/game.lvl", "other"])
            manifest["calls"].extend({"name": "AddUnitClass", "args": [1, name]} for name in
                                     ("CREW", "medic", "specialist", "reserved", "missing", "crew"))
            manifest["calls"].append({"name": "SetHeroClass", "args": [1, "Chief"]})
            expanded = zero_mod2._include_declared_units(manifest, joined)
            sides = zero_mission2.mission_assets(expanded, "isle")["sides"]
            self.assertEqual(sides, {"isle__air": ["pilot", "crew", "medic", "chief"],
                                     "isle__aux": ["guard"], "game": ["other"]})
            sections = zero_swbf2.package_sections(army, sides["isle__air"])
            self.assertEqual(sections, zero_swbf2.package_sections(army, ["pilot"]))
            catalog = zero_swbf2.class_catalog([(army, sections)])
            names, _ = selected_side_classes(army, sections, sides["isle__air"], catalog)
            self.assertEqual(names, ["pilot", "crew", "medic", "chief"])
            self.assertEqual(manifest["calls"][0]["args"], ["dc:SIDE/isle__air.lvl;pilot"])
            sections = zero_swbf2.package_sections(aux, sides["isle__aux"])
            catalog = zero_swbf2.class_catalog([(aux, sections)])
            with mock.patch.object(zero_addon, "is_mod_run", return_value=True):
                names, packages = selected_side_classes(aux, sections, sides["isle__aux"], catalog)
            self.assertEqual(names, ["guard", "captain"])
            self.assertEqual(packages["captain"], "guard")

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
            rows, problems = zero_mod2.addon_missions(addon, zero_mission2.with_extended_tables(self.TABLES))
        self.assertEqual(problems, [])
        self.assertEqual(rows[0]["modeDescription"], "Defend the shore")
        locl = {fnv1a("glade.mode"): "High Tide"}
        self.assertFalse(zero_mod2.menu_missions(rows, {"map:bay"}, locl)[0]["plays"])
        mission, = zero_mod2.menu_missions(rows, {"map:bay", "effects:bay"}, locl)
        self.assertEqual((mission["id"], mission["eraName"], mission["modeName"], mission["addOn"]),
                         ("swbf2/bay:y:siege", "Późne lato", "High Tide", "gld"))
        self.assertTrue(mission["online"] and mission["plays"])
        self.assertEqual(mission["modeDescription"], "Defend the shore")
        self.assertEqual(mission["mapNameKey"], "mapname.name.bay")

    def test_patch_alone_offers_only_recorded_extra_missions_in_receipt_and_overlay(self):
        from prepare import Ran
        from test_scripts2 import body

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
                return {name: body("loom") for name in ("bayc_con", "bay1_boat", "bayc_c")}
            return {}

        def record(archive, script, **kwargs):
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
                    mock.patch("prepare.run_tool", side_effect=export_script_products):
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
        menu = zero_mod2.menu_missions(rows, {"map:gld", "effects:gld"}, {})
        self.assertEqual([m["script"] for m in menu if m.get("singleplayer", True)], ["gldg_con", "gldb_con"])
        self.assertEqual([m["script"] for m in menu if m["online"]], ["gldg_con", "gldm_con"])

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
                rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bayc_con"})
        self.assertEqual(rows, [])  # no mission.lvl in the add-on: nothing is held
        with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                mock.patch.object(zero_mod2, "child", return_value=Path("mission.lvl")), \
                mock.patch.object(Path, "read_bytes", return_value=b""), \
                mock.patch("zero_scripts2.script_index", return_value=held):
            rows, problems = zero_mod2.addon_missions(add_on, self.TABLES, {"bayc_con"})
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

    def test_direct_entity_armies_are_scoped_and_keep_the_declared_team(self):
        from test_addon_import import ucfb
        from test_extract_swbf2 import _make_entc
        from test_swbf2_readers import lvl
        addon = zero_addon.mod_add_ons()[0]
        joined = Path(self.tmp.name) / "joined"
        joined.mkdir()
        entry = self.entry("hall", "hallg_con", ["dc:QQ9/hall.lvl"], ["dc:Entity\\Blue.lvl", "platoon"],
                           ["SIDE/enemy.lvl", "guard"])
        manifest = entry[1]
        manifest["loaded_scripts"] = ["pick"]
        manifest["calls"].extend({"name": "AddUnitClass", "args": [1, name]} for name in ("rifleman", "medic"))
        paths = ("dc:entity/blue.lvl", "dc:entity/gold.lvl")
        for color in ("Blue", "Gold"):
            units = [_make_entc(name, "soldier", []) for name in ("Rifleman", "Medic")]
            touch(self.own / f"Entity/{color}.lvl", ucfb(lvl("platoon", *units)))
        groups = list(zero_mod2._world_groups("hall", [entry]))
        self.assertEqual(groups[0][1][0][1], [("dc:qq9/hall.lvl", [])])
        scripts = {"pick": ("random", "readdatafile", *paths, "platoon")}
        expanded = zero_mod2._include_random_files(manifest, scripts, addon, {"qq9": addon}, {}, set())
        scoped = zero_mod2._entity_sides(expanded, addon, {"qq9": addon}, joined)
        ready = zero_mod2._include_declared_units(scoped, joined)
        sides = zero_mission2.mission_assets(ready, "hall")["sides"]
        self.assertEqual(sides.pop("enemy"), ["guard"])
        self.assertEqual(set(scoped["sideReads"][0]["paths"]), set(paths))
        self.assertEqual(list(sides.values()), [["platoon", "rifleman", "medic"]] * 2)

    def test_a_whole_army_read_is_not_narrowed_by_a_second_package(self):
        for reads in (["dc:SIDE/guard.lvl"], ["dc:SIDE/guard.lvl", "pilot"]), (
                ["dc:SIDE/guard.lvl;pilot"], ["dc:SIDE/guard.lvl"]):
            manifest = self.manifest("hallg_con", *reads)
            self.assertEqual(zero_mission2.mission_assets(manifest, "hall")["sides"], {"guard": []})
            missions = [self.manifest("hallg_con", read) for read in reads]
            self.assertEqual(zero_mission2.merged_assets(missions, "hall")["sides"], {"guard": []})

    def test_nested_armies_can_be_shared_across_addons_without_colliding(self):
        addon = zero_addon.mod_add_ons()[0]
        joined = Path(self.tmp.name) / "joined"
        joined.mkdir()
        one = touch(self.own / "Entity/Guard/Reed.lvl", b"first")
        two = touch(self.own / "Entity/Locals/Reed.lvl", b"second")
        third = touch(self.own / "SIDE/Guard/Reed.lvl", b"third")
        fourth = touch(self.own / "SIDE/Fleet A/Guard/Reed.lvl", b"fourth")
        own = self.manifest("hallg_con", ["dc:entity/guard/reed.lvl", "sentry"],
                            ["dc:entity/locals/reed.lvl", "scout"], ["dc:SIDE\\Guard\\Reed.lvl;crew", "medic"],
                            ["dc:/side//fleet a/guard/reed.lvl", "pilot"])
        shared = self.manifest("groveg_con", ["../../addon/QQ9/data/_LVL_PC/Entity/Guard/Reed.lvl", "sentry"],
                               ["../../addon/QQ9/data/_LVL_PC/SIDE/Fleet A/Guard/Reed.lvl", "pilot"])
        own = zero_mod2._sanitize_addon_manifest(own, addon, self.game, {}, [])
        own = zero_mod2._entity_sides(own, addon, {"qq9": addon}, joined)
        shared = zero_mod2._entity_sides(shared, None, {"qq9": addon}, joined)
        sides = zero_mission2.mission_assets(own, "hall")["sides"]
        self.assertEqual(list(sides.values()), [["sentry"], ["scout"], ["crew", "medic"], ["pilot"]])
        self.assertEqual([(joined / f"{name}.lvl").read_bytes() for name in sides],
                         [p.read_bytes() for p in (one, two, third, fourth)])
        self.assertEqual(zero_mod2.dc_sides(shared), {list(sides)[0], list(sides)[3]})

    def test_nested_side_ids_stay_within_the_owner_and_the_fingerprint_limit(self):
        addon = zero_addon.mod_add_ons()[0]
        joined = Path(self.tmp.name) / "joined"
        joined.mkdir()
        base = "reed-" * 12
        names = [f"SIDE/Guard/{base}{part}.lvl" for part in ("a", "b")]
        for name in names:
            touch(self.own / name)
        manifest = self.manifest("hallg_con", *([f"dc:{name}"] for name in names))
        result = zero_mod2._entity_sides(manifest, addon, {"qq9": addon}, joined)
        sides = zero_mod2.dc_sides(result)
        self.assertEqual(len(sides), 2)
        self.assertTrue(all(len(side) <= 64 and (joined / f"{side}.lvl").is_file() for side in sides))
        outside = touch(self.own / "Other/Reed.lvl")
        invalid = self.manifest("hallg_con", ["dc:SIDE/../Other/Reed.lvl"],
                                ["../../addon/missing/data/_lvl_pc/" + names[0]])
        self.assertEqual(zero_mod2._entity_sides(invalid, addon, {"qq9": addon}, joined), invalid)
        self.assertEqual(len(list(joined.iterdir())), 2)
        if os.name == "posix":
            escape = self.own / "SIDE/Guard/Escape.lvl"
            escape.symlink_to(touch(self.game / outside.name))
            with self.assertRaisesRegex(ValueError, "outside its add-on folder"):
                zero_mod2._entity_sides(self.manifest("hallg_con", ["dc:SIDE/Guard/Escape.lvl"]),
                                        addon, {"qq9": addon}, joined)

    def test_a_mission_needing_the_script_extension_is_told_and_still_offered(self):
        features = ["changing the fog (SetFogEnable)", "web requests (HttpGet)"]
        rows = [{"map": "hall", "era": "g", "mode": mode, "script": f"hallg_{mode}"} for mode in ("con", "ctf", "hunt")]
        for row, needs in zip(rows, (features, [], features)):
            manifest = {**self.manifest(row["script"]), **({"extension_features": needs} if needs else {})}
            zero_mod2.take_extension_features(row, manifest)
            self.assertEqual(manifest, self.manifest(row["script"]))  # nothing of it reaches the prepared files
        note, = zero_mod2.extension_notes(rows)
        for part in (*features, "hallg_con, hallg_hunt"):
            self.assertIn(part, note)
        self.assertNotIn("ctf", note)
        menu = zero_mod2.menu_missions(rows, {"map:hall", "effects:hall"}, {})
        self.assertEqual([(m["plays"], m.get("missing")) for m in menu],
                         [(True, features), (True, None), (True, features)])

    def test_a_setup_that_stops_on_the_script_extension_names_it(self):
        error = RuntimeError("attempt to index global `GameExt' (a nil value)")
        self.assertIn("without BF2 Game Extension", zero_mod2.setup_problem("hallg_con", error))
        other = zero_mod2.setup_problem("hallg_con", RuntimeError("attempt to index global `hall' (a nil value)"))
        self.assertIn("its setup could not be recorded", other)

    def test_a_missing_mode_package_is_reported_for_its_mission_alone(self):
        body = struct.pack("<4sIII", b"lvl_", 8, fnv1a("hall_flag"), 0)
        world = touch(self.own / "QQ9/hall.lvl", struct.pack("<4sI", b"ucfb", len(body)) + body)
        plan = {"worlds": [{"path": str(world)}]}
        cache = {}
        self.assertEqual(zero_mod2._missing_world_layers(plan, ["hall_flag"], cache), [])
        self.assertEqual(zero_mod2._missing_world_layers(plan, ["hall_flag", "hall_duel"], cache), ["hall_duel"])
        self.assertEqual(zero_mod2._missing_world_layers(plan, [], cache), [])

    def test_missing_or_cut_sound_does_not_schedule_a_broken_bank(self):
        touch(self.own / "Sound/cut.lvl", b"ucfb\x10\0\0\0")
        manifest = self.manifest("qq9g_con", ["sound/absent.lvl;door"], ["dc:sound/cut.lvl;hall"], ["dc:QQ9/hall.lvl"])
        problems = []
        result = zero_mod2._sanitize_addon_manifest(manifest, zero_addon.mod_add_ons()[0], self.game, {}, problems)
        self.assertEqual([c["args"][0] for c in result["calls"]], ["dc:QQ9/hall.lvl"])
        self.assertIn("absent.lvl", problems[0])
        self.assertIn("cut.lvl", problems[1])

    def test_addon_read_of_missing_game_side_does_not_schedule_a_phantom_army(self):
        manifest = self.manifest("qq9g_con", ["SIDE/absent.lvl"], ["SIDE/qrk.lvl", "qrk_soldier"], ["dc:SIDE/aux.lvl"])
        touch(self.game / "SIDE/qrk.lvl")
        touch(self.game / "SIDE/aux.lvl")
        problems = []
        result = zero_mod2._sanitize_addon_manifest(manifest, zero_addon.mod_add_ons()[0], self.game, {}, problems)
        self.assertEqual(zero_mod2.game_sides(result), {"qrk", "aux"})
        self.assertIn("absent.lvl", problems[0])
        self.assertIn("game's SIDE/aux.lvl instead of missing dc:SIDE/aux.lvl", problems[1])

    def test_a_mission_reads_its_worlds_in_order_and_its_sky_apart(self):
        manifest = self.manifest("qq12g_ass", ["ingame.lvl"], ["SIDE\\qrk.lvl", "qrk_fly"], ["sound\\qqq.lvl;qq1gcw"],
                                 ["QQQ\\spa_sky.lvl", "end"], ["qqq\\QQ8.lvl", "qq8_Ass"],
                                 ["dc:QQ9\\extra.lvl", "qq1_ass"], ["dc:LOAD\\gcw.lvl"], ["qqq\\qq8.lvl", "qq8_more"])
        self.assertEqual(zero_mission2.world_reads(manifest),
                         [("qqq/qq8.lvl", ["qq8_ass", "qq8_more"]), ("dc:qq9/extra.lvl", ["qq1_ass"])])
        self.assertEqual(zero_mission2.sky_read(manifest), ("qqq/spa_sky.lvl", "end"))
        self.assertIsNone(zero_mission2.sky_read(self.manifest("x", ["qqq\\qq8.lvl"])))

    def test_identical_world_paths_keep_each_archives_own_named_layers(self):
        touch(self.own / "qqq/qq8.lvl")
        entry = self.entry("qq8", "qq8g_ass", ["QQQ/QQ8.lvl;Primary", "flags"],
                           ["dc:QQQ/QQ8.lvl;Secondary"], ["QQQ/spa_sky.lvl;Orbit"])
        plans, moved, problems = zero_mod2.world_plans([entry], self.game)
        self.assertEqual((moved, problems), ({}, []))
        self.assertEqual([w["read"] for w in plans["qq8"]["worlds"]], ["qqq/qq8.lvl", "dc:qqq/qq8.lvl"])
        self.assertEqual(zero_mission2.sky_read(entry[1]), ("qqq/spa_sky.lvl", "orbit"))
        path = touch(Path(self.tmp.name) / "plans.json", json.dumps(plans).encode())
        os.environ[zero_addon.MOD_WORLDS] = str(path)
        self.assertEqual(zero_mission2.mission_assets(entry[1], "qq8")["layers"], ["primary", "flags"])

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
        self.assertEqual(plans["gone"], {"worlds": [], "sky": None, "mission": (self.own / "mission.lvl").as_posix(),
                                         "missingWorld": "dc:qq9/absent.lvl"})
        self.assertEqual(problems, ["gone: dc:qq9/absent.lvl is read by its missions but is not there"])

    def test_replacement_shell_and_addon_keep_separate_worlds_skies_and_script_sources(self):
        from test_addon_import import ucfb
        from test_scripts2 import body, script, script_chain, script_index
        main = touch(self.game / "mission.lvl", ucfb(script("spa2c_c", body("loom"))))
        own = touch(self.own / "mission.lvl", ucfb(script("spa2c_ass", body("weft"))))
        base_world = touch(self.game / "spa/spa2.lvl")
        addon_world = touch(self.own / "qq9/cor.lvl")
        base_sky = touch(self.game / "spa/spa_sky.lvl")
        addon_sky = touch(self.own / "qq9/spa_sky.lvl")
        campaign = ({"map": "spa2", "script": "spa2c_c", "era": "cw", "mode": "c", "online": False},
                    self.manifest("spa2c_c", ["spa/spa2.lvl"], ["spa/spa_sky.lvl", "main"]), None, main)
        assault = self.entry("spa2", "spa2c_ass", ["dc:qq9/cor.lvl", "cor_assault"], ["dc:qq9/spa_sky.lvl", "mod"])
        assault[0].update(era="cw", mode="ass", online=True)
        plans, moved, problems = zero_mod2.world_plans([assault, campaign], self.game)
        self.assertEqual((problems, moved), ([], {"spa2c_ass": "spa2c"}))
        self.assertEqual(zero_mod2.world_plans([campaign, assault], self.game), (plans, moved, problems))
        self.assertEqual(zero_mod2.world_plans([campaign, assault], self.game, {"spa2c"})[1], {"spa2c_ass": "spa2c2"})
        path = touch(Path(self.tmp.name) / "plans.json", json.dumps(plans).encode())
        os.environ[zero_addon.MOD_WORLDS] = str(path)
        for key, entry, world, sky, layers, data in (
            ("spa2", campaign, base_world, base_sky, [], body("loom")),
            ("spa2c", assault, addon_world, addon_sky, ["cor_assault"], body("weft")),
        ):
            self.assertTrue(zero_addon.map_archive(key, self.game).samefile(world))
            self.assertTrue(Path(plans[key]["sky"]["path"]).samefile(sky))
            self.assertEqual(zero_mission2.mission_assets(entry[1], key)["layers"], layers)
            archive = zero_mission2.mission_archive(key)
            self.assertEqual(archive, entry[3])
            chain = script_chain(key, entry[1], script_index(archive.read_bytes()), named_for=plans[key].get("nameOf"))
            self.assertEqual(chain.path, f"maps/{key}/scripts/cw-{entry[0]['mode']}.json")
            self.assertEqual(chain.manifest["chunks"], [entry[0]["script"]])
            self.assertEqual(list(chain.bodies.values()), [data])
        rows = [campaign[0], {**assault[0], "map": "spa2c", "nameOf": "spa2"}]
        menu = zero_mod2.menu_missions(rows, {"map:spa2", "effects:spa2"}, {fnv1a("mapname.name.spa2"): "Orbit"})
        self.assertEqual([(m["id"], m["mapName"], m["script"], m["plays"]) for m in menu], [
            ("swbf2/spa2:cw:c", "Orbit", "spa2c_c", True), ("swbf2/spa2c:cw:ass", "Orbit", "spa2c_ass", False)])

    def test_combined_preparation_keeps_shell_and_addon_entries_in_distinct_map_steps(self):
        from test_addon_import import ucfb
        from test_scripts2 import body, script
        root = Path(self.tmp.name)
        patch = touch(root / "patch/shell.lvl")
        touch(self.game / "shell.lvl")
        touch(self.game / "mission.lvl", ucfb(script("spa2c_c", body("loom"))))
        touch(self.own / "mission.lvl", ucfb(script("spa2c_ass", body("weft"))))
        touch(self.game / "spa/spa2.lvl")
        touch(self.own / "qq9/cor.lvl")
        touch(self.own / "SIDE/Guard.lvl")
        touch(self.own / "SIDE/Reserve.lvl")
        touch(self.own / "SIDE/Unrelated.lvl")
        sibling = self.addon.parent / "QQ8"
        touch(sibling / "addme.script")
        touch(sibling / "data/_LVL_PC/SIDE/Scout.lvl")
        os.environ[zero_addon.MOD_ADDONS] += os.pathsep + str(sibling)
        shared = "../../addon/qq8/data/_lvl_pc/side/scout.lvl"
        shell = {"map": "spa2", "era": "cw", "mode": "c", "script": "spa2c_c", "online": False}
        addon = {**shell, "addOn": "qq9", "mode": "ass", "script": "spa2c_ass", "online": True}
        broken = {**addon, "mode": "con", "script": "spa2c_con"}
        alternatives = {"spa2c_ass": ("random", "scriptcb_isfileexist", "dc:side/reserve.lvl", "dc:side/missing.lvl"),
                        "unused": ("random", "scriptcb_isfileexist", "dc:side/unrelated.lvl")}
        touch(self.own / "SIDE/Bad/Guard.lvl")
        out = root / "out"

        def record(archive, name, **kwargs):
            own = archive == self.own / "mission.lvl"
            self.assertEqual(own, name in (addon["script"], broken["script"]))
            if name == broken["script"]:
                return self.manifest(name, ["dc:qq9/cor.lvl"], ["dc:SIDE/Bad/Guard.lvl", "guard"])
            available = json.loads(kwargs["present_files"].read_bytes())
            self.assertIn("spa/spa2.lvl", available)
            self.assertEqual("dc:side/guard.lvl" in available, own)
            self.assertEqual(shared in available, own)
            self.assertNotIn("dc:side/scout.lvl", available)
            manifest = self.manifest(name, ["dc:qq9/cor.lvl" if own else "spa/spa2.lvl"])
            manifest["loaded_scripts"] = [name]
            manifest["calls"].extend({"name": "ScriptCB_IsFileExist", "args": [path]}
                                     for path in [shared, "DC:SIDE\\Guard.lvl", "dc:side/scout.lvl"])
            return manifest

        with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(root / "base")}), \
                mock.patch.object(zero_mod2, "GAME", self.game), mock.patch.object(zero_mod2, "PUBLIC", out), \
                mock.patch("prepare.emit"), mock.patch("prepare.say"), mock.patch("zero_addon.localization", return_value={}), \
                mock.patch("zero_mod2.load_replaces", return_value={"shell.lvl": patch}), \
                mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                mock.patch("zero_mod2.listed_missions", side_effect=[[], [shell]]), \
                mock.patch("zero_mod2.addon_missions", return_value=([addon, broken], [])), \
                mock.patch("zero_mod2._random_script_names", return_value=alternatives), \
                mock.patch("zero_mod2._army_file", side_effect=ValueError("army outside add-on")), \
                mock.patch("zero_mod2.read_mission_manifest", side_effect=record), \
                mock.patch("prepare.run_tool", side_effect=export_script_products):
            status = zero_mod2.prepare_mod(SimpleNamespace(jobs=1, no_enhanced_sound=True))
        receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
        self.assertEqual(status, 0, receipt["failures"])
        self.assertTrue(any("spa2c_con" in p and "army outside add-on" in p for p in receipt["problems"]))
        self.assertEqual({m["id"]: m["script"] for m in receipt["missions"] if m["plays"]},
                         {"swbf2/spa2:cw:c": "spa2c_c", "swbf2/spa2c:cw:ass": "spa2c_ass"})
        self.assertEqual([m["id"] for m in json.loads((out / "missions.json").read_bytes())["missions"]],
                         ["swbf2/spa2:cw:c"])
        for key, mode, expected in [("spa2", "c", "loom"), ("spa2c", "ass", "weft")]:
            chain = json.loads((out / f"maps/{key}/scripts/cw-{mode}.json").read_bytes())
            self.assertEqual(chain["chunks"], [f"spa2c_{mode}"])
            self.assertEqual(chain.get("presentFiles"),
                             [shared, "dc:side/guard.lvl", "dc:side/reserve.lvl"] if mode == "ass" else None)
            self.assertEqual((out / chain["scripts"][0]["file"]).read_bytes(), body(expected))

    def test_online_root_map_has_identical_products_under_different_install_ids(self):
        from test_addon_import import ucfb
        from test_scripts2 import body, script
        root = Path(self.tmp.name)
        touch(self.game / "shell.lvl")
        touch(self.game / "mission.lvl", ucfb())
        touch(self.game / "side/rep.lvl", ucfb())
        row = {"map": "hall", "script": "hallc_con", "mode": "con", "era": "cw", "online": True}

        def record(archive, name, **kwargs):
            prefix = "../../addon/My_Map/data/_lvl_pc/"
            return self.manifest(name, [prefix + "qq9/hall.lvl"], [prefix + "SIDE/rep.lvl", "guard"])

        def produce(tool, *args, env):
            work = Path(env["BFE_CONTENT_DIR"])
            if tool == "extract.py" and "--side" in args:
                side = args[args.index("--side") + 1]
                touch(work / f"sides/{side}/units.json", b'{"units":{"guard":{}}}')
            result = export_script_products(tool, *args, env=env)
            if tool == "extract.py" and "--manifest" in args:
                setup = json.loads(args[args.index("--manifest") + 1].read_bytes())
                path = work / "maps/hall/map.json"
                data = json.loads(path.read_bytes())
                data["missions"]["hallc_con"]["sides"] = zero_mission2.mission_assets(setup, "hall")["sides"]
                path.write_text(json.dumps(data))
            return result

        def install(mod_id):
            source = root / mod_id / "source"
            out = root / mod_id / "prepared"
            touch(source / "addme.script")
            touch(source / "data/_LVL_PC/mission.lvl", ucfb(script("hallc_con", body("loom"))))
            touch(source / "data/_LVL_PC/qq9/hall.lvl", ucfb())
            touch(source / "data/_LVL_PC/SIDE/rep.lvl", ucfb())
            # Also model the ids passed by the earlier launcher. They must not
            # participate in the paths and bytes checked at online admission.
            env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(root / "base"),
                   zero_addon.MOD_ADDONS: str(source), "BFE_MOD_ROOT_ADDON": mod_id}
            def listing(addon, *args, **kwargs):
                return [{**row, "addOn": addon.name}], []
            with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", self.game), \
                    mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                    mock.patch("zero_addon.localization", return_value={}), mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                    mock.patch("zero_mod2.listed_missions", return_value=[]), mock.patch("zero_mod2.addon_missions", side_effect=listing), \
                    mock.patch("zero_mod2.read_mission_manifest", side_effect=record), mock.patch("prepare.run_tool", side_effect=produce):
                status = zero_mod2.prepare_mod(SimpleNamespace(jobs=2, no_enhanced_sound=True))
            receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
            self.assertEqual(status, 0, receipt)
            self.assertTrue(receipt["missions"][0]["plays"])
            files = {path: (out / path).read_bytes() for path in receipt["overlayFiles"]}
            self.assertIn("sides/source__rep/units.json", files)
            self.assertEqual(json.loads(files["maps/hall/map.json"])["missions"]["hallc_con"]["sides"], {"source__rep": ["guard"]})
            return files

        server = install("arena")
        self.assertEqual(install("arena-2"), server)
        self.assertEqual(install("a" * 62), server)

    def test_a_lost_recorder_is_not_a_bad_addon(self):
        for error in (FileNotFoundError("bfe-script-tool is not installed"),
                      RuntimeError("bfe-script-tool manifest failed for hall (rc=-9): ")):
            with self.assertRaises(type(error)):
                zero_mod2.check_recorder_failure(error)
        zero_mod2.check_recorder_failure(RuntimeError("bfe-script-tool manifest failed for hall (rc=1): invalid script"))

    def test_addon_failure_is_local_to_one_world_or_effects_pack(self):
        from prepare import Ran
        from test_addon_import import ucfb
        from test_scripts2 import body, script
        root = Path(self.tmp.name)
        out = root / "out"
        touch(self.game / "shell.lvl")
        touch(self.game / "mission.lvl", ucfb())
        touch(self.own / "SIDE/cut.lvl", b"ucfb")
        touch(self.own / "SIDE/broken.lvl", ucfb())
        rows = [{"map": name, "script": name + "c_con", "addOn": "qq9", "mode": "con", "era": "cw", "online": True}
                for name in ("hall", "extra", "gone")]
        touch(self.own / "mission.lvl", ucfb(*(script(row["script"], body("loom")) for row in rows)))

        def record(archive, name, **kwargs):
            return self.manifest(name, ["dc:qq9/" + name[:-5] + ".lvl"], ["dc:SIDE/cut.lvl", "pilot"],
                                 ["dc:SIDE/broken.lvl", "pilot"])

        def produce(tool, *args, env):
            if tool == "extract.py" and "--side" in args:
                return Ran(False, ["Missing army model"])
            if tool == "extract.py" and args[0] == "extra":
                return failure
            if tool == "zero_fx2.py":
                return Ran(False, ["Missing flame model"])
            return export_script_products(tool, *args, env=env)

        with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(root / "base")}), \
                mock.patch.object(zero_mod2, "GAME", self.game), mock.patch.object(zero_mod2, "PUBLIC", out), \
                mock.patch("prepare.emit"), mock.patch("prepare.say"), mock.patch("zero_addon.localization", return_value={}), \
                mock.patch("zero_mod2.read_mission_list_tables", return_value={}), mock.patch("zero_mod2.listed_missions", return_value=[]), \
                mock.patch("zero_mod2.addon_missions", return_value=(rows, [])), \
                mock.patch("zero_mod2.read_mission_manifest", side_effect=record), mock.patch("prepare.run_tool", side_effect=produce):
            for failure in (Ran(False, [], -9), Ran(False, ["NameError: undefined variable"], 1)):
                status = zero_mod2.prepare_mod(SimpleNamespace(jobs=2, no_enhanced_sound=True))
                failed = json.loads((out / zero_mod2.RECEIPT).read_bytes())
                self.assertEqual(status, 1, failed)
                self.assertFalse(failed.get("nothingToPrepare") or failed["complete"])
                self.assertIn("map:extra", [item["id"] for item in failed["failures"]])
            failure = Ran(False, ["Cannot read qq9/extra.lvl"], 1)
            status = zero_mod2.prepare_mod(SimpleNamespace(jobs=2, no_enhanced_sound=True))
        receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
        self.assertEqual(status, 0, receipt)
        self.assertTrue(all(p.startswith("Map left out: ") for p in receipt["problems"][:2]), receipt)
        self.assertEqual([m["map"] for m in receipt["missions"] if m["plays"]], ["hall"])
        for piece in ("extra.lvl", "gone.lvl", "flame model", "cut.lvl", "broken.lvl"):
            self.assertTrue(any(piece in p for p in receipt["problems"]), receipt)

    def test_mixed_reads_keep_new_game_packages_and_report_only_empty_rosters(self):
        from test_addon_import import ucfb
        from test_scripts2 import body, script
        root = Path(self.tmp.name)
        out = root / "out"
        shell = {"map": "spa2", "era": "cw", "mode": "c", "script": "spa2c_c", "online": False}
        addon = {**shell, "addOn": "qq9", "map": "hall", "script": "hallc_con", "mode": "con"}
        touch(self.game / "shell.lvl")
        touch(self.game / "mission.lvl", ucfb(script("spa2c_c", body("loom"))))
        touch(self.own / "mission.lvl", ucfb(script("hallc_con", body("weft"))))
        touch(self.game / "spa/spa2.lvl")
        for side in ("blue", "green"):
            touch(self.game / f"side/{side}.lvl")
            touch(root / f"base/sides/{side}/units.json", b'{"units":{"old":{}}}')
        touch(self.game / "side/red.lvl")
        touch(root / "base/sides/red/units.json", b'{"units":{"droid":{"base":"walkerdroid","actor":"actors/d.json"}}}')
        replacements = {"shell.lvl": touch(root / "patch/shell.lvl", ucfb()),
                        "side/green.lvl": touch(root / "patch/side/green.lvl", ucfb())}
        requested = {}

        def record(archive, name, **kwargs):
            if name == "hallc_con":
                manifest = self.manifest(name, ["dc:qq9/hall.lvl"], ["SIDE\\Blue.lvl"], ["side/blue.lvl;new"])
            else:
                manifest = self.manifest(name, ["spa/spa2.lvl"], ["SIDE/green.lvl", "new"], ["side/green.lvl"])
            manifest["loaded_scripts"] = [name]
            manifest["calls"].extend([{"name": "ReadDataFile", "args": ["side/red.lvl", "droid"]},
                                      {"name": "AddUnitClass", "args": [2, "Droid"]},
                                      {"name": "AddUnitClass", "args": [1, "missing"]},
                                      {"name": "AddUnitClass", "args": [1, "trooper"]},
                                      {"name": "SetHeroClass", "args": [1, "hero"]}])
            if name == "spa2c_c":
                manifest["calls"].append({"name": "AddUnitClass", "args": [3, "missing_guard"]})
            return manifest

        def produce(tool, *args, env):
            if tool == "extract.py" and "--side" in args:
                side = args[args.index("--side") + 1]
                requested[side] = [args[i + 1] for i, arg in enumerate(args) if arg == "--unit"]
                soldier = {"base": "soldier", "actor": "actors/body.json"}
                units = {"hero": soldier, "trooper": soldier if side == "green" else {**soldier, "actor": None}}
                touch(Path(env["BFE_CONTENT_DIR"]) / f"sides/{side}/units.json", json.dumps({"units": units}).encode())
            return export_script_products(tool, *args, env=env)

        with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(root / "base")}), \
                mock.patch.object(zero_mod2, "GAME", self.game), mock.patch.object(zero_mod2, "PUBLIC", out), \
                mock.patch("prepare.emit"), mock.patch("prepare.say"), mock.patch("zero_addon.localization", return_value={}), \
                mock.patch("zero_mod2.load_replaces", return_value=replacements), \
                mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                mock.patch("zero_mod2.listed_missions", side_effect=[[], [shell]]), \
                mock.patch("zero_mod2.addon_missions", return_value=([addon], [])), \
                mock.patch("zero_mod2.read_mission_manifest", side_effect=record), \
                mock.patch("prepare.run_tool", side_effect=produce):
            status = zero_mod2.prepare_mod(SimpleNamespace(jobs=1, no_enhanced_sound=True))
        receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
        self.assertEqual(status, 0, receipt["failures"])
        self.assertEqual(requested, {"blue": ["old", "new"], "green": ["old", "new"]})
        self.assertTrue(any("hallc_con" in p and "team 1" in p and "sides/blue/units.json" in p
                            for p in receipt["problems"]), receipt["problems"])
        self.assertTrue(any("spa2c_c" in p and "team 3" in p for p in receipt["problems"]))
        self.assertFalse(any("team 2" in p for p in receipt["problems"]))
        self.assertEqual({m["script"]: m["plays"] for m in receipt["missions"]}, {"hallc_con": False, "spa2c_c": True})

    def test_same_world_different_script_archives_or_sky_selections_do_not_merge(self):
        main = touch(self.game / "mission.lvl")
        shell = ({"map": "qq8", "script": "qq8c_c"}, self.manifest("qq8c_c", ["qqq/qq8.lvl"]), None, main)
        plans, moved, problems = zero_mod2.world_plans([
            shell, self.entry("qq8", "qq8c_con", ["qqq/qq8.lvl"]),
            self.entry("qq8", "qq8g_ass", ["qqq/qq8.lvl"], ["qqq/spa_sky.lvl", "end"]),
            self.entry("qq8", "qq8g_ctf", ["qqq/qq8.lvl"], ["qqq/spa_sky.lvl", "other"]),
        ], self.game)
        self.assertEqual(problems, [])
        self.assertEqual(moved, {"qq8c_con": "qq8c", "qq8g_ass": "qq8g", "qq8g_ctf": "qq8g2"})
        self.assertEqual([p["mission"] for p in plans.values()],
                         [main.as_posix()] + [(self.own / "mission.lvl").as_posix()] * 3)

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


class InterruptedMod(unittest.TestCase):
    def test_missing_spelling_in_a_case_sensitive_subfolder_cannot_pass(self):
        import zero_mod_resume as resume
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / ".content"
            first = touch(root / "audio/streams/VOICE.json", b"one")
            second = first.with_name("voice.json")
            if second.exists():
                self.skipTest("this folder keeps one spelling")
            rows = [["first", resume.products(root, [first])]]
            touch(second, b"two")
            rows.append(["last", resume.products(root, [second])])
            # The parent accepts .CONTENT too, but streams keeps both files.
            with mock.patch.object(Path, "samefile", return_value=True):
                first.unlink()
                self.assertEqual(resume.mismatch(root, rows), "audio/streams/VOICE.json from first is missing")

    def test_stream_alias_uses_the_disk_and_the_last_install_even_when_lower_disagrees(self):
        import zero_mod_resume as resume
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / "123"
            touch(root / "audio/streams/É.JSON", b"one")
            actual = next((root / "audio/streams").iterdir())
            alias = actual.with_name("e\u0301.json")
            rows = [["map:z", resume.products(root, [actual])]]
            touch(actual, b"two")
            rows.append(["map:a", {"audio/streams/" + alias.name: [3, resume.digest(actual)]}])
            # A volume accepting both Unicode spellings with the first name retained.
            lstat = Path.lstat
            with mock.patch.object(Path, "lstat", lambda p: lstat(actual if p.name == alias.name else p)):
                self.assertEqual(resume.mismatch(root, rows), "")
                self.assertEqual(resume.mismatch(root, rows[::-1]), f"audio/streams/{actual.name} changed after map:z")

    def test_a_failed_prerequisite_also_skips_indirect_dependents_in_any_order(self):
        from prepare import run_steps, step
        ran, finished = [], {}
        def make(key, after=()):
            def run():
                ran.append(key)
                return key != "side:a"
            return step(key, "core", key, 1, True, run, after=after)
        plan = [make("final", ("skins",)), make("skins", ("side:",)), make("side:a"), make("independent")]
        with mock.patch("prepare.emit"):
            run_steps(plan, 1, lambda item, ok, time: finished.update({item[0]: bool(ok)}), workers=1, require_success=True)
        self.assertEqual(ran, ["side:a", "independent"])
        self.assertEqual(finished, {"independent": True, "side:a": False, "skins": False, "final": False})

    def test_recovery_checks_addon_and_library_inputs_and_leaves_unrelated_files_alone(self):
        import zero_mod_resume as resume
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            unknown = touch(root / "keep", b"other")
            touch(root / ".prepare-mod.json", b"{}")
            with self.assertRaisesRegex(ValueError, "dedicated"):
                resume.resume(root, {}, "changed", [])
            self.assertEqual(unknown.read_bytes(), b"other")
            base = root / "library"
            library = touch(base / ".prepare-swbf2.json", b'{"version":1}')
            payload = touch(root / "addon/side.lvl", b"first")
            addons = [SimpleNamespace(name="dune", folder=payload.parent)]
            original = resume.input_files(base, addons, {})
            for path, data in [(payload, b"other"), (library, b'{"version":2}')]:
                stat = path.stat()
                previous = path.read_bytes()
                path.write_bytes(data)
                os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))
                self.assertNotEqual(original, resume.input_files(base, addons, {}))
                path.write_bytes(previous)
                os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))

    def test_recovery_checks_the_contents_of_every_completed_manifest(self):
        import zero_mod_resume as resume
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            manifest = touch(root / "maps/des/scripts/gcw-con.json", b'{"script":"one"}')
            outputs = [["map:des", resume.products(root, [manifest])]]
            receipt = {"family": "swbf2", "swbf2Version": 1, "done": ["map:des"],
                       "products": outputs, "inputs": "same", "complete": False}
            def retry():
                return resume.resume(root, receipt, "same", [("map:des",)])
            self.assertEqual(retry(), outputs)
            stat = manifest.stat()
            manifest.write_bytes(b'{"script":"two"}')
            os.utime(manifest, ns=(stat.st_atime_ns, stat.st_mtime_ns))
            self.assertEqual(retry(), [])
            self.assertFalse(manifest.exists())
            self.assertEqual(retry(), [])

    def test_two_battles_that_spell_one_sound_bank_differently_finish_on_a_disk_that_ignores_case(self):
        """The Conversion Pack's failure (#357): the last step passes, then the inventory cannot find both spellings."""
        from threading import Event
        from prepare import Ran
        import zero_mod_resume
        replace, products, lstat = zero_mod2.replace, zero_mod_resume.products, Path.lstat
        rep_installed = Event()

        # Windows' and macOS's rule on any test disk: every spelling of a name is the file already there.
        def on_disk(path):
            here = out
            for part in path.relative_to(out).parts:
                names = {p.name.lower(): p.name for p in here.iterdir()} if here.is_dir() else {}
                here = here / names.get(part.lower(), part)
            return here

        def one_file(source, target):
            # install() already made the requested parent. On a case-sensitive
            # test disk that can leave a second, empty directory.
            if target.parent.parent == out / "audio" and not any(target.parent.iterdir()):
                target.parent.rmdir()
            target = on_disk(target)
            target.parent.mkdir(parents=True, exist_ok=True)
            return replace(source, target)

        def stamped(root, paths):
            rows = {path.relative_to(root).as_posix(): row for path in paths
                    for row in products(root, [on_disk(path)]).values()}
            if "sides/rep/units.json" in rows:
                rep_installed.set()
            return rows

        def produce(tool, *args, env):
            work = Path(env["BFE_CONTENT_DIR"])
            if tool == "extract.py":
                side = args[args.index("--side") + 1]
                if side == "cis":  # Install in the opposite order from the plan.
                    self.assertTrue(rep_installed.wait(10))
                bank = {"cis": "Isle1CW", "rep": "isle1cw"}[side]
                touch(work / "sides" / side / "units.json", b'{"units":{"droid":{}}}')
                touch(work / "audio" / bank / "sound.json", json.dumps({"map": side}).encode())
                touch(work / "audio" / bank / "bank.bin", side.encode() * (2 if side == "rep" else 1))
            else:
                touch(work / "firstperson/arms.json", b"{}")
                if harm:
                    harm()
            return Ran(True)

        def attempt():
            rep_installed.clear()
            return zero_mod2.prepare_mod(SimpleNamespace(jobs=2, no_enhanced_sound=True))

        def bank_file(name):
            return next(p for p in out.rglob(name) if p.parent.name.lower() == "isle1cw")

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            base, game, out = root / "base", root / "game/GameData/data/_lvl_pc", root / "work"
            touch(game / "mission.lvl")
            for side in ("cis", "rep"):
                touch(base / f"sides/{side}/units.json", b'{"requested":["droid"],"units":{"droid":{}}}')
                touch(game / f"side/{side}.lvl")
            replaces = {f"side/{side}.lvl": touch(root / f"{side}.lvl", side.encode()) for side in ("cis", "rep")}
            harm = None
            env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(base), zero_addon.MOD_ADDONS: ""}
            with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", game), \
                    mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                    mock.patch("zero_mod2.load_replaces", return_value=replaces), mock.patch("zero_addon.localization", return_value={}), \
                    mock.patch("zero_mod2.read_mission_list_tables", return_value={}), mock.patch("zero_mod2.listed_missions", return_value=[]), \
                    mock.patch("prepare.run_tool", side_effect=produce), mock.patch("zero_mod2.replace", side_effect=one_file), \
                    mock.patch("prepare.extraction_workers", return_value=2), \
                    mock.patch.object(zero_mod_resume, "products", side_effect=stamped), \
                    mock.patch.object(Path, "lstat", lambda p: lstat(on_disk(p) if p.is_relative_to(out) else p)):
                self.assertEqual(attempt(), 0)
                self.assertEqual(bank_file("bank.bin").read_bytes(), b"cis")
                # A file harmed by no step still stops the run, whichever spelling it has, and is named.
                for harm, wrong in (
                        (lambda: bank_file("bank.bin").write_bytes(b"short"), r"\(audio/\S+/bank\.bin changed after side:"),
                        (lambda: bank_file("sound.json").unlink(), r"\(audio/\S+/sound\.json from side:\w+ is missing\)"),
                        (lambda: touch(out / "audio/extra.bin"), r"\(audio/extra\.bin was not written by a finished step\)")):
                    with self.assertRaisesRegex(ValueError, wrong):
                        attempt()
                # Preparing again after those failures, in the same folder.
                harm = None
                self.assertEqual(attempt(), 0)
                receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
            self.assertTrue(receipt["complete"])
            self.assertEqual([name.lower() for name in receipt["replacedBanks"]], ["isle1cw"])
            self.assertEqual(len([p for p in out.rglob("bank.bin")]), 1)

    def test_names_that_differ_only_in_case_stay_two_files_where_the_disk_keeps_both(self):
        import zero_mod_resume as resume
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / ".content"
            touch(root / "audio/Isle/bank.bin", b"one")
            if (root / "audio/isle/bank.bin").exists():
                self.skipTest("this disk keeps one of them")
            touch(root / "audio/isle/bank.bin", b"other")
            rows = [[key, resume.products(root, [root / f"audio/{key}/bank.bin"])] for key in ("Isle", "isle")]
            self.assertEqual(resume.mismatch(root, rows), "")
            (root / "audio/Isle/bank.bin").unlink()
            self.assertEqual(resume.mismatch(root, rows), "audio/Isle/bank.bin from Isle is missing")

    def test_retry_rechecks_side_products_and_never_saves_consumers_of_a_failed_side(self):
        from prepare import Ran
        from zero_mod_options import options_stamp
        flag = {"kind": "flag-file", "present": False}
        spec = {"options": [{"choices": [{"files": [{"action": flag}]}]}]}
        before = options_stamp(spec)
        flag["present"] = True
        self.assertNotEqual(before, options_stamp(spec))

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            base, game, out = root / "base", root / "game/GameData/data/_lvl_pc", root / "work"
            side = "sides/cis/units.json"
            touch(base / side, b'{"requested":["droid"],"units":{"droid":{}}}')
            touch(game / "side/cis.lvl")
            touch(game / "mission.lvl")
            source = touch(root / "cis.lvl", b"model1")
            replaces = {"side/cis.lvl": source, "user_script_9.lvl": touch(root / "slot.lvl", b"ucfb\0\0\0\0")}
            ran = []

            def produce(tool, *args, env):
                ran.append(tool)
                if tool == fail:
                    return Ran(False, ["failure"])
                work = Path(env["BFE_CONTENT_DIR"])
                if tool == "extract.py":
                    if fail == "missing index":
                        return Ran(True)
                    touch(work / side, json.dumps({"units": {"droid": {"model": source.read_text()}}}).encode())
                else:
                    touch(work / (tool + ".txt"), (out / side).read_bytes() if (out / side).exists() else b"stock")
                return Ran(True)

            def attempt(failure=""):
                nonlocal fail
                fail = failure
                ran.clear()
                status = zero_mod2.prepare_mod(SimpleNamespace(jobs=2, no_enhanced_sound=True))
                self.assertEqual(status, int(bool(failure)))
                return json.loads((out / zero_mod2.RECEIPT).read_bytes())

            fail = ""
            env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(base), zero_addon.MOD_ADDONS: ""}
            with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod2, "GAME", game), \
                    mock.patch.object(zero_mod2, "PUBLIC", out), mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                    mock.patch("zero_mod2.load_replaces", return_value=replaces), mock.patch("zero_addon.localization", return_value={}), \
                    mock.patch("zero_mod2.read_mission_list_tables", return_value={}), mock.patch("zero_mod2.listed_missions", return_value=[]), \
                    mock.patch("zero_mod_skins.mod_id_of", return_value="pack"), mock.patch("zero_mod_skins.wanted", return_value=True), \
                    mock.patch("prepare.run_tool", side_effect=produce):
                receipt = attempt("missing index")
                self.assertEqual(ran, ["extract.py"])
                self.assertIn("units.json", receipt["failures"][0]["error"])
                receipt = attempt("extract.py")
                self.assertEqual(ran, ["extract.py"])
                self.assertNotIn("skins", receipt["done"])
                self.assertNotIn("firstperson", receipt["done"])
                # An unfinished preparation from Preview 501 or 502 must
                # rebuild even intact side files that can contain NaN normals.
                with mock.patch.object(zero_mod2, "RECEIPT_VERSION", 12):
                    attempt("zero_fp2.py")
                self.assertIn(b"model1", (out / "zero_mod_skins.py.txt").read_bytes())
                attempt("zero_fp2.py")
                self.assertIn("extract.py", ran)
                attempt("zero_fp2.py")
                self.assertEqual(ran, ["zero_fp2.py"])
                (out / side).unlink()
                attempt("zero_fp2.py")
                self.assertIn("extract.py", ran)
                self.assertIn("zero_mod_skins.py", ran)
                stat = source.stat()
                source.write_bytes(b"model2")
                os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))
                attempt("zero_fp2.py")
                self.assertIn(b"model2", (out / "zero_mod_skins.py.txt").read_bytes())
                del replaces["side/cis.lvl"]
                self.assertNotIn(side, attempt()["overlayFiles"])
                self.assertEqual((out / "zero_mod_skins.py.txt").read_bytes(), b"stock")


class AudioChoices(unittest.TestCase):
    def test_line_sharing_requires_complete_payload_and_matching_layout(self):
        from zero_mod_sound import same_segments

        with tempfile.TemporaryDirectory() as tmp:
            mod = touch(Path(tmp) / "mod.bin", b"abcd")
            base = touch(Path(tmp) / "base.bin", b"abcd")
            index = {"channels": 1, "segments": {"line": [0, 4, 2, 24000], "short": [3, 4, 2, 24000]}}
            self.assertEqual(same_segments(index, index, mod, base), {"line"})
            self.assertFalse(same_segments(dict(index, channels=2), index, mod, base))
            mod.write_bytes(b"abce")
            self.assertFalse(same_segments(index, index, mod, base))

    def test_pruning_preserves_audio_pairs_and_restores_only_voices(self):
        import zero_mod_options as options
        from test_zero_sound import chunk, info

        def archive(rate, music=None):
            def stream(name):
                head = [("Name", fnv1a(name)), ("Format", 5), ("NumChannels", 1)]
                items = [[("Id", i), ("Frequency", hz), ("Size", 36), (0x1D48FEEF, 64)]
                         for i, hz in enumerate([music if name == "cw_music" and music else rate, 22050])]
                return chunk("StreamList", chunk("Stream", info(head, items, "SegmentInfo") + chunk("Data", bytes(72))))
            return chunk(b"ucfb", b"".join(stream(name) for name in ("rep_unit_vo_slow", "cw_music", "myg1")))

        def group(name, target):
            sub = {"target": target, "action": {"kind": "use-stock"}}
            return {"id": name, "default": "mod", "choices": [{"id": "mod"}, {"id": "original", "files": [sub]}]}

        with tempfile.TemporaryDirectory() as tmp:
            base, game = Path(tmp) / "base", Path(tmp) / "game"
            common = "sound/common.bnk"
            global_lvl = "sound/global.lvl"
            touch(game / common, b"base")
            touch(game / global_lvl, archive(22050))
            replaces = {common: touch(Path(tmp) / common, b"pack"), global_lvl: touch(Path(tmp) / global_lvl, archive(12000))}
            for name in ("rep_unit_vo_slow", "cw_music", "myg1"):
                touch(base / f"audio/streams/{name}.json", b"{}")
            options.extract_replaced_streams({global_lvl: game / global_lvl}, base, base)
            touch(base / "audio/qq/sound.json", b"{}")
            touch(base / "audio/qq/bank.bin", b"base")
            for prune in (zero_mod2.drop_library_copies, options._drop_identical):
                mod = Path(tmp) / prune.__name__
                options.extract_replaced_streams(replaces, base, mod)
                touch(mod / "audio/qq/sound.json", b"{}")
                touch(mod / "audio/qq/bank.bin", b"pack")
                prune(mod, base)
                self.assertTrue((mod / "audio/qq/sound.json").is_file())
                self.assertEqual((mod / "audio/qq/bank.bin").read_bytes(), b"pack")
                self.assertEqual((mod / "audio/streams/rep_unit_vo_slow.bin").read_bytes(), bytes(72))
                index = json.loads((mod / "audio/streams/rep_unit_vo_slow.json").read_bytes())
                self.assertEqual(index["librarySegments"], ["0x00000001"])
                receipt = {}
                options._prepare_audio_groups([group("sound-effects", common), group("clone-voice-over", global_lvl)],
                                              tmp, replaces, base, game, mod, None, {}, None, 1, receipt, print)
                self.assertEqual(receipt["sound-effects"]["original"]["restoreStockBanks"], ["qq"])
                self.assertEqual(receipt["clone-voice-over"]["original"]["omitPrepared"],
                                 ["audio/streams/rep_unit_vo_slow.bin", "audio/streams/rep_unit_vo_slow.json"])

                # A backup with library voices and its own music still restores only the voices.
                touch(Path(tmp) / "backup.lvl", archive(22050, music=16000))
                backup = group("clone-voice-over", global_lvl)
                backup["choices"][1]["files"][0]["action"] = {"kind": "use-mod-file", "source": "backup.lvl"}
                other = {}
                options._prepare_audio_groups([backup], tmp, replaces, base, game, mod, None, {}, None, 1, other, print)
                self.assertEqual(other["clone-voice-over"], receipt["clone-voice-over"])

    def test_option_sounds_are_prepared_with_the_system_temporary_folder_on_another_drive(self):
        import errno
        import zero_mod_options as options
        rename = Path.replace

        def extract(tool, map_id, *args, env):
            touch(Path(env["BFE_CONTENT_DIR"]) / f"audio/{map_id}/bank.bin", b"pack")
            touch(Path(env["BFE_CONTENT_DIR"]) / "audio/index.json", b"{}")
            return True

        with tempfile.TemporaryDirectory() as tmp:
            system, public = Path(tmp) / "system", Path(tmp) / "mod"
            system.mkdir()

            def across_drives(source, target):
                if source.is_relative_to(system) != Path(target).is_relative_to(system):
                    raise OSError(errno.EXDEV, "Invalid cross-device link")
                return rename(source, target)

            dest = public / ".options/sound-effects/original"
            with mock.patch.object(tempfile, "tempdir", str(system)), \
                    mock.patch.object(Path, "replace", across_drives), \
                    mock.patch("prepare.run_tool", extract), \
                    mock.patch.object(options, "build_virtual_game", return_value=(Path(tmp) / "game", None)):
                self.assertTrue(options._prepare_audio_subset(
                    {"qq1"}, {}, dest, public, Path(tmp) / "game", Path(tmp) / "base", None, {}, None,
                    {"qq1": [{"script": "qq1c_con"}]}, 1))
            self.assertEqual([p.relative_to(public).as_posix() for p in public.rglob("*") if p.is_file()],
                             [".options/sound-effects/original/audio/qq1/bank.bin"])
            self.assertEqual(list((public / ".locks").iterdir()), [])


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

    def test_an_army_of_the_game_stays_whole_when_a_mod_asks_for_a_few_of_its_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            touch(base / "sides/qrk/units.json", b'{"requested": ["qrk_dome", "qrk_guard", "qrk_scout"], "units": '
                                                 b'{"qrk_guard": {}, "qrk_scout": {}}}')
            touch(base / "sides/zul/units.json", b'{"requested": ["zul_pack"], "units": {"zul_elder": {"package": "zul_pack"}}}')

            def sides(addon, game=None, own=(), replaced=()):
                return zero_mod2.sides_to_prepare(base, addon, game or {}, set(own), set(replaced))[0]

            # A package of models the library asked for is no class of the army, but nothing is missing.
            self.assertEqual(sides({"qrk": ["QRK_Dome", "qrk_guard"], "zul": ["zul_pack", "zul_elder"]}), {})
            self.assertEqual(sides({}, {"qrk": ["qrk_dome"]}), {})
            mission = Worlds.manifest("bayt_con", ["SIDE/qrk.lvl;QRK_New", "qrk_guard"],
                                      ["SIDE/zul.lvl;zul_pack"], ["dc:SIDE/other.lvl;custom"])
            self.assertEqual(zero_mod2.extended_game_sides(base, [mission]), {"qrk"})
            whole = ["qrk_dome", "qrk_guard", "qrk_scout"]
            for asked in ({"addon": {"qrk": ["qrk_new", "qrk_dome"]}}, {"addon": {}, "game": {"qrk": ["qrk_new"]}}):
                self.assertEqual(sides(**asked), {"qrk": [*whole, "qrk_new"]})
            self.assertEqual(sides({"qrk": ["qrk_guard"]}, replaced=["qrk"]), {"qrk": whole})
            self.assertEqual(sides({"qrk": ["qrk_guard"], "new": ["new_one"]}, own=["qrk", "new"]),
                             {"qrk": ["qrk_guard"], "new": ["new_one"]})
            self.assertEqual(sides({"new": []}), {"new": []})

    def test_names_come_from_the_text_tables(self):
        locl = {fnv1a("mapname.name.gld"): "Glade Ridge", fnv1a("modename.name.con"): "Conquest"}
        self.assertEqual(zero_mod2.map_name(locl, "gld"), "Glade Ridge")
        self.assertEqual(zero_mod2.map_name(locl, "zzz"), "ZZZ")
        self.assertEqual(zero_mod2.text(locl, "modename.name.con", "con"), "Conquest")
        self.assertEqual(zero_mod2.text(locl, None, "con"), "con")


if __name__ == "__main__":
    unittest.main()
