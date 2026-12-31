"""Synthetic unit tests for 2005 extended mission lists, addon path handling, and mod preparation helpers."""

import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import zero_addon
import zero_hud2
import zero_mission2
import zero_mod2
import zero_mod_replace
import zero_swbf2


class FlyerPathTests(unittest.TestCase):
    def test_path_group_and_class_are_separate_from_node_properties(self):
        def chunk(tag, body):
            return tag + struct.pack("<I", len(body)) + body + bytes(-len(body) % 4)

        def data(key, *values):
            body = struct.pack("<IB", zero_swbf2.fnv1a(key), len(values))
            text = b""
            for value in values:
                if isinstance(value, str):
                    body += struct.pack("<I", 4 * len(values) + len(text))
                    text += value.encode() + b"\0"
                else:
                    body += struct.pack("<f", value)
            return chunk(b"DATA", body + struct.pack("<I", len(text)) + text)

        props = data("Name", "entitypath patrol") + data("Class", "transport") + data("Direction", 1)
        node = data("Position", 3, 4, 5) + data("Properties", 1) + chunk(b"SCOP", data("Property", "Name", "turn"))
        nodes = data("Nodes", 1) + chunk(b"SCOP", data("Node", 0) + chunk(b"SCOP", node))
        record = data("Path", "entitypath leg") + chunk(b"SCOP", data("Properties", 3) + chunk(b"SCOP", props) + nodes)
        record += data("Path", "spawn")
        spawns, paths = zero_swbf2.parse_paths(record, 0, len(record))
        self.assertEqual(list(spawns), ["entitypath leg", "spawn"])
        self.assertEqual(paths[0]["properties"], {"Name": "entitypath patrol", "Class": "transport", "Direction": 1})
        self.assertEqual(paths[0]["nodes"][0]["properties"], {"Name": "turn"})
        self.assertEqual(spawns["entitypath leg"], [[3, 4, -5, 0]])
        self.assertNotIn("properties", paths[1])


class ExtendedMissionListTests(unittest.TestCase):
    def test_list_missions_unwraps_mixed_bfe_tables_and_reads_custom_eras_and_modes(self):
        tables = {
            "gMapEras": [
                {"key": "era_c", "subst": "c", "showstr": "common.era.cw"},
                {"key": "era_k", "subst": "k", "showstr": "common.era.k"},
            ],
            "gMapModes": [
                {"key": "mode_con", "subst": "con", "showstr": "modename.name.con", "descstr": "modename.description.con"},
                {"key": "mode_c", "subst": "c", "showstr": "modename.name.c", "descstr": "modename.description.c"},
                {"key": "mode_siege", "subst": "siege", "showstr": "modename.name.siege", "descstr": "modename.description.siege"},
            ],
            "sp_missionselect_listbox_contents": [
                {
                    "$bfe": "table",
                    "entries": [
                        [1, 1],
                        ["mapluafile", "qq1%s_%s"],
                        ["isModLevel", 1], ["red", 255.0], ["green", 0], ["blue", 999],
                        ["era_c", 1],
                        ["era_k", 1],
                        ["mode_con_c", 1],
                        ["mode_c_c", 1],
                        ["mode_siege_k", 1],
                        [
                            "change",
                            {
                                "$bfe": "table",
                                "entries": [
                                    ["k", {"name": "custom.era.k"}],
                                    ["siege", {"name": "custom.mode.siege"}],
                                ],
                            },
                        ],
                    ],
                }
            ],
            "mp_missionselect_listbox_contents": [
                {"mapluafile": "qq1%s_%s", "era_k": 1, "mode_siege_k": 1, "blue": 45},
            ],
        }
        rows = zero_mission2.list_missions(tables)
        self.assertEqual([r["script"] for r in rows], ["qq1c_con", "qq1c_c", "qq1k_siege"])
        self.assertEqual(rows[0]["era"], "cw")
        self.assertFalse(rows[0]["online"])
        self.assertEqual(rows[1]["mode"], "c")
        self.assertEqual(rows[2]["era"], "k")
        self.assertEqual(rows[2]["eraName"], "custom.era.k")
        self.assertEqual(rows[2]["modeName"], "custom.mode.siege")
        self.assertTrue(rows[2]["online"])
        menu = zero_mod2.menu_missions(rows, {"map:qq1", "effects:qq1"}, {})
        self.assertEqual(menu[2]["mapColor"], {
            "instant": {"modLevel": True, "rgb": [255, 0, None]},
            "hosted": {"modLevel": False, "rgb": [None, None, 45]},
        })

    def test_with_extended_tables_adds_v13_modes_and_eras(self):
        base = {
            "gMapEras": [{"key": "era_c", "subst": "c", "showstr": "common.era.cw"}],
            "gMapModes": [{"key": "mode_con", "subst": "con", "showstr": "modename.name.con"}],
        }
        ext = zero_mission2.with_extended_tables(base)
        mode_keys = {m["key"] for m in ext["gMapModes"]}
        self.assertIn("mode_c", mode_keys)
        self.assertIn("mode_siege", mode_keys)
        era_letters = {e["subst"] for e in ext["gMapEras"]}
        self.assertIn("k", era_letters)
        self.assertIn("1", era_letters)


