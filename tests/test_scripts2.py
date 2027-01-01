"""The fixtures/mission-scripts sources use Lua 5.0.3 with 32-bit floats and sizes.
Rebuild each fixture in that directory with `luac -s -o name.luac name.lua`.
"""

from contextlib import redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
from test_addon_import import chunk, ucfb
from zero_family import read_mission_manifest
from zero_scripts2 import script_chain, script_index


def body(name):
    return (HERE / "fixtures" / "mission-scripts" / (name + ".luac")).read_bytes()


def script(name, data):
    return chunk(b"scr_", chunk(b"NAME", name.encode() + b"\0") + chunk(b"BODY", data))


def archive():
    woven = script("Weft", body("weft"))
    package = chunk(b"lvl_", bytes(8) + ucfb(woven, script("Bobbin", body("bobbin"))))
    return ucfb(script("loomc_spin", body("loom")), package, script("WEFT", body("loom")),
                script("Spare", body("bobbin")))


def recording():
    # A second request for Weft is recorded, but its body (including
    # the nested request for Bobbin) only runs on the first load.
    calls = ["WeFt", "Bobbin", "AbsentThread", "WEFT", "Spare"]
    return {"script": "loomc_spin", "calls": [{"name": "ScriptCB_DoFile", "args": [n]} for n in calls],
            "loaded_scripts": ["loomc_spin", "Weft", "Bobbin", "Weft", "Spare"]}


def write_effect_pack(directory, map_id="loom", mission="loomc_spin"):
    from zero_fx2 import PACK_VERSION
    pack = directory / "maps" / map_id / "effects" / mission / "effects.json"
    pack.parent.mkdir(parents=True, exist_ok=True)
    tables = {k: {} for k in ("effects", "models", "textures", "bindings", "mounts", "links", "rounds", "beams")}
    pack.write_text(json.dumps({"version": PACK_VERSION, **tables, "hdr": None, "bloomFromLevel": True, "attachRepeat": True}))
    return True


def empty_map_art(directory):
    from zero_class_art2 import write_map_art
    write_map_art(directory / "hud", {}, {}, directory)


COMMON_BYTES = b'{"fontCatalogVersion":1}'


def interface_files(lvl_pc, out):
    """In place of the loading screen and battle interface the invented installs have no archives for."""
    from prepare import Ran
    for rel, text in (("common/shell/load2.json", "{}"),
                      ("common/hud/presentation.json", '{"languageTables": 3, "equipmentArt": 4}')):
        (Path(out) / rel).parent.mkdir(parents=True, exist_ok=True)
        (Path(out) / rel).write_text(text)
    return Ran(True, [])


def first_person_files(out):
    root = out / "firstperson"
    root.mkdir()
    (root / "manifest.json").write_text(json.dumps({"version": 2, "animsData": "anims.bin", "rigs": {}, "textures": {}}))
    (root / "anims.bin").write_bytes(b"reed")
    return True


def put_file(root, rel, data):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


class PreparationStepTests(unittest.TestCase):
    def test_each_step_is_sized_by_the_game_files_it_reads(self):
        from zero_mission2 import step_sizes
        with tempfile.TemporaryDirectory() as directory:
            game = Path(directory)
            for rel, size in (("loo/loom2.lvl", 700), ("Side/Reed.lvl", 30), ("sound/loo.lvl", 90),
                              ("core.lvl", 5), ("common.lvl", 6), ("ingame.lvl", 7), ("load/load.lvl", 8),
                              ("load/loo.lvl", 9), ("load/notes.txt", 100)):
                put_file(game, rel, bytes(size))
            calls = [{"name": "ReadDataFile", "args": [path, *names]} for path, names in (
                ("loo\\loom2.lvl", ["loom2_spin"]), ("side\\reed.lvl", ["reed_weaver"]),
                ("sound\\loo.lvl;loom2cw", []), ("side\\absent.lvl", ["nobody"]))]
            other = {"calls": [{"name": "ReadDataFile", "args": ["sound\\loo.lvl;loom2gcw"]}]}
            sizes = step_sizes(game, {"loom2": [{"calls": calls}, other]})
        self.assertEqual(sizes, {"map:loom2": 700, "effects:loom2": 700, "side:reed": 30, "side:absent": 0,
                                 "common": 5 + 6 + 7 + 8 + 9, "audio:loom2cw": 45, "audio:loom2gcw": 45})

    def test_a_missing_loading_screen_archive_fails_the_shared_step_with_its_reason(self):
        from zero_mission2 import write_interface
        with tempfile.TemporaryDirectory() as directory:
            result = write_interface(Path(directory) / "no-install", Path(directory) / "out")
        self.assertFalse(result)
        self.assertIn("loading screen or the battle interface", result.tail[0])


