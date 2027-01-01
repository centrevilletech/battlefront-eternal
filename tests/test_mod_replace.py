"""Replacement mod preparation helpers (tools/zero_mod_replace.py, zero_mod2.py,
zero_mod1.py): virtual GameData overlay without mutating the game, extra Locl
string archive merging, SHA-aware manifest delta pruning, sound bank impact
detection, and overlay inventory receipts. Nothing retail: all archives,
manifests and textures are invented here."""

import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_addon  # noqa: E402
import zero_family  # noqa: E402
import zero_mod1  # noqa: E402
import zero_mod2  # noqa: E402
import zero_mod_replace  # noqa: E402
from zero_hash import fnv1a  # noqa: E402


def touch(path, data=b"x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def write_json(path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, indent=1, sort_keys=True), encoding="utf-8")
    return path


def chunk(tag, body):
    pad = b"\0" * (-len(body) % 4)
    return tag + struct.pack("<I", len(body)) + body + pad


def make_locl_archive(tables):
    """Build a minimal ucfb archive containing one Locl chunk per (language, {key: text})."""
    parts = []
    for lang, entries in tables:
        name_body = lang.encode("ascii") + b"\0"
        body = bytearray()
        for key, text in entries.items():
            encoded = text.encode("utf-16-le") + b"\0\0"
            size = 6 + len(encoded)
            body += struct.pack("<IH", fnv1a(key), size) + encoded
        parts.append(chunk(b"Locl", chunk(b"NAME", name_body) + chunk(b"BODY", bytes(body))))
    return chunk(b"ucfb", b"".join(parts))


class VirtualGameOverlay(unittest.TestCase):
    def test_swbf2_virtual_game_replaces_case_insensitively_and_skips_menu_only_targets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game/GameData/data/_lvl_pc"
            touch(root / "game/GameData/BattlefrontII.exe", b"exe")
            touch(game / "SIDE/qrk.lvl", b"stock-army")
            touch(game / "load/bay1.lvl", b"stock-load")
            touch(game / "ingame.lvl", b"stock-ingame")
            touch(game / "shell.lvl", b"stock-shell")

            mod_side = touch(root / "mod/qrk.lvl", b"mod-army")
            mod_ingame = touch(root / "mod/ingame.lvl", b"mod-ingame")
            mod_shell = touch(root / "mod/shell.lvl", b"mod-shell")
            mod_movie = touch(root / "mod/pre-movie.mvs", b"mod-movie")

            replaces_file = write_json(root / "replaces.json", {
                "side/qrk.lvl": str(mod_side),
                "ingame.lvl": str(mod_ingame),
                "shell.lvl": str(mod_shell),
                "movies/pre-movie.mvs": str(mod_movie),
            })
            with mock.patch.dict(os.environ, {zero_addon.MOD_REPLACES: str(replaces_file)}):
                self.assertTrue(zero_addon.is_mod_run())
                loaded = zero_mod_replace.load_replaces()

            prof = zero_family.profile(zero_family.SWBF2)
            virt_root, virt_lvl = zero_mod_replace.build_virtual_game(game, loaded, prof, root / "scratch")
            self.assertEqual((virt_lvl / "SIDE/qrk.lvl").read_bytes(), b"mod-army")
            # Entry names, not exists(): a case-insensitive file system answers "side" for "SIDE".
            self.assertNotIn("side", [entry.name for entry in virt_lvl.iterdir()],
                             "matched existing SIDE folder without duplicating")
            self.assertEqual((virt_lvl / "ingame.lvl").read_bytes(), b"mod-ingame")
            self.assertEqual((virt_lvl / "load/bay1.lvl").read_bytes(), b"stock-load")
            self.assertEqual((virt_lvl / "shell.lvl").read_bytes(), b"mod-shell", "2005 shell.lvl is overlaid for extended mission lists")
            self.assertFalse((virt_lvl / "movies/pre-movie.mvs").exists())
            self.assertTrue((virt_root / "GameData/BattlefrontII.exe").exists())
            # Retail game stays completely untouched.
            self.assertEqual((game / "SIDE/qrk.lvl").read_bytes(), b"stock-army")

    def test_swbf1_virtual_game_maps_bare_common_and_shell_to_active_language(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game/GameData/Data/_LVL_PC"
            touch(game / "Common/ENG/common.lvl", b"stock-common")
            touch(game / "Shell/ENG/shell.lvl", b"stock-shell")
            touch(game / "SIDE/qrk.lvl", b"stock-side")
            mod_common = touch(root / "mod/common.lvl", b"mod-common")
            mod_shell = touch(root / "mod/shell.lvl", b"mod-shell")

            prof = zero_family.profile(zero_family.SWBF1)
            _, virt_lvl = zero_mod_replace.build_virtual_game(
                game,
                {"common.lvl": mod_common, "shell.lvl": mod_shell},
                prof,
                root / "scratch",
            )
            self.assertEqual((virt_lvl / "Common/ENG/common.lvl").read_bytes(), b"mod-common")
            self.assertEqual((virt_lvl / "Shell/ENG/shell.lvl").read_bytes(), b"mod-shell")
            self.assertEqual((game / "Common/ENG/common.lvl").read_bytes(), b"stock-common")


class ExtraStringsAndPruning(unittest.TestCase):
    def test_vehicle_names_stay_with_the_owning_side(self):
        from zero_spawn_screen import unit_name
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "game"
            key = "entity.arm.scout"
            touch(game / "core.lvl", make_locl_archive([("english", {key: "Scout"})]))
            addons = []
            for owner, title in [("red", "Runner"), ("blue", "Rover"), ("blank", " ")]:
                folder = Path(tmp) / owner
                touch(folder / "core.lvl", make_locl_archive([("english", {key: title})]))
                addons.append(zero_addon.AddOn(owner, folder, folder, None))
            with mock.patch.object(zero_addon, "add_ons", return_value=addons):
                for owner, title in [("red", "Runner"), ("blue", "Rover"), ("blank", "Scout"), ("", "Scout")]:
                    with mock.patch.dict(os.environ, {"BFE_MOD_SIDE_OWNER": owner}):
                        names = {}
                        common = zero_addon.localization(game, "english", first=True, side_strings=names)
                        self.assertEqual(unit_name({**common, **names}, "arm_scout"), title)
                        self.assertEqual(unit_name(common, "arm_scout"), "Scout")

    def test_a_replaced_core_archive_leaves_the_games_maps_prepared_in_the_menus(self):
        def entry(name, ready, gcw="qq1a"):
            return {"id": "qq1", "name": name, "extracted": ready, "eras": {
                "cw": {"mission": "qq1r", "extracted": ready}, "gcw": {"mission": gcw, "extracted": ready}}}

        with tempfile.TemporaryDirectory() as tmp:
            base, mod = Path(tmp) / "base", Path(tmp) / "mod"
            write_json(base / "common/shell/shell.json", {"maps": [entry("QUARRY", True)]})
            catalog = mod / "common/shell/shell.json"
            # The mod's own folder holds none of the game's maps, so its catalog calls them unprepared.
            write_json(catalog, {"maps": [entry("QUARRY", False)]})
            zero_mod_replace._prune_shell_json(mod, base)
            self.assertFalse(catalog.exists(), "nothing of the catalog is the mod's")
            write_json(catalog, {"maps": [entry("NEW NAME", False, gcw="qq1x")]})
            zero_mod_replace._prune_shell_json(mod, base)
            changed = json.loads(catalog.read_bytes())["maps"][0]
            self.assertEqual((changed["name"], changed["extracted"], changed["eras"]["cw"]["extracted"]), ("NEW NAME", True, True))
            self.assertFalse(changed["eras"]["gcw"]["extracted"], "a mission of the mod's own is not the library's")

    def test_only_an_empty_bfii_root_script_slot_can_skip_the_download_warning(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            slot = "user_script_7.lvl"
            files = {slot: b"", "side/user_script_7.lvl": b"", "user_script_x.lvl": b"",
                     "user_script_8.lvl": chunk(b"ucfb", b"data")[:-1], "user_script_9.lvl": b"<html></html>"}
            replaces = {name: touch(root / name, data) for name, data in files.items()}
            bad = zero_mod_replace.bad_archives(replaces, root, zero_family.SWBF2)
            self.assertEqual(set(bad), set(files) - {slot})
            self.assertEqual(set(zero_mod_replace.bad_archives(replaces, root, zero_family.SWBF1)), set(files))

    def test_a_mods_archive_that_is_not_whole_is_named_in_plain_words(self):
        with tempfile.TemporaryDirectory() as tmp:
            whole = chunk(b"ucfb", b"abcdefgh")
            files = {"side/ok.lvl": whole, "side/cut.lvl": whole[:-3], "side/empty.lvl": b"", "side/page.lvl": b"<html></html>",
                     "sound/common.bnk": b"not checked"}
            replaces = {target: touch(Path(tmp) / target, data) for target, data in files.items()}
            bad = zero_mod_replace.bad_archives(replaces, Path(tmp), zero_family.SWBF1)
            self.assertEqual(sorted(bad), ["side/cut.lvl", "side/empty.lvl", "side/page.lvl"])
            self.assertEqual(bad["side/cut.lvl"], "The mod's file side/cut.lvl is cut short. Download the mod again and add it again.")
            self.assertIn("is empty", bad["side/empty.lvl"])
            self.assertEqual(zero_mod_replace.step_error("side:page", bad, "no units"),
                             bad["side/page.lvl"] + " (no units)")
            first = next(iter(bad.values()))
            self.assertEqual(zero_mod_replace.step_error("effects:map", bad, "no archive"), first + " (no archive)")
            self.assertEqual(zero_mod_replace.step_error("effects:map", {}, "no archive"), "no archive")

    def test_the_runs_copy_of_the_game_is_not_the_mods_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            touch(Path(tmp) / "sides/qrk/units.json", b"{}")
            touch(Path(tmp) / "replace-ab12/virtual-game/GameData/Data/_LVL_PC/core.lvl", b"stock")
            self.assertEqual(zero_mod_replace.overlay_inventory(Path(tmp))[0], ["sides/qrk/units.json"])

    def test_companion_tiers_keep_separate_pages_and_authored_role_metrics(self):
        import zero_mod_options
        from test_class_art2 import bitmap
        from ktx2 import decode_png

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for tier, width in (("default", 9), ("2k", 12), ("4k", 14)):
                fonts = []
                for i, role in enumerate(("tiny", "small_rema", "medium_rema", "large_rema")):
                    glyph = struct.pack("<H6B4f", 233, 0, width + i, 0, 1, 0, 1, 0, 1, 0, 1)
                    fonts.append(chunk(b"font", chunk(b"NAME", f"gamefont_{role}\0".encode())
                                       + chunk(b"HEAD", struct.pack("<HBBB", 1, 1, 17, 13))
                                       + chunk(b"FTEX", bitmap("ink", bytes((0, 0, width, 255))))
                                       + chunk(b"FBOD", glyph)))
                touch(root / f"Fonts/arialblack_{tier}.lvl", chunk(b"ucfb", b"".join(fonts)))
            zero_mod_options.write_hud_fonts(root, root / "out")
            common = root / "out/common"
            for tier, width in (("default", 9), ("2k", 12), ("4k", 14)):
                result = json.loads((common / f"hud/fonts/{tier}.json").read_bytes())
                self.assertEqual(result["fonts"]["gamefont_medium"]["glyphs"][0][:3], [233, 0, width + 2])
                self.assertEqual(decode_png((common / result["textures"]["ink"]).read_bytes())[2][0], width)
            self.assertFalse((common / "common.json").exists())

    def test_addon_core_can_add_names_without_replacing_translations_or_pc_prompts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = root / "base"
            locales = ("english", "french", "german", "italian", "spanish", "uk_english")
            languages = {lang: f"core/{lang}.json" for lang in locales}
            write_json(base / "common/hud/presentation.json", {"languages": languages})
            for lang, rel in languages.items():
                strings = {f"{fnv1a('offer'):08x}": f"{lang} %s [F1] [F2]",
                           f"{fnv1a('lift'):08x}": f"{lang} [ESPACE]",
                           f"{fnv1a('common.back'):08x}": lang}
                write_json(base / "common/hud" / rel, strings)
                if lang == "english":
                    write_json(base / "common/common.json", {"language": lang, "strings": strings})
            patch = touch(root / "patch.lvl", make_locl_archive(
                [(lang, {"common.back": f"patched {lang}"}) for lang in locales]))
            addon = touch(root / "core.lvl", make_locl_archive([
                (lang, {"offer": "%s", "lift": " ", "common.back": "Back",
                        "mapname.name.bay": f"Baie {lang}"}) for lang in locales]))
            dlc = touch(root / "dlc.lvl", make_locl_archive([
                (lang, {"mapname.name.bay": "Other", "mapname.name.hill": "Hill"}) for lang in locales]))
            for pub, archives in [(root / "one", [("addon", addon)]),
                                  (root / "both", [("addon", addon), ("dlc", dlc)])]:
                zero_mod_replace.merge_extra_strings({"patch.lvl": patch}, pub, base, zero_family.SWBF2,
                                                     extra_archives=archives, full_merge=True,
                                                     title_aliases={"bay2": "bay"})
                hud = pub / "common/hud"
                for lang, rel in json.loads((hud / "presentation.json").read_bytes())["languages"].items():
                    table = json.loads((hud / rel).read_bytes())
                    self.assertEqual(table[f"{fnv1a('offer'):08x}"], f"{lang} %s [F1] [F2]")
                    self.assertEqual(table[f"{fnv1a('lift'):08x}"], f"{lang} [ESPACE]")
                    self.assertEqual(table[f"{fnv1a('common.back'):08x}"], f"patched {lang}")
                    self.assertEqual(table[f"{fnv1a('mapname.name.bay'):08x}"], f"Baie {lang}")
                    self.assertEqual(table[f"{fnv1a('mapname.name.bay2'):08x}"], f"Baie {lang}")
                    if lang == "english":
                        self.assertEqual(json.loads((pub / "common/common.json").read_bytes())["strings"], table)

    def test_english_only_patch_does_not_rewrite_another_active_language(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            common = root / "out/common/common.json"
            original = {"language": "french", "strings": {f"{fnv1a('common.back'):08x}": "Retour"}}
            write_json(common, original)
            patch = touch(root / "patch.lvl", make_locl_archive([("english", {"common.back": "Go back"})]))
            zero_mod_replace.merge_extra_strings({"patch.lvl": patch}, root / "out", root / "base", zero_family.SWBF2)
            self.assertEqual(json.loads(common.read_bytes()), original)

    def test_extra_locl_archive_merges_into_common_and_hud_languages(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base, pub = root / "base", root / "pub"
            h_existing = f"{fnv1a('common.existing'):08x}"
            h_added = f"{fnv1a('mod.extra.label'):08x}"
            write_json(base / "common/common.json", {
                "family": "swbf2",
                "language": "english",
                "strings": {h_existing: "Original"},
            })
            write_json(base / "common/hud/core/oldhash/english.json", {h_existing: "Original"})
            write_json(base / "common/hud/presentation.json", {
                "languages": {"english": "core/oldhash/english.json"},
                "textures": {},
            })
            archive = touch(
                root / "mod/custom_strings.lvl",
                make_locl_archive([
                    ("english", {"mod.extra.label": "Extra English", "common.existing": "Updated"}),
                    ("french", {"mod.extra.label": "Extra French"}),
                ]),
            )

            used = zero_mod_replace.merge_extra_strings(
                {"custom_strings.lvl": archive}, pub, base, zero_family.SWBF2
            )
            self.assertEqual(used, ["custom_strings.lvl"])

            common = json.loads((pub / "common/common.json").read_bytes())
            self.assertEqual(common["strings"][h_added], "Extra English")
            self.assertEqual(common["strings"][h_existing], "Updated")

            pres = json.loads((pub / "common/hud/presentation.json").read_bytes())
            self.assertIn("english", pres["languages"])
            self.assertIn("french", pres["languages"])
            eng_table = json.loads((pub / "common/hud" / pres["languages"]["english"]).read_bytes())
            self.assertEqual(eng_table, {h_existing: "Updated", h_added: "Extra English"})
            fre_table = json.loads((pub / "common/hud" / pres["languages"]["french"]).read_bytes())
            self.assertEqual(fre_table, {h_added: "Extra French"})

    def test_prune_manifest_deltas_drops_sha_identical_hud_and_load_art_and_keeps_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base, pub = root / "base", root / "pub"

            # Base library manifests & files.
            write_json(base / "audio/index.json", {"maps": {"bay1": "bay1cw", "bay2": "bay2cw"}, "missions": {"bay1c_con": "bay1cw"}})
            write_json(base / "firstperson/manifest.json", {
                "animsData": "anims.bin",
                "banks": {"fp_base": {"offset": 0}},
                "rigs": {"rig_a": {"mesh": "a"}, "rig_b": {"mesh": "b"}},
                "classes": {"qrk_rifle": {"rig": "rig_a"}},
                "thirdPersonOnly": {},
                "textures": {"arm_a": "textures/arm_a.png"},
            })
            touch(base / "common/hud/ingame/oldsha/same.png", b"same-hud-png")
            touch(base / "common/hud/ingame/oldsha/changed.png", b"old-hud-png")
            write_json(base / "common/hud/presentation.json", {
                "trees": {"1playerhud": "ingame/oldsha/1playerhud.json"},
                "textures": {"same": "ingame/oldsha/same.png", "changed": "ingame/oldsha/changed.png"},
                "meshes": {"m_same": "same", "m_changed": "changed"},
                "bounds": {"same": [0, 0, 1, 1]},
                "languages": {},
            })
            touch(base / "common/hud/ingame/oldsha/1playerhud.json", b'{"file":"1playerhud"}')

            touch(base / "common/shell/load/bay1/oldsha/pic1.png", b"same-load")
            touch(base / "common/shell/load/bay2/oldsha/pic2.png", b"old-load-2")
            write_json(base / "common/shell/load2.json", {
                "display": {"fallbackPicture": "load/bay1/oldsha/pic1.png", "tipsBox": {"texture": "load/bay1/oldsha/pic1.png"},
                            "progressBar": {"ledTexture": "load/bay1/oldsha/pic1.png"}},
                "maps": {
                    "bay1": {"nameKey": "mapname.name.bay1", "pictures": ["load/bay1/oldsha/pic1.png"]},
                    "bay2": {"nameKey": "mapname.name.bay2", "pictures": ["load/bay2/oldsha/pic2.png"]},
                },
                "language": "english",
                "languages": {"english": {"tips": {"t": [{"key": "t.1", "text": "old"}]}, "titles": {"bay1": "Bay 1"}, "label": "Loading"}},
            })
            write_json(base / "common/common.json", {
                "family": "swbf2", "language": "english",
                "strings": {"11111111": "same", "22222222": "old"},
                "textures": {"t1": "textures/t1.png"},
                "animSkeletons": ["skel_a"],
            })

            # Prepared mod outputs (under new archive SHAs, mostly identical except targeted changes).
            write_json(pub / "audio/index.json", {"maps": {"bay1": "bay1cw", "bay2": "bay2cw"}, "missions": {"bay1c_con": "bay1cw"}})
            write_json(pub / "firstperson/manifest.json", {
                "animsData": "anims.bin",
                "banks": {"fp_base": {"offset": 0}},
                "rigs": {"rig_a": {"mesh": "a"}, "rig_b": {"mesh": "b-mod"}},
                "classes": {"qrk_rifle": {"rig": "rig_b"}},
                "thirdPersonOnly": {},
                "textures": {"arm_a": "textures/arm_a.png", "arm_b": "textures/arm_b.png"},
            })
            touch(pub / "firstperson/textures/arm_b.png", b"new-arm")

            touch(pub / "common/hud/ingame/newsha/same.png", b"same-hud-png")
            touch(pub / "common/hud/ingame/newsha/changed.png", b"new-hud-png")
            touch(pub / "common/hud/ingame/newsha/added.png", b"added-hud-png")
            touch(pub / "common/hud/ingame/newsha/1playerhud.json", b'{"file":"1playerhud"}')
            write_json(pub / "common/hud/presentation.json", {
                "trees": {"1playerhud": "ingame/newsha/1playerhud.json"},
                "textures": {
                    "same": "ingame/newsha/same.png",
                    "changed": "ingame/newsha/changed.png",
                    "added": "ingame/newsha/added.png",
                },
                "meshes": {"m_same": "same", "m_changed": "changed", "m_added": "added"},
                "bounds": {"same": [0, 0, 1, 1], "added": [0, 0, 2, 2]},
                "languages": {},
            })

            touch(pub / "common/shell/load/bay1/newsha/pic1.png", b"same-load")
            touch(pub / "common/shell/load/bay2/newsha/pic2.png", b"mod-load-2")
            write_json(pub / "common/shell/load2.json", {
                "display": {"fallbackPicture": "load/bay1/newsha/pic1.png", "tipsBox": {"texture": "load/bay1/newsha/pic1.png"},
                            "progressBar": {"ledTexture": "load/bay1/newsha/pic1.png"}},
                "maps": {
                    "bay1": {"nameKey": "mapname.name.bay1", "pictures": ["load/bay1/newsha/pic1.png"]},
                    "bay2": {"nameKey": "mapname.name.bay2", "pictures": ["load/bay2/newsha/pic2.png"]},
                },
                "language": "english",
                "languages": {"english": {"tips": {"t": [{"key": "t.1", "text": "old"}]}, "titles": {"bay1": "Bay 1", "bay2": "Bay Two"}, "label": "Loading"}},
            })
            write_json(pub / "common/common.json", {
                "family": "swbf2", "language": "english",
                "strings": {"11111111": "same", "22222222": "new"},
                "textures": {"t1": "textures/t1.png"},
                "animSkeletons": ["skel_a", "skel_b"],
            })

            zero_mod_replace.prune_manifest_deltas(pub, base, zero_family.SWBF2)

            self.assertFalse((pub / "audio/index.json").exists(), "unchanged audio index is removed")

            fp = json.loads((pub / "firstperson/manifest.json").read_bytes())
            self.assertNotIn("banks", fp, "unchanged banks dropped when anims.bin is absent")
            self.assertEqual(fp["rigs"], {"rig_b": {"mesh": "b-mod"}})
            self.assertEqual(fp["classes"], {"qrk_rifle": {"rig": "rig_b"}})
            self.assertEqual(fp["textures"], {"arm_b": "textures/arm_b.png"})

            pres = json.loads((pub / "common/hud/presentation.json").read_bytes())
            self.assertNotIn("trees", pres, "byte-identical tree dropped despite new archive SHA")
            self.assertFalse((pub / "common/hud/ingame/newsha/same.png").exists())
            self.assertEqual(sorted(pres["textures"]), ["added", "changed"])
            self.assertEqual(pres["meshes"], {"m_added": "added", "m_changed": "changed"})
            self.assertEqual(pres["bounds"], {"added": [0, 0, 2, 2]})

            load2 = json.loads((pub / "common/shell/load2.json").read_bytes())
            self.assertNotIn("display", load2, "byte-identical display dropped despite new archive SHA")
            self.assertEqual(list(load2["maps"]), ["bay2"])
            self.assertFalse((pub / "common/shell/load/bay1/newsha/pic1.png").exists())
            self.assertTrue((pub / "common/shell/load/bay2/newsha/pic2.png").is_file())
            self.assertEqual(load2["languages"], {"english": {"titles": {"bay2": "Bay Two"}}})

            common = json.loads((pub / "common/common.json").read_bytes())
            self.assertEqual(common, {"animSkeletons": ["skel_b"], "strings": {"22222222": "new"}})


class ClassificationAndInventory(unittest.TestCase):
    def test_only_the_active_companions_hud_and_fonts_count_as_interface_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "Companion"
            targets = {
                "arialblack_2k.lvl": root / "Fonts/arialblack_2k.lvl",
                "hud/hud_16x09.lvl": root / "HUD/hud_16x09.lvl",
                "tatmusicfix.lvl": root / "_LVL_PREMUNGE/TatMusicFix.lvl",
                "hud/hud1.lvl": Path(tmp) / "Other/HUD/hud1.lvl",
                "arialblack_default.lvl": Path(tmp) / "Other/Fonts/arialblack_default.lvl",
            }
            for path in targets.values():
                touch(path, b"")
            plan = zero_mod2.classify_replaces(targets, root)
            self.assertTrue(plan["hud"] and plan["tat_music_fix"])
            self.assertEqual(plan["worlds"], ["hud1"])
            self.assertEqual(plan["interface_files"], ["arialblack_2k.lvl", "hud/hud_16x09.lvl", "tatmusicfix.lvl"])
            notes = zero_mod_replace.no_effect_notes(targets, zero_family.SWBF2, handled_targets=plan["interface_files"])
            self.assertEqual(len(notes), 1)
            self.assertIn("arialblack_default.lvl", notes[0])

    def test_swbf2_and_swbf1_replacement_planning_and_inventory(self):
        plan2 = zero_mod2.classify_replaces({
            "side/qrk.lvl": Path("qrk.lvl"),
            "bay/bay1.lvl": Path("bay1.lvl"),
            "load/bay1.lvl": Path("load_bay1.lvl"),
            "ingame.lvl": Path("ingame.lvl"),
            "sound/cw.lvl": Path("cw.lvl"),
            "extra_strings.lvl": Path("extra_strings.lvl"),
        })
        self.assertEqual(plan2["sides"], ["qrk"])
        self.assertEqual(plan2["worlds"], ["bay1"])
        self.assertTrue(plan2["common"] and plan2["hud"] and plan2["loading"] and plan2["firstperson"] and plan2["sound"])
        self.assertEqual(plan2["extra_strings"], ["extra_strings.lvl"])

        plan1 = zero_mod1.classify_replaces({
            "side/qrk.lvl": Path("qrk.lvl"),
            "common/eng/common.lvl": Path("common.lvl"),
            "shell/eng/shell.lvl": Path("shell.lvl"),
            "sound/shell.lvl": Path("shell_snd.lvl"),
            "bay/bay1.lvl": Path("bay1.lvl"),
        })
        self.assertEqual(plan1["sides"], ["qrk"])
        shared = zero_mod1.classify_replaces({"fpm/com/scope.lvl": Path("scope.lvl")})
        self.assertEqual(shared["sides"], ["all", "cis", "imp", "rep"])
        self.assertEqual(plan1["worlds"], ["bay1"])
        self.assertTrue(plan1["common"] and plan1["shell_common"] and plan1["shell_catalog"] and plan1["shell_audio"])

        notes = zero_mod_replace.no_effect_notes(
            {"shell.lvl": Path("a"), "custom_gc_10.lvl": Path("d"), "movies/intro.mvs": Path("b"), "v1.3patch_strings.lvl": Path("c")},
            zero_family.SWBF2,
            contributed_strings=["v1.3patch_strings.lvl"],
        )
        self.assertEqual(len(notes), 2)
        self.assertTrue(any("custom_gc_10.lvl" in n for n in notes))
        self.assertTrue(any("movies/intro.mvs" in n for n in notes))
        self.assertEqual(zero_mod2.clean_unit_name("all_inf_bothan\x00 "), "all_inf_bothan")
        self.assertEqual(zero_mod2.clean_unit_name("\x00"), "")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base, pub = root / "base", root / "pub"
            write_json(base / "audio/index.json", {
                "maps": {"bay1": "bay1cw", "bay2": "bay2gcw"},
                "missions": {"bay1c_con": "bay1cw", "bay2g_con": "bay2gcw"},
            })
            self.assertEqual(
                zero_mod_replace.sound_affected_maps({"sound/bay.lvl": Path("x")}, base, {fnv1a("bay1cw")}),
                ["bay1"],
            )
            self.assertEqual(
                zero_mod_replace.sound_affected_maps({"sound/common.bnk": Path("x")}, base, set()),
                ["bay1", "bay2"],
            )

            # Only one of the indexed maps belongs to the virtual game.
            with mock.patch.object(zero_mod1.zero_addon, "map_archive", side_effect=lambda m, game: game / m):
                touch(root / "bay1")
                self.assertEqual(zero_mod1.replacement_audio_maps(["bay1", "bay2"], root, {}, set()), ["bay1"])
                self.assertEqual(zero_mod1.replacement_audio_maps(["bay1"], root, {}, {"bay1"}), [])

            touch(pub / ".prepare-mod.json", b"{}")
            touch(pub / "sides/qrk/units.json", b"{}")
            touch(pub / "audio/bay1cw/sound.json", b"{}")
            touch(pub / "audio/streams/cw_music.bin", b"data")
            files, banks = zero_mod_replace.overlay_inventory(pub)
            self.assertEqual(files, ["audio/bay1cw/sound.json", "audio/streams/cw_music.bin", "sides/qrk/units.json"])
            self.assertEqual(banks, ["bay1cw"])


def make_script_archive(script_name, bytecode=b"\x1bLua\x50\x00dummy"):
    """Build a minimal ucfb archive holding one `scr_` chunk with Lua 5.0 bytecode."""
    scr = chunk(
        b"scr_",
        chunk(b"NAME", script_name.encode("ascii") + b"\0")
        + chunk(b"INFO", b"\x00\x00\x00\x00")
        + chunk(b"BODY", bytecode),
    )
    return chunk(b"ucfb", scr)


class UserScriptSlots(unittest.TestCase):
    def test_effective_user_script_slot_10_is_kept_while_empty_stub_is_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game/GameData/data/_lvl_pc"
            touch(game / "common.lvl", b"stock-common")

            active_10 = touch(root / "mod/user_script_10.lvl", make_script_archive("user_script_10"))
            empty_7 = touch(root / "mod/user_script_7.lvl", b"")
            empty_10 = touch(root / "mod_empty/user_script_10.lvl", chunk(b"ucfb", b""))

            self.assertTrue(zero_mod_replace.is_user_script_target("user_script_10.lvl"))
            self.assertTrue(zero_mod_replace.user_script_has_effect(active_10))
            self.assertFalse(zero_mod_replace.user_script_has_effect(empty_7))
            self.assertFalse(zero_mod_replace.user_script_has_effect(empty_10))

            replaces = {
                "user_script_10.lvl": active_10,
                "user_script_7.lvl": empty_7,
            }
            prof = zero_family.profile(zero_family.SWBF2)
            _, virt_lvl = zero_mod_replace.build_virtual_game(game, replaces, prof, root / "scratch")
            self.assertTrue((virt_lvl / "user_script_10.lvl").is_file())
            self.assertFalse((virt_lvl / "user_script_7.lvl").exists())

            plan = zero_mod2.classify_replaces(replaces)
            self.assertEqual(plan["user_scripts"], ["user_script_10.lvl"])
            self.assertEqual(plan["extra_strings"], [])

            pub = root / "pub"
            manifest = zero_mod_replace.write_user_scripts(replaces, pub)
            self.assertEqual(
                manifest,
                {"version": 1, "scripts": [{"file": "user_script_10.lvl", "scripts": ["user_script_10"], "slot": 10}]},
            )
            self.assertEqual((pub / "common/user_scripts/user_script_10.lvl").read_bytes(), active_10.read_bytes())

            notes = zero_mod_replace.no_effect_notes(replaces, zero_family.SWBF2)
            self.assertEqual(notes, ["user_script_7.lvl: empty script slot (no effect)."])


if __name__ == "__main__":
    unittest.main()