class AddonMissionTests(unittest.TestCase):
    """The missions of an add-on whose addme script extends the game's own list (zero_mod2.addon_missions)."""

    STOCK = {"mapluafile": "cor1%s_%s", "era_c": 1, "mode_con_c": 1}

    def missions(self, listing, held, game_scripts=("cor1c_con",)):
        base = {"gMapModes": [{"key": "mode_con", "subst": "con"}, {"key": "mode_ctf", "subst": "ctf"}],
                "gMapEras": [{"key": "era_c", "subst": "c"}]}
        lists = zero_mod2.ADDON_LISTS
        listing = {"calls": {"calls": listing.get("calls", [])}, "error": listing.get("error"),
                   "before": {name: [self.STOCK, {**self.STOCK, "mapluafile": "dag1%s_%s"}] for name in lists},
                   "lists": {name: listing["after"] for name in lists}}
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder, "Data", "_LVL_PC")
            root.mkdir(parents=True)
            (root / "mission.lvl").write_bytes(b"missions")
            add_on = zero_addon.AddOn("qqx", Path(folder), root, Path(folder, "addme.script"))
            with mock.patch.object(zero_mod2, "read_addon_listing", return_value=listing), \
                    mock.patch("zero_scripts2.script_index", return_value={name: b"" for name in held}):
                return zero_mod2.addon_missions(add_on, base, set(game_scripts))

    def test_a_changed_entry_offers_only_what_the_add_on_put_in_it(self):
        after = [{**self.STOCK, "era_x": 1, "mode_con_x": 1, "mode_ctf_c": 1,
                  "change": {"era_x": {"name": "An invented legion"}}},
                 {**self.STOCK, "mapluafile": "dag1%s_%s"}]
        rows, problems = self.missions({"after": after}, ["cor1c_con", "cor1c_ctf", "cor1x_con", "dag1c_con"])
        self.assertEqual([(r["script"], r["map"]) for r in rows], [("cor1c_ctf", "cor1"), ("cor1x_con", "cor1")])
        self.assertEqual(rows[1]["eraName"], "An invented legion")
        self.assertTrue(all(row["extends"] for row in rows))
        self.assertEqual(problems, [])

    def test_an_added_entry_keeps_its_missions_and_a_missing_one_is_named(self):
        # An entry of its own for a stock map, whose first mission takes the name of one of the game's.
        after = [self.STOCK, {**self.STOCK, "mapluafile": "dag1%s_%s"}, {**self.STOCK, "era_x": 1, "mode_con_x": 1}]
        listing = {"after": after, "error": "stopped"}
        rows, problems = self.missions(listing, ["cor1c_con"])
        self.assertEqual([r["script"] for r in rows], ["cor1c_con"])
        self.assertEqual(len(problems), 2)
        self.assertIn("stopped early", problems[0])
        self.assertIn("cor1x_con", problems[1])
        self.assertEqual(self.missions({"after": after}, ["cor1x_con"])[0][0]["script"], "cor1x_con")

    def test_only_declared_missions_are_offered(self):
        after = [{**self.STOCK, "mode_con_x": 1, "mode_ctf_x": 1, "era_x": 1}, {**self.STOCK, "mapluafile": "dag1%s_%s"}]
        calls = [{"name": "AddDownloadableContent", "args": ["COR", "COR1x_con", 4]}]
        rows, _ = self.missions({"after": after, "calls": calls}, ["cor1x_con", "cor1x_ctf"])
        self.assertEqual([r["script"] for r in rows], ["cor1x_con"])

    def test_a_declared_mission_needs_no_entry_of_the_add_ons(self):
        after = [self.STOCK, {**self.STOCK, "mapluafile": "dag1%s_%s"}]
        names = ["cor1c_con", "dag1g_c", "qqq1c_con", "cor1c_absent"]
        calls = [{"name": "AddDownloadableContent", "args": ["COR", name, 4]} for name in names]
        # Its own version of a battle the game lists, and one of a mode only a patched shell lists.
        rows, problems = self.missions({"after": after, "calls": calls}, [*names[:3], "dag1c_con"])
        self.assertEqual([(r["script"], r["map"], r["era"], r["mode"]) for r in rows],
                         [("cor1c_con", "cor1", "cw", "con"), ("dag1g_c", "dag1", "gcw", "c")])
        self.assertTrue(all(row["extends"] for row in rows))
        self.assertEqual(problems, [])
        # What it only carries stays the game's.
        self.assertEqual(self.missions({"after": after}, names)[0], [])


    def test_a_map_split_from_the_games_is_named_for_the_add_on_that_extends_it(self):
        def suffix(**row):
            return zero_mod2._own_map_suffix("x", [((row, None, None, None), [])])

        # Two mods extending one map keep a map each. A battle of an entry of its own keeps the plain name.
        self.assertEqual([suffix(addOn="abc", extends=True), suffix(addOn="abc"), suffix()], ["xabc", "x", "x"])
        self.assertRegex(suffix(addOn="an add-on", extends=True), "^x[0-9a-f]{8}$")