class ScriptChainTests(unittest.TestCase):
    def test_the_menus_music_and_movies_come_before_the_other_optional_steps(self):
        from zero_mission2 import menu_first
        steps = [(key,) for key in ("water:loom", "pieces:rep", "movies:shell", "reticles:hud", "music:shell", "audio:loom")]
        self.assertEqual([key for key, in menu_first(steps)],
                         ["movies:shell", "music:shell", "water:loom", "pieces:rep", "reticles:hud", "audio:loom"])

    def test_order_case_shared_bytes_and_missing_request(self):
        chain = script_chain("loom", recording(), script_index(archive()))
        records = chain.record()["scripts"]
        self.assertEqual([r["name"] for r in records],
                         ["loomc_spin", "WeFt", "Bobbin", "AbsentThread", "WEFT", "Spare"])
        self.assertEqual(chain.manifest["chunks"], ["loomc_spin", "weft", "bobbin", "weft", "spare"])
        self.assertEqual(chain.manifest["entry"], "loomc_spin")
        self.assertEqual((chain.manifest["era"], chain.manifest["mode"]), ("cw", "spin"))
        self.assertEqual(chain.path, "maps/loom/scripts/cw-spin.json")
        self.assertIn("AbsentThread", records[3]["error"])
        self.assertEqual([records[3][key] for key in ("file", "length", "sha256")], [None] * 3)
        # A mod's map split from "loom" keeps the era and mode its missions are named with.
        split = script_chain("loomc", recording(), script_index(archive()), named_for="loom")
        self.assertEqual((split.manifest["map"], split.manifest["era"], split.manifest["mode"]), ("loomc", "cw", "spin"))
        self.assertEqual(split.path, "maps/loomc/scripts/cw-spin.json")
        expected = {name: body(name) for name in ("loom", "weft", "bobbin")}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            chain.write(root)
            self.assertEqual(json.loads((root / chain.path).read_bytes()), chain.manifest)
            self.assertEqual(len(list((root / "scripts").iterdir())), 3)
            for index, fixture in ((0, "loom"), (1, "weft"), (2, "bobbin"), (4, "weft"), (5, "bobbin")):
                row, data = records[index], expected[fixture]
                digest = hashlib.sha256(data).hexdigest()
                self.assertEqual((row["archive"], row["length"], row["sha256"]), ("mission.lvl", len(data), digest))
                self.assertEqual(row["file"], f"scripts/{digest}.luac")
                self.assertEqual((root / row["file"]).read_bytes(), data)

    def test_a_recorded_load_missing_from_the_archive_remains_in_the_record(self):
        chain = script_chain("loom", {"script": "loomc_spin", "loaded_scripts": ["loomc_spin", "Weft"],
                                      "calls": []}, {})
        self.assertEqual(chain.manifest["chunks"], [])
        self.assertEqual([r["name"] for r in chain.record()["scripts"]], ["loomc_spin", "Weft"])
        self.assertTrue(all("error" in row for row in chain.record()["scripts"]))
        with self.assertRaisesRegex(ValueError, "absent from the ordered requests.*bobbin"):
            script_chain("loom", {**recording(), "loaded_scripts": ["loomc_spin", "bobbin", "bobbin", "bobbin"]},
                         script_index(archive()))

    def test_preparation_rejects_missing_entry_missing_manifest_and_reordered_scripts(self):
        from zero_scripts2 import validate_map_scripts
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "mission.lvl"
            source.write_bytes(archive())
            index = script_index(archive())
            chain = script_chain("loom", recording(), index)
            index.pop("loomc_spin")
            broken = script_chain("loom", recording(), index)
            with self.assertRaisesRegex(ValueError, "No script body for 'loomc_spin'"):
                broken.write(root)
            helpers = script_index(archive())
            helpers.pop("weft")
            with self.assertRaisesRegex(ValueError, "ordered loads"):
                script_chain("loom", recording(), helpers).write(root)
            self.assertFalse((root / broken.path).exists())
            put_file(root, "maps/loom/map.json", json.dumps({"missions": {"loomc_spin": chain.record()}}).encode())
            with self.assertRaisesRegex(ValueError, "missing mission manifest"):
                validate_map_scripts(root, "loom", [recording()], source)
            chain.write(root)
            validate_map_scripts(root, "loom", [recording()], source)
            chain.manifest["chunks"].reverse()
            (root / chain.path).write_text(json.dumps(chain.manifest))
            with self.assertRaisesRegex(ValueError, "differ from the recorded chain"):
                validate_map_scripts(root, "loom", [recording()], source)

    def test_the_menus_list_every_mission_with_whether_it_is_prepared_and_plays(self):
        from zero_mission2 import write_menu_missions
        listed = [{"map": m, "era": "cw", "mode": "spin", "script": f"{m}c_spin", "online": m != "reed"}
                  for m in ("loom", "reed", "spool", "warp")]
        with tempfile.TemporaryDirectory() as directory:
            write_menu_missions(directory, listed, lambda map_id: map_id != "spool")
            catalog = json.loads((Path(directory) / "missions.json").read_bytes())
        self.assertEqual(catalog["version"], 2)
        self.assertEqual([(r["id"], r["prepared"], r["plays"], r["online"]) for r in catalog["missions"]],
                         [("swbf2/loom:cw:spin", True, True, True), ("swbf2/reed:cw:spin", True, True, False),
                          ("swbf2/spool:cw:spin", False, False, True), ("swbf2/warp:cw:spin", True, True, True)])

    def test_several_missions_of_a_map_unite_their_layers_units_and_banks(self):
        from zero_mission2 import merged_assets, mission_assets
        def mission(*calls):
            return {"calls": [{"name": "ReadDataFile", "args": list(args)} for args in calls]}
        one = mission(["sound\\fab.lvl", "fab_a"], ["LOO\\loom1.lvl", "loom1_spin"], ["SIDE\\abc.lvl", "abc_one", "abc_two"])
        two = mission(["loo\\loom1.lvl", "loom1_weave", "loom1_spin"], ["side\\abc.lvl", "abc_two", "abc_three"],
                      ["SIDE\\xyz.lvl", "xyz_one"], ["sound\\fab.lvl", "fab_b"])
        self.assertEqual(merged_assets([one], "loom1"), mission_assets(one, "loom1"))
        self.assertEqual(merged_assets([one, two], "loom1"), {
            "layers": ["loom1_spin", "loom1_weave"], "sound": ["fab_a", "fab_b"], "sky": None,
            "sides": {"abc": ["abc_one", "abc_two", "abc_three"], "xyz": ["xyz_one"]}})

    def test_a_mission_list_names_every_listed_mode_of_every_era(self):
        from zero_mission2 import list_missions, prepared_missions
        tables = {
            "gMapModes": [{"key": "mode_spin", "subst": "spin", "showstr": "mode.spin"},
                          {"key": "mode_weave", "subst": "wv", "showstr": "mode.weave", "descstr": "mode.weave.about"},
                          {"key": 7, "subst": "bad"}],
            "gMapEras": [{"key": "era_c", "subst": "c", "showstr": "era.one"}, {"key": "era_g", "subst": "g"},
                         {"key": "era_x", "subst": "x"}],
            "sp_missionselect_listbox_contents": [
                {"mapluafile": "loom%s_%s", "era_c": 1, "era_g": 1, "mode_spin_c": 1, "mode_weave_g": 1, "mode_weave_x": 1},
                {"mapluafile": "SPOOL%s_%s", "era_g": 1, "mode_spin_g": 1, "mode_spin_c": 1},
                {"mapluafile": "nopattern", "era_c": 1, "mode_spin_c": 1}, "not a table"],
            "mp_missionselect_listbox_contents": [{"mapluafile": "loom%s_%s", "mode_weave_g": 1}],
        }
        rows = list_missions(tables)
        self.assertEqual([(r["map"], r["era"], r["mode"], r["script"], r["online"]) for r in rows],
                         [("loom", "cw", "spin", "loomc_spin", False), ("loom", "gcw", "wv", "loomg_wv", True),
                          ("spool", "gcw", "spin", "spoolg_spin", False)])
        self.assertEqual((rows[0]["modeName"], rows[0]["eraName"], rows[1]["modeDescription"], rows[2]["eraName"]),
                         ("mode.spin", "era.one", "mode.weave.about", None))
        with mock.patch("zero_mission2.OPENING_MISSIONS", {"spool": "spoolg_spin"}):
            self.assertEqual(prepared_missions(rows), {"spool": ["spoolg_spin"], "loom": ["loomc_spin", "loomg_wv"]})

    def test_preparation_resumes_and_repairs_changed_bodies_and_records(self):
        from zero_mission2 import PREPARED_VERSION, prepare_opening
        from zero_vehicle2 import write_pack
        with tempfile.TemporaryDirectory() as directory:
            game = Path(directory)
            root = game / "content"
            source = game / "mission.lvl"
            source.write_bytes(archive())
            world = root / "maps/loom/map.json"
            ran = []

            def extract(tool, *args, env=None):
                if tool == "enhance_audio.py" and args[0] == "--plan-streams":
                    return True  # the shared streams' treatments, planned once: not a step
                if tool == "enhance_audio.py":
                    ran.append(("audio", args[0]))
                    enhanced = root / "audio" / "enhanced" / args[0]
                    enhanced.mkdir(parents=True, exist_ok=True)
                    (enhanced / "manifest.json").write_text("{}")
                    return True
                out = Path(env["BFE_CONTENT_DIR"])
                if tool == "zero_fp2.py":
                    return first_person_files(out)
                if tool == "zero_fx2.py":
                    self.assertNotEqual(out, root)
                    return write_effect_pack(out)
                map_file = out / "maps/loom/map.json"
                stage = args[args.index("--only") + 1]
                if stage == "water":
                    # The optional water step after the map: this world has no water kept apart.
                    (out / "water" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "water" / args[0] / "water.json").write_text('{"water":null}')
                    return True
                if stage == "energy":
                    # The optional energy step after the map: this world has no pulsing material.
                    (out / "energy").mkdir(parents=True, exist_ok=True)
                    (out / "energy" / f"{args[0]}.json").write_text('{}')
                    return True
                if stage == "attached":
                    # The optional attached step after the map: this world has no attached set pieces.
                    (out / "attached" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "attached" / args[0] / "props.json").write_text('{"models":{},"instances":[]}')
                    return True
                if stage == "haze":
                    # The optional haze step after the map: this world has no haze.
                    (out / "haze" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "haze" / args[0] / "haze.json").write_text('{"atmosphere":null}')
                    return True
                if stage == "domes":
                    # The optional sky colour step after the map: this world's sky has none.
                    (out / "domes" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "domes" / args[0] / "colors.json").write_text('{"meshes":[]}')
                    return True
                ran.append(stage)
                if stage == "map":
                    chain = script_chain("loom", recording(), script_index(source.read_bytes()))
                    chain.write(out)
                    (map_file.parent / "geom.bin").write_bytes(b"triangles")
                    (out / "audio").mkdir(exist_ok=True)
                    (out / "audio/index.json").write_text('{"maps": {"loom": "fabric"}, "missions": {"loomc_spin": "fabric"}}')
                    bank = out / "audio/fabric"
                    bank.mkdir(exist_ok=True)
                    (bank / "sound.json").write_text('{"streams": [], "samples": {}}')
                    (bank / "bank.bin").touch()
                    vehicle_files = write_pack(map_file.parent, {"classes": {}, "models": {}})
                    empty_map_art(map_file.parent)
                    map_file.write_text(json.dumps({"missions": {"loomc_spin": chain.record()}, **vehicle_files,
                                                 "barriers": [], "hints": [], "layers": {"reed": {"barriers": [], "hints": []}}}))
                elif stage == "common":
                    (out / "common").mkdir(parents=True, exist_ok=True)
                    (out / "common/common.json").write_bytes(COMMON_BYTES)
                return True

            with (mock.patch("zero_mission2.GAME", game), mock.patch("zero_paths.PUBLIC", root),
                  mock.patch("zero_mission2.OPENING_MISSIONS", {"loom": "loomc_spin"}),
                  mock.patch("zero_mission2.listed_missions", return_value=[]),
                  mock.patch("zero_mission2.opening_manifest", return_value=recording()) as recorder,
                  mock.patch("prepare.run_tool", side_effect=extract),
                  mock.patch("prepare.SoundStage._hand_over",
                             lambda stage, sublevel, session: (extract("enhance_audio.py", sublevel), None)),
                  mock.patch("zero_mission2.write_interface", side_effect=interface_files), mock.patch("prepare.maintain_sound"),
                  mock.patch("prepare.emit")):
                def run(**options):
                    ran.clear()
                    args = {"jobs": 1, "core_only": False, "no_enhanced_sound": False, **options}
                    self.assertEqual(prepare_opening(SimpleNamespace(**args)), 0)
                    return list(ran)

                self.assertEqual(run(), ["map", "common"])
                receipt = root / ".prepare-swbf2.json"
                data = json.loads(receipt.read_bytes())
                self.assertEqual([data[k] for k in ("family", "swbf2Version", "complete", "failed", "skipped", "addOns")],
                                 ["swbf2", PREPARED_VERSION, True, [], [], []])
                # The optional water step: its record listed with the shared files, its key done but
                # outside the recorded plan, so a build that does not know it plays the tree.
                self.assertTrue((root / "water/loom/water.json").is_file())
                self.assertIn("water/loom/water.json", [row[0] for row in data["outputs"]["*"]])
                self.assertIn("water:loom", data["done"])
                self.assertNotIn("water:loom", data["plan"])
                old = root / ".prepare.json"
                self.assertFalse(old.exists())
                # The early tools used the released name and omitted skipped.
                # A current released receipt with added 2005 fields is foreign.
                data.pop("skipped")
                data["swbf2Version"] = 3
                old.write_text(json.dumps(data))
                receipt.unlink()
                self.assertEqual(run(), ["map", "common"])
                self.assertFalse(old.exists())
                self.assertEqual(run(), [])
                with (mock.patch("prepare.has_modules", return_value=True), mock.patch("prepare.ffmpeg_ok", return_value=True)):
                    recorder.return_value["calls"].append({"name": "ReadDataFile", "args": ["sound/loom.lvl;fabric"]})
                    self.assertEqual(run(no_enhanced_sound=True), ["map", "common"])
                    self.assertEqual(json.loads(receipt.read_bytes())["extras"], {"enhancedSound": False, "soundSteps": 1})
                    self.assertEqual(run(core_only=True), [])
                    self.assertFalse(json.loads(receipt.read_bytes())["complete"])
                    # The dedicated server uses prepare.py's deferred-extras mode. Exercise the
                    # real parser and receipt writer with this invented map and its sound bank.
                    import prepare
                    import prepare_server
                    self.assertFalse(prepare_server.current(root))
                    state = root / "mods" / "state.json"
                    state.parent.mkdir()
                    state.write_bytes(b"saved choices")
                    prepare_server.check_standalone(root, {prepare_server.SWBF2: game})
                    (game / "side").mkdir()
                    ran.clear()
                    with (mock.patch.dict(os.environ, BFE_FAMILY="swbf2", BFE_DEFER_EXTRAS="1",
                                         BFE_STANDALONE_SERVER_DIR=str(root)),
                          mock.patch.object(sys, "argv", ["prepare.py", "--jobs", "1"]),
                          mock.patch("prepare.GAME", game), mock.patch("prepare.PUBLIC", root),
                          mock.patch("prepare.prewarm_sound") as prewarm,
                          mock.patch("prepare.describe_computer"), mock.patch("prepare.say")):
                        self.assertEqual(prepare.main(), 0)
                        prewarm.assert_not_called()
                    self.assertEqual(ran, [])
                    self.assertTrue(prepare_server.current(root))
                    self.assertFalse(json.loads(receipt.read_bytes())["extras"]["enhancedSound"])
                    self.assertEqual(state.read_bytes(), b"saved choices")
                    state.unlink()
                    state.parent.rmdir()
                    self.assertEqual(run(), [("audio", "fabric")])
                    self.assertEqual(json.loads(receipt.read_bytes())["extras"], {"enhancedSound": True, "soundSteps": 0})
                    self.assertEqual(run(), [])
                    for version in (6, 7, 20):
                        saved = json.loads(receipt.read_bytes())
                        saved["swbf2Version"] = version
                        receipt.write_text(json.dumps(saved))
                        self.assertEqual(run(), ["map", "common"])
                        self.assertEqual(run(), [])
                    saved = json.loads(world.read_bytes())
                    del saved["layers"]["reed"]["hints"]
                    world.write_text(json.dumps(saved))
                    self.assertEqual(run(), ["map"])
                    (root / "audio/enhanced/fabric/manifest.json").unlink()
                    self.assertEqual(run(), [("audio", "fabric")])
                    recorder.return_value["calls"].pop()
                    self.assertEqual(run(), ["map", "common"])
                entry = json.loads(world.read_bytes())["missions"]["loomc_spin"]
                path = root / entry["scripts"][0]["file"]
                path.write_bytes(bytes(path.stat().st_size))
                self.assertEqual(run(), ["map"])
                self.assertEqual(path.read_bytes(), body("loom"))
                (root / entry["scriptManifest"]).unlink()
                self.assertEqual(run(), ["map"])
                world.write_text("{}")
                self.assertEqual(run(), ["map"])
                source.write_bytes(ucfb(script("loomc_spin", body("weft")), archive()))
                self.assertEqual(run(), ["map"])
                self.assertNotEqual(json.loads(world.read_bytes())["missions"]["loomc_spin"]["scripts"][0], entry["scripts"][0])
                self.assertEqual(run(), [])
                recorder.side_effect = RuntimeError("loomc_spin could not load LooseEnd")
                self.assertEqual(prepare_opening(SimpleNamespace(jobs=1)), 1)
                state = json.loads((root / ".prepare-swbf2.json").read_bytes())
                self.assertFalse(state["complete"])
                self.assertEqual(state["failures"], [{"id": "map:loom", "error": str(recorder.side_effect)}])
                old.write_text('{"version":2}')
                self.assertEqual(prepare_opening(SimpleNamespace(jobs=1)), 1)
                self.assertEqual(old.read_text(), '{"version":2}')

    def test_the_receipt_lists_what_each_step_wrote_and_a_resume_rebuilds_what_is_missing(self):
        from zero_mission2 import PREPARED_VERSION, prepare_opening
        from zero_vehicle2 import write_pack
        with tempfile.TemporaryDirectory() as directory:
            game = Path(directory)
            root = game / "content"
            source = game / "mission.lvl"
            source.write_bytes(archive())
            world = root / "maps/loom/map.json"
            ran = []
            optional = []  # the optional packs built again
            writes_record = [True]

            def put(out, rel, data):
                path = out / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)

            def extract(tool, *args, env=None):
                if tool == "enhance_audio.py" and args[0] == "--plan-streams":
                    return True  # the shared streams' treatments, planned once: not a step
                if tool == "enhance_audio.py":
                    ran.append(("audio", args[0]))
                    put(root, f"audio/enhanced/{args[0]}/manifest.json", b"{}")
                    return True
                out = Path(env["BFE_CONTENT_DIR"])
                if tool == "zero_fp2.py":
                    return first_person_files(out)
                if tool == "zero_fx2.py":
                    self.assertNotEqual(out, root)
                    return write_effect_pack(out)
                map_file = out / "maps/loom/map.json"
                stage = args[args.index("--only") + 1]
                if stage in ("attached", "haze", "domes"):
                    optional.append(stage)
                if stage == "water":
                    # The optional water step after the map: this world has no water kept apart.
                    (out / "water" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "water" / args[0] / "water.json").write_text('{"water":null}')
                    return True
                if stage == "energy":
                    # The optional energy step after the map: this world has no pulsing material.
                    (out / "energy").mkdir(parents=True, exist_ok=True)
                    (out / "energy" / f"{args[0]}.json").write_text('{}')
                    return True
                if stage == "attached":
                    # The optional attached step after the map: this world has no attached set pieces.
                    (out / "attached" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "attached" / args[0] / "props.json").write_text('{"models":{},"instances":[]}')
                    return True
                if stage == "haze":
                    # The optional haze step after the map: this world has no haze.
                    (out / "haze" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "haze" / args[0] / "haze.json").write_text('{"atmosphere":null}')
                    return True
                if stage == "domes":
                    # The optional sky colour step after the map: this world's sky has none.
                    (out / "domes" / args[0]).mkdir(parents=True, exist_ok=True)
                    (out / "domes" / args[0] / "colors.json").write_text('{"meshes":[]}')
                    return True
                ran.append(stage)
                if stage == "map":
                    chain = script_chain("loom", recording(), script_index(source.read_bytes()))
                    chain.write(out)
                    vehicle_files = write_pack(map_file.parent, {"classes": {}, "models": {}})
                    empty_map_art(map_file.parent)
                    put(out, "maps/loom/geom.bin", b"invented ground")
                    put(out, "maps/loom/anim_banks.bin", b"")
                    put(out, "audio/index.json", b'{"maps": {"loom": "fabric"}, "missions": {"loomc_spin": "fabric"}}')
                    put(out, "audio/fabric/sound.json", b'{"streams": ["weft"], "samples": {}}')
                    put(out, "audio/fabric/bank.bin", b"")
                    put(out, "audio/streams/weft.json", b'{"segments":{"reed":[0,4,2,8000]}}')
                    put(out, "audio/streams/weft.bin", b"reed")
                    if writes_record[0]:
                        map_file.write_text(json.dumps({"missions": {"loomc_spin": chain.record()}, **vehicle_files,
                                                     "barriers": [], "hints": [],
                                                     "layers": {"reed": {"barriers": [], "hints": []}}}))
                elif stage == "common":
                    put(out, "common/common.json", COMMON_BYTES)
                    put(out, "common/anim_banks.json", b'{"banks":[]}')
                return True

            with (mock.patch("zero_mission2.GAME", game), mock.patch("zero_paths.PUBLIC", root),
                  mock.patch("zero_mission2.OPENING_MISSIONS", {"loom": "loomc_spin"}),
                  mock.patch("zero_mission2.listed_missions", return_value=[]),
                  mock.patch("zero_mission2.opening_manifest", return_value=recording()) as recorder,
                  mock.patch("prepare.run_tool", side_effect=extract),
                  mock.patch("prepare.SoundStage._hand_over",
                             lambda stage, sublevel, session: (extract("enhance_audio.py", sublevel), None)),
                  mock.patch("zero_mission2.write_interface", side_effect=interface_files), mock.patch("prepare.maintain_sound"),
                  mock.patch("prepare.emit"), mock.patch("prepare.has_modules", return_value=True),
                  mock.patch("prepare.ffmpeg_ok", return_value=True),
                  # The computer's own KTX2 encoder would add the textures step (tests/test_textures2.py).
                  mock.patch.dict(os.environ, KTX2_ENCODER="off")):
                recorder.return_value["calls"].append({"name": "ReadDataFile", "args": ["sound/loom.lvl;fabric"]})

                def run(expect=0, **options):
                    ran.clear()
                    args = {"jobs": 1, "core_only": False, "no_enhanced_sound": False, **options}
                    self.assertEqual(prepare_opening(SimpleNamespace(**args)), expect)
                    return list(ran)

                receipt = root / ".prepare-swbf2.json"
                self.assertEqual(run(), ["map", "common", ("audio", "fabric")])
                data = json.loads(receipt.read_bytes())
                self.assertEqual((data["swbf2Version"], data["complete"]), (PREPARED_VERSION, True))
                self.assertEqual(data["plan"], ["effects:loom", "map:loom", "common", "audio:fabric"])
                outputs = data["outputs"]
                self.assertEqual(set(outputs), {"effects:loom", "map:loom", "common", "audio:fabric", "water:loom",
                                                "energy:loom", "attached:loom", "haze:loom", "domes:loom", "movies:shell",
                                                "reticles:hud", "music:shell", "*"})
                listed = {entry[0]: entry[1:] for files in outputs.values() for entry in files}
                self.assertEqual(listed["maps/loom/anim_banks.bin"], [0])
                self.assertEqual(listed["common/common.json"], [len(COMMON_BYTES)])
                self.assertEqual(listed["firstperson/anims.bin"], [4, hashlib.sha256(b"reed").hexdigest()])
                self.assertIn("maps/loom/map.json", [entry[0] for entry in outputs["map:loom"]])
                pack = root / "maps/loom/effects/loomc_spin/effects.json"
                self.assertEqual(outputs["effects:loom"], [[pack.relative_to(root).as_posix(), pack.stat().st_size]])
                # A complete generation 19 library lacks the soldier glows. The
                # stale effect pack alone is refreshed, even at the same size.
                old = json.loads(pack.read_bytes())
                old["version"] = 10
                pack.write_text(json.dumps(old))
                receipt.write_text(json.dumps({**data, "swbf2Version": 19}))
                with mock.patch("zero_mission2.PREPARED_VERSION", 20):
                    self.assertEqual(run(), [])
                    self.assertEqual(json.loads(receipt.read_bytes())["swbf2Version"], 20)
                self.assertGreater(json.loads(pack.read_bytes())["version"], 10)
                # Generation 21 also rebuilds shared resources and the level,
                # keeping the completed audio enhancement and its inventory.
                self.assertEqual(run(), ["map", "common"])
                self.assertEqual(json.loads(receipt.read_bytes())["swbf2Version"], PREPARED_VERSION)
                pack.unlink()
                self.assertEqual(run(), [])
                self.assertTrue(pack.is_file())
                self.assertEqual(json.loads(receipt.read_bytes())["outputs"], outputs)
                self.assertEqual(outputs["audio:fabric"], [])
                bodies = [entry for entry in outputs["*"] if entry[0].startswith("scripts/")]
                self.assertTrue(bodies)
                for rel, size, digest in bodies:
                    self.assertEqual(hashlib.sha256((root / rel).read_bytes()).hexdigest(), digest)
                    self.assertEqual(rel, f"scripts/{digest}.luac")
                self.assertEqual([entry[0] for entry in outputs["*"] if not entry[0].startswith("scripts/")],
                                 ["attached/loom/props.json", "audio/fabric/bank.bin", "audio/fabric/sound.json",
                                  "audio/index.json", "audio/streams/weft.bin", "audio/streams/weft.json",
                                  "domes/loom/colors.json",
                                  "energy/loom.json", "haze/loom/haze.json", "movies/manifest.json",
                                  "music/music.json", "reticles/shapes.json", "water/loom/water.json"])
                self.assertFalse(any(rel.startswith(("audio/enhanced/", ".")) for rel in listed))
                self.assertEqual(run(), [])

                # A cut stream cannot become the new size while a recovery is interrupted.
                stream = root / "audio/streams/weft.bin"
                stream.write_bytes(b"")
                with mock.patch("prepare.run_tool", return_value=False):
                    self.assertEqual(run(expect=1), [])
                saved = json.loads(receipt.read_bytes())
                self.assertFalse(saved["complete"])
                self.assertIn(["audio/streams/weft.bin", 4], saved["previousOutputs"]["*"])
                # The resume keeps the optional packs the stopped run kept (their files are still listed).
                optional.clear()
                self.assertEqual(run(), ["map"])
                self.assertEqual(optional, [])
                self.assertEqual(stream.read_bytes(), b"reed")
                self.assertNotIn("previousOutputs", json.loads(receipt.read_bytes()))

                # A real file left out of a receipt must be regenerated and listed again.
                # Receipt paths are data. Only names enumerated under the content root are opened.
                outside = game / "keep.txt"
                outside.write_bytes(b"outside")
                for replacement in (None, ["../keep.txt", 7], [outside.as_posix(), 7],
                                    ["C:/keep.txt", 7], ["maps/loom/geom.bin", True]):
                    with self.subTest(replacement=replacement):
                        saved = json.loads(receipt.read_bytes())
                        files = saved["outputs"]["map:loom"]
                        files.remove(["maps/loom/geom.bin", len(b"invented ground")])
                        if replacement is not None:
                            files.append(replacement)
                        receipt.write_text(json.dumps(saved))
                        self.assertEqual(run(), ["map"])
                        saved = json.loads(receipt.read_bytes())
                        self.assertEqual(saved["outputs"], outputs)
                        self.assertEqual(outside.read_bytes(), b"outside")

                # An unknown file inside a step survives, but cannot be certified by a rescan.
                extra = root / "maps/loom/additional.bin"
                extra.write_bytes(b"kept")
                self.assertEqual(run(expect=1), ["map"])
                saved = json.loads(receipt.read_bytes())
                self.assertIn("additional.bin", saved["failures"][0]["error"])
                self.assertFalse(saved["complete"])
                self.assertEqual(extra.read_bytes(), b"kept")
                extra.unlink()
                self.assertEqual(run(), ["map"])
                # A helper that forgets a required record cannot reuse the old copy.
                saved = json.loads(receipt.read_bytes())
                del saved["outputs"]["map:loom"]
                receipt.write_text(json.dumps(saved))
                writes_record[0] = False
                self.assertEqual(run(expect=1), ["map"])
                self.assertTrue(world.is_file())
                self.assertFalse(json.loads(receipt.read_bytes())["complete"])
                writes_record[0] = True
                self.assertEqual(run(), ["map"])
                for change in ("missing", "wrong"):
                    saved = json.loads(receipt.read_bytes())
                    row = next(r for r in saved["outputs"]["*"] if len(r) == 3)
                    if change == "missing":
                        row.pop()
                    else:
                        row[2] = "0" * 64
                    receipt.write_text(json.dumps(saved))
                    self.assertEqual(run(), ["map"])
                    self.assertEqual(json.loads(receipt.read_bytes())["outputs"], outputs)

                # A file only the inventory knows of, gone, cut short or emptied: its step runs again.
                (root / "maps/loom/geom.bin").unlink()
                self.assertEqual(run(), ["map"])
                (root / "common/anim_banks.json").write_bytes(b"{")
                self.assertEqual(run(), ["common"])
                (root / "maps/loom/anim_banks.bin").write_bytes(b"x")
                self.assertEqual(run(), ["map"])
                # A shared file gone: the map steps run again.
                (root / "audio/index.json").unlink()
                self.assertEqual(run(), ["map"])
                # An older interface refreshes only the shared preparation step.
                presentation = root / "common/hud/presentation.json"
                for older in ('{"languageTables": 1, "equipmentArt": 4}', '{"languageTables": 3, "equipmentArt": 3}'):
                    presentation.write_text(older)  # Same length as the current inventory entry.
                    self.assertEqual(run(), ["common"])
                    self.assertEqual(json.loads(presentation.read_bytes()), {"languageTables": 3, "equipmentArt": 4})
                # A receipt from before the inventory: every core step runs again, the Enhanced
                # Sound is kept.
                saved = json.loads(receipt.read_bytes())
                del saved["outputs"], saved["plan"]
                receipt.write_text(json.dumps(saved))
                self.assertEqual(run(), ["map", "common"])
                self.assertEqual(json.loads(receipt.read_bytes())["outputs"]["audio:fabric"], [])
                self.assertEqual(run(), [])
                # Left out by choice, the Enhanced Sound is not planned.
                run(no_enhanced_sound=True)
                self.assertEqual(json.loads(receipt.read_bytes())["plan"], ["effects:loom", "map:loom", "common"])
                # A map step that writes no map.json has not finished.
                world.unlink()
                writes_record[0] = False
                self.assertEqual(run(expect=1), ["map"])
                data = json.loads(receipt.read_bytes())
                self.assertFalse(data["complete"])
                self.assertNotIn("map:loom", data["done"])
                self.assertNotIn("map:loom", data["outputs"])
                self.assertEqual(data["failures"][0]["error"], "It finished without writing nonempty required files for map:loom.")
                writes_record[0] = True
                self.assertEqual(run(), ["map"])
                self.assertTrue(json.loads(receipt.read_bytes())["complete"])

    @unittest.skipUnless(os.environ.get("BFE_SCRIPT_TOOL"), "requires the 2005 mission recorder")
    def test_recorded_nested_repeated_and_protected_missing_includes(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "mission.lvl"
            source.write_bytes(archive())
            manifest = read_mission_manifest(source, "loomc_spin")
        index = script_index(archive())
        self.assertEqual(script_chain("loom", manifest, index).manifest,
                         script_chain("loom", recording(), index).manifest)


class Stop(BaseException):
    """The player closed the window: the preparation ends where it is."""


class TwoMapPreparation(unittest.TestCase):
    """Two invented maps with their own sound banks and a shared stream."""

    MAPS = ("loom", "spool")
    pieces_fail = False
    attached_fail = False
    track_attached = False
    private_files = {}

    def manifest(self, map_id, script=None):
        name = f"{map_id}c_spin"
        calls = [{"name": "ScriptCB_DoFile", "args": [n]} for n in ("Weft", "Bobbin")]
        calls.append({"name": "ReadDataFile", "args": [f"sound\\{map_id}.lvl;{map_id}cw"]})
        return {"script": name, "calls": calls, "loaded_scripts": [name, "Weft", "Bobbin"]}

    def listed(self):
        """The game's list of battles, as the mission recorder reads it."""
        return []

    def prepare(self, game, root, *, stop=None, stream_bytes=None, expect=0):
        """One preparation of the two maps into root: the steps' tools it ran, and the step events. stop
        names where the window closes: ("extract", map) half-way through the map's extraction, ("install",
        map) after the map's own products are installed and one of its shared files, ("publish", prefix)
        after the first shared file of an optional pack under prefix is installed. expect is what the run
        returns."""
        from zero_mission2 import prepare_opening
        from zero_vehicle2 import write_pack
        import zero_outputs2
        source = game / "mission.lvl"
        ran, events = [], []
        # What this run's plan said of each step before any step event (None: still to do).
        self.plans = []
        install_shared = zero_outputs2.publish_shared

        def emitted(kind, **fields):
            events.append((kind, fields.get("key"), fields.get("status")))
            if kind == "plan":
                self.plans.append({step["key"]: step.get("status") for step in fields["steps"]})
            if kind == "finished":
                self.finished = fields

        def extract(tool, *args, env=None):
            if tool == "enhance_audio.py" and args[0] == "--plan-streams":
                return True  # the shared streams' treatments, planned once: not a step
            if tool == "enhance_audio.py":
                put_file(root, f"audio/enhanced/{args[0]}/manifest.json", b"{}")
                return True
            out = Path(env["BFE_CONTENT_DIR"])
            self.assertNotEqual(out, root)
            if tool == "zero_fp2.py":
                return first_person_files(out)
            if tool == "zero_fx2.py":
                # One run writes the pack of every mission of the map.
                return all(write_effect_pack(out, args[0], json.loads(Path(p).read_bytes())["script"]) for p in args[1:])
            stage = args[args.index("--only") + 1]
            if stage == "common":
                ran.append("common")
                put_file(out, "common/common.json", COMMON_BYTES)
                return True
            if stage == "water":
                put_file(out, f"water/{args[0]}/water.json", b'{"water":null}')
                return True
            if stage == "energy":
                put_file(out, f"energy/{args[0]}.json", b'{}')
                return True
            if stage == "attached":
                map_id = args[0]
                if self.track_attached:
                    ran.append(f"attached:{map_id}")
                if self.attached_fail:
                    return False
                put_file(out, f"attached/{map_id}/props.bin", b"vertices")
                put_file(out, f"attached/{map_id}/props.json", b'{"instances":[],"models":{}}')
                return True
            if stage == "haze":
                map_id = args[0]
                if self.track_attached:
                    ran.append(f"haze:{map_id}")
                put_file(out, f"haze/{map_id}/textures/fluffy.png", b"png")
                put_file(out, f"haze/{map_id}/haze.json", b'{"atmosphere":{"fogCloud":{"texture":"fluffy"},"dust":null}}')
                return True
            if stage == "domes":
                if self.track_attached:
                    ran.append(f"domes:{args[0]}")
                put_file(out, f"domes/{args[0]}/colors.json", b'{"meshes":[]}')
                return True
            if stage in ("side", "pieces"):
                side = args[args.index("--side") + 1]
                ran.append(f"{stage}:{side}")
                if stage == "side":
                    put_file(out, f"sides/{side}/units.json", b'{"units": {}}')
                    for name, content in self.private_files.get(f"side:{side}", {}).items():
                        put_file(out, f"sides/{side}/{name}", content)
                    return True
                if self.pieces_fail:
                    return False
                self.assertTrue((out / "sides" / side / "units.json").is_file(), "the step reads its side's units")
                put_file(out, f"pieces/{side}/chunks.bin", b"vertices")
                put_file(out, f"pieces/{side}/chunks.json", b'{"models": {}}')
                put_file(out, f"pieces/{side}/pickups.json", b'{"models": []}')
                return True
            map_id = args[0]
            ran.append(map_id)
            manifest = self.manifest(map_id)
            chain = script_chain(map_id, manifest, script_index(source.read_bytes()))
            chain.write(out)
            map_dir = out / "maps" / map_id
            put_file(out, f"maps/{map_id}/geom.bin", f"{map_id} ground".encode())
            for name, content in self.private_files.get(f"map:{map_id}", {}).items():
                put_file(out, f"maps/{map_id}/{name}", content)
            if stop == ("extract", map_id):
                raise Stop()
            vehicle_files = write_pack(map_dir, {"classes": {}, "models": {}})
            empty_map_art(map_dir)
            bank = f"{map_id}cw"
            put_file(out, f"audio/{bank}/sound.json", b'{"streams": ["weft"], "samples": {}}')
            put_file(out, f"audio/{bank}/bank.bin", b"")
            put_file(out, "audio/streams/weft.json", b'{"segments":{"reed":[0,4,2,8000]}}')
            put_file(out, "audio/streams/weft.bin", stream_bytes[map_id] if stream_bytes else b"reed")
            put_file(out, "audio/index.json", json.dumps(
                {"maps": {map_id: bank}, "missions": {manifest["script"]: bank}}).encode())
            (map_dir / "map.json").write_text(json.dumps({
                "missions": {manifest["script"]: chain.record()}, **vehicle_files, "barriers": [], "hints": [],
                "layers": {}}))
            return True

        def install(root_, work, rows, **options):
            if stop and stop[0] == "install" and any(row[0].startswith(f"audio/{stop[1]}cw/") for row in rows):
                first = next(row for row in rows if row[0].startswith("audio/streams/"))
                install_shared(root_, work, [first], **options)
                raise Stop()
            if stop and stop[0] == "publish" and any(row[0].startswith(stop[1]) for row in rows):
                install_shared(root_, work, rows[:1], **options)
                raise Stop()
            return install_shared(root_, work, rows, **options)

        with (mock.patch("zero_mission2.GAME", game), mock.patch("zero_paths.PUBLIC", root),
              mock.patch("zero_mission2.OPENING_MISSIONS", {m: f"{m}c_spin" for m in self.MAPS}),
              mock.patch("zero_mission2.listed_missions", side_effect=self.listed),
              mock.patch("zero_mission2.opening_manifest", side_effect=self.manifest),
              mock.patch("prepare.run_tool", side_effect=extract),
              mock.patch("prepare.SoundStage._hand_over",
                         lambda stage, sublevel, session: (extract("enhance_audio.py", sublevel), None)),
              mock.patch("zero_outputs2.publish_shared", side_effect=install),
              mock.patch("zero_mission2.write_interface", side_effect=interface_files),
              mock.patch("prepare.maintain_sound"), mock.patch("prepare.has_modules", return_value=True),
              mock.patch("prepare.ffmpeg_ok", return_value=True),
              mock.patch("prepare.emit", side_effect=emitted)):
            args = SimpleNamespace(jobs=1, core_only=False, no_enhanced_sound=False)
            if stop:
                with self.assertRaises(Stop):
                    prepare_opening(args)
            else:
                self.assertEqual(prepare_opening(args), expect)
        return ran, events

    def tree(self, root):
        from zero_outputs2 import inventory
        files = {rel: (root / rel).read_bytes() for rows in inventory(root).values() for rel, *_ in rows}
        receipt = json.loads((root / ".prepare-swbf2.json").read_bytes())
        return files, {k: receipt.get(k) for k in ("done", "outputs", "sharedFiles", "complete", "failed", "plan")}


class StopAndResumeTests(TwoMapPreparation):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.game = Path(self.directory.name)
        (self.game / "mission.lvl").write_bytes(ucfb(script("loomc_spin", body("loom")),
                                                     script("spoolc_spin", body("loom")), archive()))
        self.reference = self.game / "reference"
        self.ran, self.events = self.prepare(self.game, self.reference)

    def tearDown(self):
        self.directory.cleanup()

    def resumed(self, stop, *, before=None):
        """Stop a preparation at stop, check what the receipt keeps (before), resume it: the tools the
        resumed run ran, after checking it ends as the uninterrupted one did."""
        root = self.game / "content"
        self.prepare(self.game, root, stop=stop)
        if before:
            before(root, json.loads((root / ".prepare-swbf2.json").read_bytes()))
        ran, _ = self.prepare(self.game, root)
        self.assertEqual(self.tree(root), self.tree(self.reference))
        self.assertEqual([p.name for p in (root / ".locks").iterdir() if p.name.startswith("products-")], [])
        return ran

    def test_each_map_is_reported_done_as_it_ends(self):
        self.assertEqual(self.ran, ["loom", "spool", "common"])
        steps = [(key, status) for kind, key, status in self.events if kind == "step"]
        self.assertLess(steps.index(("map:loom", "done")), steps.index(("map:spool", "start")))
        files, receipt = self.tree(self.reference)
        self.assertTrue(receipt["complete"])
        bodies = [f"scripts/{hashlib.sha256(body(n)).hexdigest()}.luac" for n in ("loom", "weft", "bobbin")]
        self.assertEqual(receipt["sharedFiles"]["map:spool"], sorted([
            *bodies, "audio/spoolcw/bank.bin", "audio/spoolcw/sound.json", "audio/streams/weft.bin",
            "audio/streams/weft.json"]))
        self.assertIn("audio/streams/weft.bin", receipt["sharedFiles"]["map:loom"])
        self.assertEqual(json.loads(files["audio/index.json"]),
                         {"maps": {"loom": "loomcw", "spool": "spoolcw"},
                          "missions": {"loomc_spin": "loomcw", "spoolc_spin": "spoolcw"}})

    def test_the_plan_says_which_steps_an_earlier_run_left_done(self):
        # The preparing screen counts the time of what is left to do from the plan. A run that
        # continues or updates a library must say in the plan itself what is done already: said only
        # step by step afterwards, a 4 minute update read "about 32 min left".
        root = self.game / "planned"
        self.prepare(self.game, root, stop=("extract", "spool"))
        (fresh,) = self.plans
        self.assertEqual((fresh["map:loom"], fresh["map:spool"], fresh["common"]), (None, None, None))
        self.prepare(self.game, root)
        (plan,) = self.plans
        self.assertEqual((plan["map:loom"], plan["map:spool"], plan["common"]), ("done", None, None))
        # A whole library: every step of its core is said done, and the step events still follow.
        _, events = self.prepare(self.game, root)
        (plan,) = self.plans
        self.assertEqual({plan[key] for key in ("map:loom", "map:spool", "common")}, {"done"})
        self.assertLess(events.index(("plan", None, None)), events.index(("step", "map:loom", "done")))

    def test_a_stop_inside_the_first_map_keeps_nothing_of_it(self):
        def before(root, receipt):
            self.assertFalse((root / "maps/loom/geom.bin").exists())
            # The armies and maps start first, the effect packs last (zero_mission2.RUN_ORDER).
            self.assertEqual(receipt["done"], [])
        self.assertEqual(self.resumed(("extract", "loom"), before=before), ["loom", "spool", "common"])

    def test_a_stop_inside_the_second_map_keeps_the_first(self):
        def before(root, receipt):
            self.assertEqual(sorted(receipt["done"]), ["map:loom"])
            self.assertTrue((root / "maps/loom/map.json").is_file())
            self.assertFalse((root / "maps/spool/geom.bin").exists())
            self.assertIn("audio/loomcw/sound.json", [row[0] for row in receipt["outputs"]["*"]])
            self.assertFalse(receipt["complete"])
        self.assertEqual(self.resumed(("extract", "spool"), before=before), ["spool", "common"])

    def test_a_stop_while_a_map_is_installed_redoes_that_map_only(self):
        def before(root, receipt):
            # Its own products are all in place, but the receipt does not list it: it is half-written.
            self.assertTrue((root / "maps/spool/map.json").is_file())
            self.assertNotIn("map:spool", receipt["done"])
            self.assertNotIn("map:spool", receipt["outputs"])
            self.assertIn("map:loom", receipt["done"])
        self.assertEqual(self.resumed(("install", "spool"), before=before), ["spool", "common"])

    def test_a_kept_map_whose_shared_file_changed_is_made_again(self):
        def before(root, receipt):
            (root / "audio/loomcw/sound.json").write_bytes(b'{"streams": [], "samples": {}}')
        self.assertEqual(self.resumed(("extract", "spool"), before=before), ["loom", "spool", "common"])


class RecordingTests(TwoMapPreparation):
    """The missions are recorded several at once; nothing but the time may show it."""

    def test_recorders_respect_cores_and_leave_room_for_the_game(self):
        import zero_memory
        import zero_mission2
        with mock.patch.object(zero_memory, "reserve", return_value=zero_memory.GB):
            for jobs, cores, free_mb, expected in [
                (16, 2, 3000, 2), (16, 4, 6000, 4), (16, 16, 8000, 8),
                (1, 8, 8000, 1), (8, 8, 1100, 1), (8, 8, 512, 1), (8, 8, None, 1),
            ]:
                with self.subTest(jobs=jobs, cores=cores, free=free_mb), mock.patch.object(
                        zero_memory, "available", return_value=free_mb and free_mb * zero_memory.MB):
                    self.assertEqual(zero_mission2.recorder_workers(jobs, cores), expected)

    def test_recordings_keep_the_lists_order_and_its_first_failure(self):
        import threading
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp)
            put_file(game, "mission.lvl", ucfb(script("loomc_spin", body("loom")),
                                                script("spoolc_spin", body("loom")), archive()))
            jobs, later, fail = [1], threading.Event(), []

            def manifest(map_id, script=None):
                if map_id == "spool":
                    later.set()
                elif jobs[0] > 1:
                    self.assertTrue(later.wait(10), "the second recording starts beside the first")
                if fail:
                    raise ValueError(f"{map_id} cannot be recorded")
                return TwoMapPreparation.manifest(self, map_id, script)
            namespace = SimpleNamespace
            with (mock.patch.object(self, "manifest", side_effect=manifest),
                  mock.patch("zero_mission2.recorder_workers", side_effect=lambda jobs: jobs),
                  mock.patch(f"{__name__}.SimpleNamespace", lambda **args: namespace(**{**args, "jobs": jobs[0]}))):
                self.prepare(game, game / "one")
                jobs[0] = 2
                later.clear()
                self.prepare(game, game / "several")
                receipts = [json.loads((game / name / ".prepare-swbf2.json").read_bytes()) for name in ("one", "several")]
                self.assertEqual(list(receipts[0]["missionInputs"].items()), list(receipts[1]["missionInputs"].items()))
                self.assertEqual(receipts[0]["outputs"], receipts[1]["outputs"])
                fail.append(True)
                later.clear()
                self.prepare(game, game / "several", expect=1)
            receipt = json.loads((game / "several/.prepare-swbf2.json").read_bytes())
            self.assertEqual(receipt["failed"], ["map:loom"])
            self.assertIn("loom cannot be recorded", receipt["failures"][0]["error"])


    def test_a_recording_that_cannot_start_ends_those_that_did(self):
        import zero_mission2
        pools = []

        class Pool(zero_mission2.ThreadPoolExecutor):
            def __init__(self, *args):
                super().__init__(*args)
                self.started, self.ended = 0, None
                pools.append(self)

            def submit(self, *args, **options):
                self.started += 1
                if self.started == 2:
                    raise RuntimeError("can't start new thread")
                return super().submit(*args, **options)

            def shutdown(self, *args, **options):
                self.ended = options
                super().shutdown(*args, **options)
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp)
            put_file(game, "mission.lvl", ucfb(script("loomc_spin", body("loom")),
                                                script("spoolc_spin", body("loom")), archive()))
            with mock.patch.object(zero_mission2, "ThreadPoolExecutor", Pool):
                self.prepare(game, game / "content", expect=1)
            receipt = json.loads((game / "content/.prepare-swbf2.json").read_bytes())
        self.assertEqual(pools[0].ended, {"cancel_futures": True})
        self.assertEqual(receipt["failed"], ["map:spool"])


class MapWriterOrderTests(TwoMapPreparation):
    def test_an_update_and_a_fresh_preparation_choose_the_same_bytes_in_opposite_map_orders(self):
        from zero_mission2 import run_order
        import zero_outputs2
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp)
            put_file(game, "mission.lvl", ucfb(script("loomc_spin", body("loom")),
                                                script("spoolc_spin", body("loom")), archive()))
            streams = {"loom": b"warp", "spool": b"shuttle"}
            fresh = game / "fresh"
            with mock.patch("zero_mission2.run_order", side_effect=lambda step: (run_order(step), step[0] == "map:loom")):
                ran, _ = self.prepare(game, fresh, stream_bytes=streams)
            self.assertEqual([key for key in ran if key in self.MAPS], ["spool", "loom"])
            rel = "audio/streams/weft.bin"
            receipt = ".prepare-swbf2.json"
            self.assertEqual((fresh / rel).read_bytes(), streams["spool"])
            for folder, prior, writes in (("kept", b"shuttle", 0), ("changed", b"another", 1)):
                with self.subTest(folder=folder):
                    updated = game / folder
                    with mock.patch("zero_mission2.PREPARED_VERSION", 16):
                        self.prepare(game, updated, stream_bytes=dict.fromkeys(self.MAPS, prior))
                    self.assertEqual(json.loads((updated / receipt).read_bytes())["swbf2Version"], 16)
                    target = updated / rel
                    before = target.stat()
                    with mock.patch.object(zero_outputs2, "replace", wraps=zero_outputs2.replace) as replace:
                        ran, _ = self.prepare(game, updated, stream_bytes=streams)
                    self.assertEqual([key for key in ran if key in self.MAPS], ["loom", "spool"])
                    self.assertEqual(sum(call.args[1] == target for call in replace.call_args_list), writes)
                    backups = (updated / ".locks").glob(f"retired-*/{rel}.bak")
                    self.assertEqual([p.read_bytes() for p in backups], [prior] if writes else [])
                    if not writes:
                        self.assertEqual((target.stat().st_ino, target.stat().st_mtime_ns),
                                         (before.st_ino, before.st_mtime_ns))
                    self.assertEqual(self.tree(updated)[0], self.tree(fresh)[0])
                    self.assertEqual((updated / receipt).read_bytes(), (fresh / receipt).read_bytes())

    def test_a_stopped_update_retries_a_map_with_unpublished_shared_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp)
            put_file(game, "mission.lvl", ucfb(script("loomc_spin", body("loom")),
                                                script("spoolc_spin", body("loom")), archive()))
            updated, fresh = game / "updated", game / "fresh"
            streams = {"loom": b"warp", "spool": b"shuttle"}
            with mock.patch("zero_mission2.PREPARED_VERSION", 16):
                self.prepare(game, updated)
            self.prepare(game, updated, stream_bytes=streams, stop=("extract", "spool"))
            receipt = updated / ".prepare-swbf2.json"
            self.assertNotIn("map:loom", json.loads(receipt.read_bytes())["done"])
            self.assertEqual((updated / "audio/streams/weft.bin").read_bytes(), b"reed")
            ran, _ = self.prepare(game, updated, stream_bytes=streams)
            self.assertEqual([key for key in ran if key in self.MAPS], ["loom", "spool"])
            self.prepare(game, fresh, stream_bytes=streams)
            self.assertEqual(self.tree(updated)[0], self.tree(fresh)[0])
            self.assertEqual(receipt.read_bytes(), (fresh / receipt.name).read_bytes())