class AddonPathAndManifestTests(unittest.TestCase):
    def test_normalize_addon_path_and_mission_assets_with_renamed_world_and_relative_paths(self):
        norm, addon = zero_addon.normalize_addon_path(r"..\..\addon\QQ2\data\_lvl_pc\SIDE\tur.lvl")
        self.assertEqual(norm, "dc:SIDE/tur.lvl")
        self.assertEqual(addon, "qq2")
        manifest = {
            "calls": [
                {"name": "ReadDataFile", "args": [r"SPA\spa_sky.lvl", "sky_orb"]},
                {"name": "ReadDataFile", "args": [r"..\..\addon\QQ2\data\_lvl_pc\SIDE\tur.lvl", "tur_a"]},
                {"name": "ReadDataFile", "args": [r"dc:QQ2\base_world.lvl", "qq2_conquest"]},
                {"name": "ReadDataFile", "args": [r"..\..\addon\QQ2\data\_lvl_pc\sound\qq2.lvl;qq2cw"]},
            ]
        }
        # Preparation picks the renamed world in the mod's world plan first.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "QQ2").mkdir()
            (root / "QQ2/base_world.lvl").touch()
            rows = [({"map": "qq2", "script": "qq2c_con", "addOn": "qq2"}, manifest, root, root / "mission.lvl")]
            plans, _, _ = zero_mod2.world_plans(rows, root)
            with mock.patch.object(zero_addon, "mod_worlds", return_value=plans):
                assets = zero_mission2.mission_assets(manifest, "qq2")
        self.assertEqual(assets["sky"], "sky_orb")
        self.assertEqual(assets["sides"], {"tur": ["tur_a"]})
        self.assertEqual(assets["layers"], ["qq2_conquest"])
        self.assertEqual(assets["sound"], ["qq2cw"])

    def test_sanitize_addon_manifest_scopes_sides_and_drops_missing_optionals(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stock_lvl = root / "stock"
            (stock_lvl / "side").mkdir(parents=True)
            (stock_lvl / "side" / "cis.lvl").write_bytes(b"ucfb\x00\x00\x00\x00")
            addon_root = root / "addon_qq1" / "data" / "_lvl_pc"
            (addon_root / "SIDE").mkdir(parents=True)
            (addon_root / "SIDE" / "rep.lvl").write_bytes(b"ucfb\x00\x00\x00\x00")
            (addon_root / "QQ1").mkdir(parents=True)
            (addon_root / "QQ1" / "qq1.lvl").write_bytes(b"ucfb\x00\x00\x00\x00")
            add_on = zero_addon.AddOn("qq1", addon_root.parents[1], addon_root, addon_root.parents[1] / "addme.script")
            manifest = {
                "script": "qq1c_con",
                "calls": [
                    {"name": "ReadDataFile", "args": [r"SIDE\rep.lvl", "rep_a"]},
                    {"name": "ReadDataFile", "args": [r"dc:SIDE\rep.lvl", "rep_b"]},
                    {"name": "ReadDataFile", "args": [r"dc:SIDE\cis.lvl", "cis_a"]},
                    {"name": "ReadDataFile", "args": [r"dc:SIDE\missing.lvl", "x"]},
                    {"name": "ReadDataFile", "args": [r"dc:aux\missing.lvl", "y"]},
                    {"name": "ReadDataFile", "args": [r"dc:QQ1\qq1.lvl", "layer1"]},
                ],
            }
            problems = []
            cleaned = zero_mod2._sanitize_addon_manifest(
                manifest, add_on, stock_lvl, {"rep": "qq1__rep"}, problems
            )
            paths = [c["args"][0] for c in cleaned["calls"]]
            self.assertEqual(
                paths,
                [
                    "dc:SIDE/qq1__rep.lvl",
                    "dc:SIDE/qq1__rep.lvl",
                    "SIDE/cis.lvl",
                    r"dc:QQ1\qq1.lvl",
                ],
            )
            self.assertEqual(len(problems), 2)


class InterfaceAddonTests(unittest.TestCase):
    def test_interface_scripts_config_and_hud_archive_discovery(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            gd = root / "GameData"
            lvl_pc = gd / "data" / "_lvl_pc"
            lvl_pc.mkdir(parents=True)
            ui = gd / "addon" / "CustomUI"
            (ui / "HUD").mkdir(parents=True)
            (ui / "_LVL_PREMUNGE").mkdir(parents=True)
            (ui / "scripts").mkdir(parents=True)
            empty_ucfb = b"ucfb" + struct.pack("<I", 0)
            (ui / "HUD" / "hud_16x09.lvl").write_bytes(empty_ucfb)
            (ui / "HUD" / "hud_04x03.lvl").write_bytes(empty_ucfb)
            (ui / "_LVL_PREMUNGE" / "NoAwardWeapons.lvl").write_bytes(empty_ucfb)
            (ui / "_LVL_PREMUNGE" / "TatMusicFix.lvl").write_bytes(empty_ucfb)
            (ui / "scripts" / "ingame_controller.lvl").write_bytes(empty_ucfb)
            with mock.patch.dict(os.environ, {}, clear=False):
                os.environ.pop("BFE_INTERFACE_ADDON_DIR", None)
                os.environ.pop("BFE_MOD_REPLACES", None)
                os.environ.pop("BFE_MOD_ADDONS", None)
                self.assertEqual(zero_hud2.companion_hud_archive(lvl_pc).name, "hud_16x09.lvl")
            out = root / "out"
            cfg = zero_mod_replace.write_interface_scripts_config(ui, out)
            self.assertEqual(cfg["defaults"], {})
            spec = {"options": [
                {"id": "ai-heroes", "default": "off"},
                {"id": "hero-voice-over", "default": "off"},
                {"id": "custom-map-color", "default": "on"},
                {"id": "award-effects", "default": "on"},
                {"id": "award-weapons", "default": "off"},
                {"id": "hud-layout", "default": "16x9"},
            ]}
            cfg = zero_mod_replace.write_interface_scripts_config(ui, out, spec)
            self.assertEqual(cfg["defaults"], {
                "aiHero": False, "heroVo": False, "customColor": True,
                "awardEffects": True, "awardWeapons": False,
            })
            self.assertTrue(cfg["hasNoAwardWeapons"])
            self.assertTrue(cfg["hasTatMusicFix"])
            self.assertEqual(cfg["hudVariants"], ["hud_04x03", "hud_16x09"])
            self.assertEqual(cfg["activeHud"], "hud_16x09")
            self.assertTrue((out / "common" / "interface_scripts.json").is_file())

    def test_find_interface_addon_stays_inside_mod_source_and_matches_by_content(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            empty_ucfb = b"ucfb" + struct.pack("<I", 0)
            # Player's game folder has an unrelated interface add-on on disk.
            game_gd = root / "SteamGame" / "GameData"
            game_lvl_pc = game_gd / "data" / "_lvl_pc"
            game_lvl_pc.mkdir(parents=True)
            (game_lvl_pc / "ingame.lvl").write_bytes(empty_ucfb)
            game_ui = game_gd / "addon" / "ExternalPack"
            (game_ui / "HUD").mkdir(parents=True)
            (game_ui / "HUD" / "hud_16x09.lvl").write_bytes(empty_ucfb)

            # Unrelated mod under mods/blaster-sfx/source must never pick up the game folder's add-on.
            sfx_file = root / "mods" / "blaster-sfx" / "source" / "data" / "_lvl_pc" / "sound" / "cw.lvl"
            sfx_file.parent.mkdir(parents=True)
            sfx_file.write_bytes(empty_ucfb)
            with mock.patch.dict(os.environ, {"BFE_MOD_REPLACES": "active"}, clear=False):
                os.environ.pop("BFE_INTERFACE_ADDON_DIR", None)
                self.assertIsNone(zero_mod_replace.find_interface_addon_dir({"sound/cw.lvl": sfx_file}))
                self.assertIsNone(zero_hud2.interface_addon_dir(game_lvl_pc))

            # Interface mod using an arbitrary folder name inside its own source/ is found by content.
            mod_source = root / "mods" / "ui-pack" / "source"
            mod_ingame = mod_source / "data" / "_lvl_pc" / "ingame.lvl"
            mod_ingame.parent.mkdir(parents=True)
            mod_ingame.write_bytes(empty_ucfb)
            # Map add-on beside it must not be mistaken for an interface add-on.
            map_addon = mod_source / "addon" / "AAA-map"
            (map_addon / "data" / "_lvl_pc").mkdir(parents=True)
            (map_addon / "addme.script").write_bytes(empty_ucfb)
            # Arbitrary folder name carrying HUD + controller script + localization.
            custom_ui = mod_source / "addon" / "StarHud"
            (custom_ui / "HUD").mkdir(parents=True)
            (custom_ui / "scripts").mkdir(parents=True)
            (custom_ui / "HUD" / "wide_hud.lvl").write_bytes(empty_ucfb)
            (custom_ui / "scripts" / "ingame_controller.lvl").write_bytes(empty_ucfb)
            (custom_ui / "localize_main.lvl").write_bytes(empty_ucfb)

            with mock.patch.dict(os.environ, {}, clear=False):
                os.environ.pop("BFE_INTERFACE_ADDON_DIR", None)
                found = zero_mod_replace.find_interface_addon_dir({"ingame.lvl": mod_ingame})
                self.assertEqual(found, custom_ui.resolve())

            from zero_family import SWBF2, profile
            virt_root, _ = zero_mod_replace.build_virtual_game(
                game_lvl_pc, {"ingame.lvl": mod_ingame}, profile(SWBF2), root / "scratch",
                interface_addon=found,
            )
            self.assertTrue((virt_root / "GameData" / "addon" / "StarHud" / "HUD" / "wide_hud.lvl").is_file())
            extras = zero_mod_replace.extra_string_archives({"ingame.lvl": mod_ingame}, interface_addon=found)
            self.assertEqual(extras, [("addon/starhud/localize_main.lvl", custom_ui.resolve() / "localize_main.lvl")])
            with mock.patch.dict(os.environ, {"BFE_INTERFACE_ADDON_DIR": str(found)}, clear=False):
                self.assertEqual(zero_hud2.companion_hud_archive(game_lvl_pc).name, "wide_hud.lvl")


class ModAssetToleranceTests(unittest.TestCase):
    def test_missing_blade_texture_skips_visible_saber_and_keeps_bladeless_edge(self):
        from zero_saber import bladeless_edges, saber_hilts
        from xform import IDENTITY
        rigs = {"blade_hilt": {"names": ["hp_fire"], "model": [IDENTITY]}}
        body = {"names": ["hp_weapons"], "parents": [""], "local": [IDENTITY]}
        weapon = {
            "class": "sample_vibro_blade",
            "base": "melee",
            "properties": [
                ("GeometryName", "blade_hilt"),
                ("FirePointName", "hp_fire"),
                ("LightSaberLength", "1.1"),
                ("LightSaberWidth", "0.08"),
                ("LightSaberTexture", "placeholder_absent_tex"),
            ],
        }
        self.assertEqual(saber_hilts(weapon, body, None, rigs, rigs, {}), [])
        edges = bladeless_edges(weapon, body, None, rigs, {})
        self.assertEqual(len(edges), 1)
        self.assertEqual(edges[0]["length"], 1.1)
        self.assertEqual(edges[0]["width"], 0.08)
        self.assertNotIn("texture", edges[0])

    def test_border_props_keep_their_transformed_soldier_collision(self):
        from extract_swbf2 import _build_geometry_and_collision, _empty_bounds

        classes = {"hedge": {"base": "prop", "props": [("GeometryName", "screen")]}}
        meshes = {"screen": [([(0, 0, 0), (2, 0, 0), (2, 4, 0)], [[0, 1, 2]], 0x11)]}
        border = [("hedge", [0, 0, 1, 0, 1, 0, -1, 0, 0, 12, 1, -4])]
        bounds = _empty_bounds()
        _, _, polys, _, _ = _build_geometry_and_collision(
            [], classes, {}, {}, {}, meshes, {}, bounds, set(), border)
        self.assertEqual(list(polys["pos"]), [12, 1, -4, 12, 1, -2, 12, 5, -2])
        self.assertEqual(list(polys["masks"]), [0x11])
        self.assertEqual(bounds, [[12, 1, -4], [12, 5, -2]])

    def test_charged_bolt_preserves_each_impact_explosion(self):
        import zero_weapons

        archive = {
            b"wpnc": {"gun": {"base": "cannon", "props": [("MaxPressedTime", "2"), ("OrdnanceName", "shot")]}},
            b"ordc": {"shot": {"base": "bolt", "props": [
                ("Damage", "10"), ("ExplosionName", "low"), ("NextCharge", "0.7"),
                ("MaxDamage", "30"), ("ExplosionImpact", "high")]}},
            b"expc": {name: {"base": "explosion", "props": [("Damage", damage)]}
                      for name, damage in [("low", "5"), ("high", "12")]},
        }
        with mock.patch.object(zero_weapons, "classes", lambda data, tag: data[tag]):
            self.assertNotIn("chargeLevels", zero_weapons.weapon_chain([archive], "gun")["ordnance"])
            bolt = zero_weapons.weapon_chain([archive], "gun", turret=True)["ordnance"]
        self.assertEqual([(v["at"], v["Damage"], v["ExplosionImpact"]["Damage"])
                          for v in bolt.get("chargeLevels", [])], [(0, 10, 5), (0.7, 30, 12)])

    def test_pinched_collision_polygon_splits_into_valid_triangles(self):
        from zero_world import triangulate_polygon
        pts = [
            (0.0, 0.0, 0.0),
            (2.0, 0.0, 0.0),
            (2.0, 0.0, 2.0),
            (0.0, 0.0, 2.0),
            (0.5, 0.0, 0.5),
            (1.5, 0.0, 0.5),
        ]
        # Repeats vertex 0 to join two coplanar loops.
        pinched = [0, 1, 2, 3, 0, 4, 5]
        tris = triangulate_polygon(pts, pinched)
        self.assertEqual(len(tris), 3)
        for a, b, c in tris:
            self.assertEqual(len({a, b, c}), 3)

    def test_a_face_the_ear_clip_takes_keeps_the_triangles_it_always_had(self):
        # The game's own faces, degenerate ones included, keep their triangles
        # (their collision is in the online fingerprint): only a face the ear
        # clip refuses is split and cleaned.
        from zero_world import triangulate_polygon
        line = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0), (3.0, 0.0, 0.0)]
        self.assertEqual(triangulate_polygon(line, [0, 1, 2, 3]), [(0, 1, 2), (0, 2, 3)])
        square = [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (2.0, 0.0, 2.0), (0.0, 0.0, 2.0)]
        self.assertEqual(triangulate_polygon(square, [0, 1, 1, 2, 3]), [(0, 1, 1), (0, 1, 2), (0, 2, 3)])

    def test_oversized_death_region_excluded_from_wire_bounds(self):
        from extract_swbf2 import _update_region_bounds

        bounds = [[float("inf")] * 3, [float("-inf")] * 3]
        ident = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]
        # A normal gameplay region contributes to wire bounds.
        _update_region_bounds(
            bounds,
            {"name": "arena_zone", "type": "box", "matrix": ident, "size": [100.0, 20.0, 100.0]},
        )
        # An oversized kill-plane box (> 2048m) is excluded so wireBounds stays valid.
        _update_region_bounds(
            bounds,
            {"name": "death_region", "type": "box", "matrix": ident, "size": [90000.0, 10.0, 90000.0]},
        )
        self.assertEqual(bounds[0], [-100.0, -20.0, -100.0])
        self.assertEqual(bounds[1], [100.0, 20.0, 100.0])