class PiecesStepTests(StopAndResumeTests):
    """The optional step that builds the pieces a side's units break into (pieces/<side>/): listed with the
    shared files, never in the recorded plan, kept while its listed files are whole, built again when not, and
    never failing the preparation."""
    # The map stop-and-resume cases are the parent's; they are not run again here.
    test_each_map_is_reported_done_as_it_ends = None
    test_a_stop_inside_the_first_map_keeps_nothing_of_it = None
    test_a_stop_inside_the_second_map_keeps_the_first = None
    test_a_stop_while_a_map_is_installed_redoes_that_map_only = None
    test_a_kept_map_whose_shared_file_changed_is_made_again = None
    with_side = True

    def manifest(self, map_id, script=None):
        manifest = super().manifest(map_id, script)
        if self.with_side:
            manifest["calls"].append({"name": "ReadDataFile", "args": ["SIDE\\weave.lvl", "weave_inf_soldier"]})
        return manifest

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.game = Path(self.directory.name)
        (self.game / "mission.lvl").write_bytes(ucfb(script("loomc_spin", body("loom")),
                                                     script("spoolc_spin", body("loom")), archive()))
        put_file(self.game, "side/weave.lvl", b"")
        self.root = self.game / "content"

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def test_a_stopped_upgrade_retires_only_recorded_files_and_matches_a_clean_library(self):
        import prepare_server
        from zero_mission2 import PREPARED_VERSION

        self.private_files = {"side:weave": {"actors/old.bin": b"actor", "textures/Silk.ktx2": b"silk"},
                              "map:spool": {"textures/obsolete.ktx2": b"brick"}}
        with mock.patch("zero_mission2.PREPARED_VERSION", 20):
            self.prepare(self.game, self.root)
        self.private_files = {"side:weave": {"textures/silk.ktx2": b"silk", "actors/new.bin": b"new"}}
        clean = self.game / "clean"
        self.prepare(self.game, clean)
        self.prepare(self.game, self.root, stop=("extract", "spool"))
        saved = self.receipt()
        self.assertIn("side:weave", saved["done"])
        self.assertNotIn("map:spool", saved["done"])
        old = ["maps/spool/textures/obsolete.ktx2", 5]
        self.assertIn(old, saved["previousOutputs"]["map:spool"])
        # Even a second stop, before planning, must retain that step's last inventory.
        with mock.patch.object(self, "listed", side_effect=ValueError("unreadable list")):
            self.prepare(self.game, self.root, expect=1)
        self.assertIn(old, self.receipt()["previousOutputs"]["map:spool"])
        ran, _ = self.prepare(self.game, self.root)
        self.assertNotIn("side:weave", ran)
        self.assertIn("spool", ran)
        self.assertEqual(self.receipt()["swbf2Version"], PREPARED_VERSION)
        self.assertNotIn("previousOutputs", self.receipt())
        self.assertEqual(self.tree(self.root), self.tree(clean))
        self.assertTrue(prepare_server.current(self.root))
        self.assertEqual(self.prepare(self.game, self.root)[0], [])

    def test_a_rebuilt_map_keeps_a_backup_even_without_a_matching_inventory(self):
        name = "textures/thread.ktx2"
        rel = f"maps/spool/{name}"
        for case in ("interrupted", "truncated", "edited", "generation8", "other-copy"):
            with self.subTest(case=case):
                self.root = self.game / case
                self.private_files = {"map:spool": {name: b"original"}}
                stop = ("install", "spool") if case == "interrupted" else None
                self.prepare(self.game, self.root, stop=stop)
                saved = self.receipt()
                if stop:
                    self.assertNotIn("map:spool", saved["outputs"])
                elif case == "generation8":
                    saved["swbf2Version"] = 8
                    del saved["outputs"], saved["sharedFiles"]
                elif case == "other-copy":
                    other = self.game / "another"
                    other.mkdir()
                    saved["game"] = str(other)
                else:
                    saved["swbf2Version"] = 20
                    (self.root / rel).write_bytes(b"x" if case == "truncated" else b"player edit")
                if not stop:
                    (self.root / ".prepare-swbf2.json").write_text(json.dumps(saved))
                before = (self.root / rel).read_bytes()
                self.private_files = {"map:spool": {name: b"newer"}}
                self.assertIn("spool", self.prepare(self.game, self.root)[0])
                self.assertTrue(self.receipt()["complete"])
                self.assertIn([rel, 5], self.receipt()["outputs"]["map:spool"])
                self.assertEqual((self.root / rel).read_bytes(), b"newer")
                self.assertEqual(self.prepare(self.game, self.root)[0], [])
                backup, = (self.root / ".locks").glob(f"retired-*/{rel}.bak")
                self.assertEqual(backup.read_bytes(), before)

    def check_conflicts(self, files):
        with redirect_stdout(io.StringIO()) as log:
            _, events = self.prepare(self.game, self.root, expect=1)
        saved = self.receipt()
        self.assertFalse(saved["complete"])
        self.assertCountEqual(saved["failed"], set(files.values()))
        self.assertEqual(self.finished["failed"], saved["failed"])
        self.assertEqual(self.finished["failures"], saved["failures"])
        self.assertCountEqual([f["file"] for f in saved["failures"]], files.keys())
        messages = [line.strip() for line in log.getvalue().splitlines()]
        self.assertNotIn("TRY AGAIN", log.getvalue())
        for failure in saved["failures"]:
            rel = failure["file"]
            self.assertEqual(failure["id"], files[rel])
            self.assertEqual(failure["cause"], "conflict")
            self.assertIn(rel, failure["error"])
            self.assertIn("Move", failure["error"])
            self.assertNotIn("TRY AGAIN", failure["error"])
            self.assertEqual(messages.count(rel), 1)
            self.assertEqual((self.root / rel).read_bytes(), b"mine")
        return events

    def test_extra_files_are_reported_together_and_never_become_products(self):
        self.private_files = {"side:weave": {"actors/old.bin": b"actor", "actors/kept.bin": b"old"}}
        self.prepare(self.game, self.root)
        before = self.receipt()["outputs"]["side:weave"]
        self.private_files = {"side:weave": {"actors/new.bin": b"updated", "actors/kept.bin": b"current"}}
        side = self.root / "sides/weave"
        (side / "actors/kept.bin").write_bytes(b"edited")
        files = {f"sides/weave/textures/own{i}.ktx2": "side:weave" for i in range(6)}
        for rel in files:
            put_file(self.root, rel, b"mine")
        for _ in range(2):
            events = self.check_conflicts(files)
            self.assertEqual(events.count(("step", "side:weave", "failed")), 1)
            saved = self.receipt()
            self.assertNotIn("side:weave", saved["outputs"])
            self.assertEqual(saved["previousOutputs"]["side:weave"], before)
            self.assertEqual((side / "actors/old.bin").read_bytes(), b"actor")
            self.assertEqual((side / "actors/kept.bin").read_bytes(), b"edited")
            self.assertFalse((side / "actors/new.bin").exists())
        for rel in files:
            (self.root / rel).rename(self.game / Path(rel).name)
        self.prepare(self.game, self.root)
        self.assertTrue(self.receipt()["complete"])
        self.assertFalse((side / "actors/old.bin").exists())
        self.assertEqual((side / "actors/new.bin").read_bytes(), b"updated")
        self.assertEqual((side / "actors/kept.bin").read_bytes(), b"current")
        backup, = (self.root / ".locks").glob("retired-*/sides/weave/actors/kept.bin.bak")
        self.assertEqual(backup.read_bytes(), b"edited")
        self.assertEqual(self.prepare(self.game, self.root)[0], [])

    def test_shared_conflicts_postpone_cleanup_even_when_all_steps_are_cached(self):
        self.prepare(self.game, self.root)
        obsolete = "audio/earlier.bin"
        put_file(self.root, obsolete, b"old")
        saved = self.receipt()
        saved["outputs"]["*"].append([obsolete, 3])
        (self.root / ".prepare-swbf2.json").write_text(json.dumps(saved))
        extra = "audio/own.bin"
        put_file(self.root, extra, b"mine")
        self.check_conflicts({extra: "*"})
        self.assertEqual((self.root / obsolete).read_bytes(), b"old")
        # This same-size edit still matches the earlier inventory on retry.
        (self.root / obsolete).write_bytes(b"new")
        (self.root / extra).rename(self.game / "own.bin")
        self.assertEqual(self.prepare(self.game, self.root)[0], [])
        self.assertFalse((self.root / obsolete).exists())
        backup, = (self.root / ".locks").glob(f"retired-*/{obsolete}.bak")
        self.assertEqual(backup.read_bytes(), b"new")
        self.assertTrue(self.receipt()["complete"])

    def test_an_unrecorded_shared_stream_survives_a_failed_upgrade_and_retry(self):
        stream = "audio/streams/weft.bin"
        self.prepare(self.game, self.root, stop=("extract", "loom"))
        put_file(self.root, stream, b"mine")
        extra = "sides/weave/own.bin"
        put_file(self.root, extra, b"mine")
        self.check_conflicts({extra: "side:weave"})
        self.assertEqual((self.root / stream).read_bytes(), b"reed")
        (self.root / extra).rename(self.game / "own.bin")
        self.prepare(self.game, self.root)
        backup, = (self.root / ".locks").glob(f"retired-*/{stream}.bak")
        self.assertEqual(backup.read_bytes(), b"mine")
        self.assertFalse(list((self.root / ".locks").glob("retired-*/audio/index.json.bak")))

    def test_an_older_spelling_of_a_shared_stream_is_never_retired_after_install(self):
        with mock.patch("zero_mission2.PREPARED_VERSION", 16):
            self.prepare(self.game, self.root)
        new, old = "audio/streams/weft.bin", "audio/streams/Weft.bin"
        (self.root / new).rename(self.root / old)
        receipt = self.receipt()
        for row in receipt["outputs"]["*"]:
            if row[0] == new:
                row[0] = old
        for files in receipt["sharedFiles"].values():
            if new in files:
                files[files.index(new)] = old
        (self.root / ".prepare-swbf2.json").write_text(json.dumps(receipt))
        self.prepare(self.game, self.root)
        self.assertEqual((self.root / new).read_bytes(), b"reed")
        self.assertIn([new, 4], self.receipt()["outputs"]["*"])
        self.assertEqual(self.prepare(self.game, self.root)[0], [])
        self.assertFalse(list((self.root / ".locks").glob("retired-*/audio/streams/*.bak")))

    def test_a_stop_after_backing_up_a_shared_stream_can_resume(self):
        import zero_outputs2
        with mock.patch("zero_mission2.PREPARED_VERSION", 16):
            self.prepare(self.game, self.root)
        stream = "audio/streams/weft.bin"
        (self.root / stream).write_bytes(b"edit")
        move = zero_outputs2.replace

        def interrupt(source, target):
            move(source, target)
            if source == self.root / stream:
                raise Stop()

        with mock.patch.object(zero_outputs2, "replace", side_effect=interrupt), self.assertRaises(Stop):
            self.prepare(self.game, self.root)
        self.assertFalse((self.root / stream).exists())
        self.prepare(self.game, self.root)
        self.assertEqual((self.root / stream).read_bytes(), b"reed")
        backup, = (self.root / ".locks").glob(f"retired-*/{stream}.bak")
        self.assertEqual(backup.read_bytes(), b"edit")
        self.assertEqual(self.prepare(self.game, self.root)[0], [])

    def test_active_removed_and_shared_conflicts_are_identified_together(self):
        self.prepare(self.game, self.root)
        files = {"sides/weave/own.bin": "side:weave", "sides/earlier/remark.txt": "side:earlier",
                 "audio/extra.bin": "*"}
        for rel in files:
            put_file(self.root, rel, b"mine")
        self.check_conflicts(files)
        for rel in files:
            (self.root / rel).rename(self.game / Path(rel).name)
        self.prepare(self.game, self.root)
        self.assertTrue(self.receipt()["complete"])

    def test_an_unfinished_map_may_still_need_the_unlisted_shared_files(self):
        self.prepare(self.game, self.root, stop=("extract", "loom"))
        # Loom has a candidate stream but must wait for spool's result.
        stream = "audio/streams/weft.bin"
        put_file(self.root, stream, b"edit")
        files = {"maps/spool/notes.txt": "map:spool", "sides/earlier/own.bin": "side:earlier"}
        for rel in files:
            put_file(self.root, rel, b"mine")
        shared = "audio/unlisted.bin"
        put_file(self.root, shared, b"mine")
        self.check_conflicts(files)
        self.assertEqual((self.root / shared).read_bytes(), b"mine")
        self.assertEqual((self.root / stream).read_bytes(), b"edit")
        for rel in files:
            (self.root / rel).rename(self.game / Path(rel).name)
        self.check_conflicts({shared: "*"})
        self.assertEqual((self.root / stream).read_bytes(), b"reed")
        backup, = (self.root / ".locks").glob(f"retired-*/{stream}.bak")
        self.assertEqual(backup.read_bytes(), b"edit")

    def test_a_file_blocking_a_folder_names_the_file_and_the_other_conflicts(self):
        self.prepare(self.game, self.root)
        self.private_files = {"side:weave": {"textures/nested/new.bin": b"new"}}
        files = {"sides/weave/Textures": "side:weave", "sides/weave/own.bin": "side:weave"}
        for rel in files:
            put_file(self.root, rel, b"mine")
        self.check_conflicts(files)
        for rel in files:
            (self.root / rel).rename(self.game / Path(rel).name)
        self.prepare(self.game, self.root)
        self.assertEqual((self.root / "sides/weave/textures/nested/new.bin").read_bytes(), b"new")

    def test_one_shared_blocker_is_listed_once_without_blaming_dependent_sound_steps(self):
        self.prepare(self.game, self.root, stop=("extract", "loom"))
        rel = "audio/streams"
        put_file(self.root, rel, b"mine")
        with redirect_stdout(io.StringIO()) as log:
            self.prepare(self.game, self.root, expect=1)
        self.assertCountEqual([(f["id"], f.get("file")) for f in self.receipt()["failures"]],
                              [("map:loom", rel), ("map:spool", rel)])
        self.assertEqual(log.getvalue().count(rel), 1)
        self.assertEqual((self.root / rel).read_bytes(), b"mine")
        (self.root / rel).rename(self.game / "mine")
        self.prepare(self.game, self.root)
        self.assertTrue(self.receipt()["complete"])

    def test_pieces_are_built_listed_with_the_shared_files_and_kept_out_of_the_plan(self):
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("side:weave", ran)
        self.assertIn("pieces:weave", ran)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertFalse([key for key in receipt["plan"] if key.startswith("pieces:")], "older builds refuse a planned step")
        self.assertIn("pieces:weave", receipt["done"])
        self.assertEqual(receipt["outputs"]["pieces:weave"], [])
        shared = {row[0]: row[1] for row in receipt["outputs"]["*"]}
        self.assertEqual(shared.get("pieces/weave/chunks.json"), len(b'{"models": {}}'))
        self.assertEqual(shared.get("pieces/weave/chunks.bin"), len(b"vertices"))
        self.assertTrue((self.root / "pieces/weave/chunks.json").is_file())

    def test_whole_pieces_are_kept_and_a_damaged_pack_is_built_again(self):
        self.prepare(self.game, self.root)
        ran, _ = self.prepare(self.game, self.root)
        self.assertNotIn("pieces:weave", ran, "listed and whole: kept")
        (self.root / "pieces/weave/chunks.bin").write_bytes(b"cut")
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("pieces:weave", ran, "a file not at its listed size is built again")
        self.assertEqual((self.root / "pieces/weave/chunks.bin").read_bytes(), b"vertices")
        self.assertTrue(self.receipt()["complete"])

    def test_a_pack_built_before_it_held_the_dropped_power_ups_is_built_again_and_nothing_else(self):
        self.prepare(self.game, self.root)
        # A library whose pieces were built by tools that wrote no pickups.json (its receipt lists chunks.json only).
        path = self.root / ".prepare-swbf2.json"
        receipt = self.receipt()
        receipt["outputs"]["*"] = [row for row in receipt["outputs"]["*"] if row[0] != "pieces/weave/pickups.json"]
        path.write_text(json.dumps(receipt))
        (self.root / "pieces/weave/pickups.json").unlink()
        ran, _ = self.prepare(self.game, self.root)
        # No map (named alone) and no army runs again: only the army's pieces.
        self.assertEqual([r for r in ran if ":" not in r or r.startswith(("side:", "pieces:"))], ["pieces:weave"])
        shared = {row[0]: row[1] for row in self.receipt()["outputs"]["*"]}
        self.assertEqual(shared.get("pieces/weave/pickups.json"), len(b'{"models": []}'))
        self.assertTrue(self.receipt()["complete"])

    def test_a_failing_pieces_step_never_fails_the_preparation(self):
        self.pieces_fail = True
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("pieces:weave", ran)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"], "the pieces are optional: the game plays without them")
        self.assertNotIn("pieces:weave", receipt["done"])
        self.assertFalse((self.root / "pieces").exists())

    def test_a_side_no_mission_loads_any_more_leaves_the_done_list(self):
        # The client asks for pieces from the receipt's done sides: a side the listed missions no longer load
        # leaves that list at the next run, so it is not asked for again at every start.
        import prepare_server
        self.prepare(self.game, self.root)
        self.assertIn("side:weave", self.receipt()["done"])
        self.with_side = False
        files = {"sides/weave/notes.txt": "side:weave", "sides/weave/other.txt": "side:weave",
                 "audio/one.bin": "*", "audio/two.bin": "*"}
        for rel in files:
            put_file(self.root, rel, b"mine")
        self.check_conflicts(files)
        units = self.root / "sides/weave/units.json"
        self.assertTrue(units.is_file())
        for rel in files:
            (self.root / rel).rename(self.game / Path(rel).name)
        ran, _ = self.prepare(self.game, self.root)
        self.assertNotIn("pieces:weave", ran)
        done = self.receipt()["done"]
        self.assertNotIn("side:weave", done)
        self.assertNotIn("pieces:weave", done)
        self.assertFalse(units.exists())
        self.assertTrue(prepare_server.current(self.root))


class ReticleStepTests(StopAndResumeTests):
    """The optional step that writes the 2005 aiming reticle's shapes (reticles/shapes.json, which the
    Enhanced reticle is drawn from): listed with the shared files, never in the recorded plan, kept while
    whole, written again when not, never failing the preparation, and added to an existing library by the
    menu's background run with nothing else run again."""
    test_each_map_is_reported_done_as_it_ends = None
    test_a_stop_inside_the_first_map_keeps_nothing_of_it = None
    test_a_stop_inside_the_second_map_keeps_the_first = None
    test_a_stop_while_a_map_is_installed_redoes_that_map_only = None
    test_a_kept_map_whose_shared_file_changed_is_made_again = None
    SHAPES = {"mesh.hud_main_reticule": {"size": [66, 66], "triangles": [[1, 1, 65, 1, 33, 65]]}}

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.game = Path(self.directory.name)
        (self.game / "mission.lvl").write_bytes(ucfb(script("loomc_spin", body("loom")),
                                                     script("spoolc_spin", body("loom")), archive()))
        self.root = self.game / "content"
        self.read = 0
        self.broken = False

    def shapes(self, game):
        """The reticle models of the copy, as zero_reticles2 reads them from its ingame.lvl."""
        self.read += 1
        if self.broken:
            raise ValueError("ingame.lvl: a model's mesh is cut off")
        return self.SHAPES

    def prepare(self, game, root, **kwargs):
        with mock.patch("zero_reticles2.shapes", side_effect=self.shapes):
            return super().prepare(game, root, **kwargs)

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def test_the_shapes_are_listed_with_the_shared_files_kept_out_of_the_plan_and_kept_whole(self):
        self.prepare(self.game, self.root)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertIn("reticles:hud", receipt["done"])
        self.assertFalse([key for key in receipt["plan"] if key.startswith("reticles:")], "older builds refuse a planned step")
        pack = self.root / "reticles/shapes.json"
        self.assertEqual(json.loads(pack.read_bytes()), {"version": 1, "shapes": self.SHAPES})
        shared = {row[0]: row[1] for row in receipt["outputs"]["*"]}
        self.assertEqual(shared.get("reticles/shapes.json"), pack.stat().st_size)
        self.prepare(self.game, self.root)
        self.assertEqual(self.read, 1, "listed and whole: kept")
        pack.write_bytes(pack.read_bytes()[:20])
        self.prepare(self.game, self.root)
        self.assertEqual(self.read, 2, "a cut pack is written again")
        self.assertEqual(json.loads(pack.read_bytes())["shapes"], self.SHAPES)
        self.assertTrue(self.receipt()["complete"])

    def test_a_failing_reticle_step_never_fails_the_preparation(self):
        self.broken = True
        self.prepare(self.game, self.root)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"], "the shapes are optional: the reticle is drawn from its pictures")
        self.assertNotIn("reticles:hud", receipt["done"])
        self.assertFalse((self.root / "reticles").exists())
        self.assertEqual([p.name for p in (self.root / ".locks").iterdir() if p.name.startswith("products-")], [])

    def test_an_existing_library_gains_the_shapes_in_the_background_with_nothing_else_run(self):
        self.broken = True  # a library prepared before the step existed
        self.prepare(self.game, self.root)
        before = self.receipt()
        self.broken = False
        with mock.patch.dict(os.environ, {"BFE_KEEP_COMPLETE": "1"}):
            ran, _ = self.prepare(self.game, self.root)
        self.assertEqual(ran, [], "no core step and no other pack runs again")
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertEqual(receipt["plan"], before["plan"])
        self.assertIn("reticles:hud", receipt["done"])
        self.assertIn("reticles/shapes.json", {row[0] for row in receipt["outputs"]["*"]})