class LostBankTests(unittest.TestCase):
    """A mod's soldier that names an animation bank nothing its missions read holds (extract_swbf2)."""

    def test_only_a_bank_nobody_holds_is_left_out(self):
        import extract_swbf2
        props = [("AnimationName", "gone"), ("MaxHealth", "1"), ("AnimationName", "Own"), ("AnimationName", "human")]
        with tempfile.TemporaryDirectory() as folder:
            index = Path(folder, "common", "anim_banks.json")
            with mock.patch.object(extract_swbf2, "PUBLIC", Path(folder)), \
                    mock.patch.dict("os.environ", {"BFE_BASE_CONTENT": folder}):
                self.assertIsNone(extract_swbf2.common_bank_names())
                index.parent.mkdir()
                index.write_text(json.dumps({"banks": {"human_0": {}, "human_12": {}}}), encoding="utf-8")
                loaded = extract_swbf2.common_bank_names() | {"own"}
        self.assertEqual(extract_swbf2.without_lost_banks(props, loaded), props[1:])

    def test_a_soldier_only_another_archive_describes_is_not_loaded(self):
        from extract_swbf2 import lent_without_body
        hero = {"name": "Hero", "engineBase": "soldier", "props": []}
        body = {"names": ["hp_weapons"], "parents": [""], "local": [None]}
        self.assertTrue(lent_without_body(hero, set(), None, None))
        self.assertTrue(lent_without_body(hero, set(), {"names": ["head"], "parents": [""], "local": [None]}, None))
        self.assertFalse(lent_without_body(hero, {"hero"}, None, None))
        self.assertFalse(lent_without_body(hero, set(), body, None))


if __name__ == "__main__":
    unittest.main()