class AttachedStepTests(StopAndResumeTests):
    """The optional step that writes drawing-only attached set pieces (attached/<map>/): listed with the
    shared files, never in the recorded plan, kept while its listed files are whole, built again when not,
    and never failing the preparation."""
    test_each_map_is_reported_done_as_it_ends = None
    test_a_stop_inside_the_first_map_keeps_nothing_of_it = None
    test_a_stop_inside_the_second_map_keeps_the_first = None
    test_a_stop_while_a_map_is_installed_redoes_that_map_only = None
    test_a_kept_map_whose_shared_file_changed_is_made_again = None
    track_attached = True

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.game = Path(self.directory.name)
        (self.game / "mission.lvl").write_bytes(ucfb(script("loomc_spin", body("loom")),
                                                     script("spoolc_spin", body("loom")), archive()))
        self.root = self.game / "content"

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def test_attached_props_are_built_listed_with_shared_files_and_kept_out_of_plan(self):
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("attached:loom", ran)
        self.assertIn("attached:spool", ran)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertFalse([key for key in receipt["plan"] if key.startswith("attached:")],
                         "older builds refuse a planned step")
        self.assertIn("attached:loom", receipt["done"])
        self.assertEqual(receipt["outputs"]["attached:loom"], [])
        shared = {row[0]: row[1] for row in receipt["outputs"]["*"]}
        self.assertEqual(shared.get("attached/loom/props.json"), len(b'{"instances":[],"models":{}}'))
        self.assertEqual(shared.get("attached/loom/props.bin"), len(b"vertices"))
        self.assertTrue((self.root / "attached/loom/props.json").is_file())

    def test_whole_attached_pack_is_kept_and_damaged_pack_is_built_again(self):
        self.prepare(self.game, self.root)
        ran, _ = self.prepare(self.game, self.root)
        self.assertNotIn("attached:loom", ran, "listed and whole: kept")
        (self.root / "attached/loom/props.bin").write_bytes(b"cut")
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("attached:loom", ran, "a file not at its listed size is built again")
        self.assertEqual((self.root / "attached/loom/props.bin").read_bytes(), b"vertices")
        self.assertTrue(self.receipt()["complete"])

    def test_a_failing_attached_step_never_fails_the_preparation(self):
        self.attached_fail = True
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("attached:loom", ran)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"], "attached set pieces are optional: the game plays without them")
        self.assertNotIn("attached:loom", receipt["done"])
        self.assertFalse((self.root / "attached").exists())
        self.assertIn("haze:loom", receipt["done"], "the other optional packs still build")
        self.assertIn("domes:loom", receipt["done"])
        self.assertNotIn("domes:loom", receipt["plan"])

    def test_the_haze_pack_is_listed_with_shared_files_kept_out_of_plan_and_kept_whole(self):
        self.track_attached = True
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("haze:loom", ran)
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertFalse([key for key in receipt["plan"] if key.startswith("haze:")], "older builds refuse a planned step")
        shared = {row[0]: row[1] for row in receipt["outputs"]["*"]}
        self.assertEqual(shared.get("haze/loom/textures/fluffy.png"), 3)
        self.assertIn("haze/loom/haze.json", shared)
        self.assertFalse(any(rel.startswith("maps/") for rel in shared), "the map's own files are not touched")
        ran, _ = self.prepare(self.game, self.root)
        self.assertNotIn("haze:loom", ran, "listed and whole: kept")
        (self.root / "haze/loom/textures/fluffy.png").write_bytes(b"x")
        ran, _ = self.prepare(self.game, self.root)
        self.assertIn("haze:loom", ran, "a file not at its listed size is built again")


class BackgroundRunTests(StopAndResumeTests):
    """The menu's background run of the optional work (BFE_KEEP_COMPLETE=1) on a complete library: whatever
    stops it (a tool it cannot start, an optional step's tool that fails, the run killed while a pack is
    installed), the receipt stays complete, so the game plays from the library meanwhile, and a later run
    does the work."""
    test_each_map_is_reported_done_as_it_ends = None
    test_a_stop_inside_the_first_map_keeps_nothing_of_it = None
    test_a_stop_inside_the_second_map_keeps_the_first = None
    test_a_stop_while_a_map_is_installed_redoes_that_map_only = None
    test_a_kept_map_whose_shared_file_changed_is_made_again = None
    track_attached = True
    listing_error = None
    manifest_error = None

    def listed(self):
        if self.listing_error:
            raise self.listing_error
        return super().listed()

    def manifest(self, map_id, script=None):
        if self.manifest_error:
            raise self.manifest_error
        return super().manifest(map_id, script)

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.game = Path(self.directory.name)
        (self.game / "mission.lvl").write_bytes(ucfb(script("loomc_spin", body("loom")),
                                                     script("spoolc_spin", body("loom")), archive()))
        self.root = self.game / "content"
        # A complete library prepared before the attached set pieces could be built.
        self.attached_fail = True
        self.prepare(self.game, self.root)
        self.attached_fail = False
        self.before = self.receipt()
        self.assertTrue(self.before["complete"])
        self.assertNotIn("attached:loom", self.before["done"])

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def background(self, **kwargs):
        with mock.patch.dict(os.environ, {"BFE_KEEP_COMPLETE": "1"}):
            return self.prepare(self.game, self.root, **kwargs)

    def assert_still_complete(self, receipt):
        self.assertTrue(receipt["complete"], "the game plays from the library meanwhile")
        self.assertEqual(receipt["plan"], self.before["plan"])
        self.assertEqual(receipt["failed"], [])

    def assert_tried_again(self):
        ran, _ = self.background()
        self.assertIn("attached:loom", ran)
        self.assertLessEqual(set(ran), {"attached:loom", "attached:spool"}, "only the optional work runs")
        receipt = self.receipt()
        self.assert_still_complete(receipt)
        self.assertIn("attached:loom", receipt["done"])
        self.assertEqual((self.root / "attached/loom/props.json").read_bytes(), b'{"instances":[],"models":{}}')

    def test_only_missing_sky_colors_are_added_to_an_older_library(self):
        self.background()
        old = self.receipt()
        marker = "domes/loom/colors.json"
        key = "domes:loom"
        (self.root / marker).unlink()
        old["done"].remove(key)
        old["outputs"].pop(key)
        old["outputs"]["*"] = [row for row in old["outputs"]["*"] if row[0] != marker]
        (self.root / ".prepare-swbf2.json").write_text(json.dumps(old))
        before = (self.root / "maps/loom/map.json").read_bytes()
        ran, _ = self.background()
        self.assertEqual(ran, [key])
        receipt = self.receipt()
        self.assert_still_complete(receipt)
        self.assertIn([marker, (self.root / marker).stat().st_size], receipt["outputs"]["*"])
        self.assertEqual((self.root / "maps/loom/map.json").read_bytes(), before)
        self.assertEqual(self.background()[0], [])

    def test_a_tool_the_run_cannot_start_leaves_the_receipt_as_it_was(self):
        recorder = FileNotFoundError("BFE_SCRIPT_TOOL is not set or does not exist; "
                                     "reading 2005 mission scripts requires bfe-script-tool")
        saved = (self.root / ".prepare-swbf2.json").read_bytes()
        for point in ("listing_error", "manifest_error"):
            with self.subTest(point):
                setattr(self, point, recorder)
                ran, events = self.background(expect=1)
                setattr(self, point, None)
                self.assertEqual(ran, [])
                self.assertIn(("error", None, None), events)
                self.assertEqual((self.root / ".prepare-swbf2.json").read_bytes(), saved)
        self.assert_tried_again()
        # A run the player started says why in its receipt, as before.
        self.listing_error = recorder
        self.prepare(self.game, self.root, expect=1)
        self.assertFalse(self.receipt()["complete"])

    def test_an_optional_tool_that_fails_leaves_the_library_complete(self):
        self.attached_fail = True
        ran, _ = self.background()
        self.assertEqual(set(ran), {"attached:loom", "attached:spool"})
        receipt = self.receipt()
        self.assert_still_complete(receipt)
        self.assertNotIn("attached:loom", receipt["done"])
        self.attached_fail = False
        self.assert_tried_again()

    def test_a_run_killed_while_a_pack_is_installed_leaves_the_library_complete(self):
        self.background(stop=("publish", "attached/loom/"))
        receipt = self.receipt()
        self.assert_still_complete(receipt)
        self.assertNotIn("attached:loom", receipt["done"])
        self.assertTrue((self.root / "attached/loom/props.bin").is_file(), "stopped half way through the pack")
        self.assertFalse((self.root / "attached/loom/props.json").exists())
        listed = {row[0] for row in receipt["outputs"]["*"]}
        self.assertNotIn("attached/loom/props.bin", listed)
        self.assertIn("haze/loom/haze.json", listed, "the packs built before stay listed: nothing is built again")
        self.assert_tried_again()


if __name__ == "__main__":
    unittest.main()
