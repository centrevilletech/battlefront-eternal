"""tools/prepare_check.py, the look at an installation before anything is
converted (tools/prepare.py --check), and the run around it: an add-on's
map that can't be prepared is left out while the game's own content
completes, the Enhanced sound can be left out by choice, and the game's own
failures say what failed. A copy in another language is in
tests/test_language.py. A synthetic installation: the archives' headers,
scripts and text are made here, nothing retail."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import prepare  # noqa: E402
import prepare_check  # noqa: E402
import zero_addon  # noqa: E402
from test_addon_import import addme, calls_chunk, core, lua_chunk, op, scripts, ucfb, write  # noqa: E402

ARCHIVE = ucfb()  # an empty archive: the header the check looks for


def missionlist(*entries):
    """shell.lvl's missionlist script: sp_missionselect_listbox_contents as
    a table of {mapluafile, showstr, side_<letter>} entries."""
    strings = []

    def k(text):
        if text not in strings:
            strings.append(text)
        return strings.index(text)

    code = [op("CREATETABLE", u=len(entries))]
    for map_id, show, letters in entries:
        code += [op("CREATETABLE", u=2 + len(letters)), op("PUSHSTRING", u=k("mapluafile")), op("PUSHSTRING", u=k(map_id)),
                 op("PUSHSTRING", u=k("showstr")), op("PUSHSTRING", u=k(show))]
        for letter in letters:
            code += [op("PUSHSTRING", u=k(f"side_{letter}")), op("PUSHINT", s=1)]
        code.append(op("SETMAP", u=2 + len(letters)))
    code += [op("SETLIST", a=0, b=len(entries)), op("SETGLOBAL", u=k("sp_missionselect_listbox_contents")), op("END")]
    return scripts(missionlist=lua_chunk(strings, code))


def battle(world, sound, *sides):
    """A battle's script: its sound bank, armies and world, read as the
    game's are."""
    return calls_chunk(("ReadDataFile", sound), *(("ReadDataFile", side) for side in sides),
                       ("SetTeamName", 1, "Republic"), ("SetTeamName", 2, "CIS"), ("ReadDataFile", world))


class Install:
    """The game with one map, Geonosis (geo1: the Republic and the
    Geonosians), and what the tools read beside it."""

    def __init__(self, root):
        self.root = Path(root)
        self.data = self.root / "GameData"
        self.game = self.data / "Data" / "_LVL_PC"
        write(self.data / "Battlefront.exe", b"MZ" + bytes(62))
        write(self.game / "mission.lvl", scripts(geo1r=battle("GEO\\geo1.lvl", "sound\\geo.lvl;geo1cw", "SIDE\\rep.lvl", "SIDE\\geo.lvl")))
        write(self.game / "core.lvl", core(planets__geonosis__mapname1="GEONOSIS: SPIRE"))
        write(self.game / "Shell" / "ENG" / "shell.lvl", missionlist(("GEO1", "planets.geonosis.mapname1", "rc")))
        for name in ("Common/ENG/common.lvl", "Load/load.lvl", "Sound/shell.lvl", "Sound/common.bnk", "Movies/shell.mvs",
                     "Sound/geo.lvl", "SIDE/rep.lvl", "SIDE/geo.lvl", "GEO/geo1.lvl"):
            write(self.game / name, ARCHIVE)

    def add_on(self, folder, map_id, show, army, files=("world", "army", "sound")):
        """An add-on with one map fielding the Republic and an army of its
        own, with the files named in files."""
        root = self.data / "AddOn" / folder
        write(root / "addme.script", addme(map_id.upper(), show, "r"))
        lvl = root / "Data" / "_LVL_PC"
        planet = map_id[:3].upper()
        write(lvl / "mission.lvl", scripts(**{f"{map_id}r": battle(f"dc:{planet}\\{map_id}.lvl", f"dc:sound\\{map_id[:3]}.lvl;{map_id}cw",
                                                                  "SIDE\\rep.lvl", f"dc:SIDE\\{army}.lvl")}))
        named = {"world": lvl / planet / f"{map_id}.lvl", "army": lvl / "Side" / f"{army}.lvl", "sound": lvl / "sound" / f"{map_id[:3]}.lvl"}
        for part in files:
            write(named[part], ARCHIVE)
        return root


def table_found(*_):
    return (0.0,) * 256


class CheckTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.install = Install(Path(self.temp.name) / "Star Wars Battlefront")
        self.game = self.install.game
        patcher = mock.patch("zero_foliage.placement_table", table_found)
        patcher.start()
        self.addCleanup(patcher.stop)

    def tearDown(self):
        self.temp.cleanup()

    def check(self):
        return prepare_check.check(self.game)

    def problems(self):
        return [(entry["code"], entry["path"]) for entry in self.check()["problems"]]

    def test_a_whole_copy_passes_and_names_its_maps(self):
        report = self.check()
        self.assertEqual(report["problems"], [])
        self.assertTrue(report["ok"])
        self.assertEqual(report["maps"], ["geo1"])
        self.assertEqual(report["game"], str(self.install.root))
        self.assertEqual(report["addOns"], [])

    def test_a_missing_army_world_or_sound_is_named_from_GameData_on(self):
        (self.game / "SIDE" / "geo.lvl").unlink()
        (self.game / "Sound" / "geo.lvl").unlink()
        self.assertEqual(self.problems(), [("missing", "GameData/Data/_LVL_PC/SIDE/geo.lvl"), ("missing", "GameData/Data/_LVL_PC/Sound/geo.lvl")])
        self.assertFalse(self.check()["ok"])
        (self.game / "GEO" / "geo1.lvl").unlink()
        self.assertIn(("missing", "GameData/Data/_LVL_PC/GEO/geo1.lvl"), self.problems())

    def test_empty_and_damaged_archives(self):
        write(self.game / "core.lvl", b"")
        write(self.game / "Movies" / "shell.mvs", b"not an archive")
        found = {entry["path"]: entry for entry in self.check()["problems"]}
        self.assertEqual(found["GameData/Data/_LVL_PC/core.lvl"]["code"], "empty")
        self.assertEqual(found["GameData/Data/_LVL_PC/Movies/shell.mvs"]["code"], "damaged")
        self.assertIn("isn't a Star Wars Battlefront archive", found["GameData/Data/_LVL_PC/Movies/shell.mvs"]["message"])

    def test_an_archive_cut_short_is_found_before_preparing(self):
        whole = ucfb(b"made-up army records " * 40)
        write(self.game / "SIDE" / "geo.lvl", whole[: len(whole) // 2])
        found = {entry["path"]: entry for entry in self.check()["problems"]}
        self.assertEqual(found["GameData/Data/_LVL_PC/SIDE/geo.lvl"]["code"], "cut")
        self.assertIn("shorter than the game says it should be", found["GameData/Data/_LVL_PC/SIDE/geo.lvl"]["message"])
        self.assertFalse(self.check()["ok"])
        self.assertEqual(prepare_check.cut_archives(self.game), ["GameData/Data/_LVL_PC/SIDE/geo.lvl"])
        write(self.game / "SIDE" / "geo.lvl", whole)
        self.assertNotIn("GameData/Data/_LVL_PC/SIDE/geo.lvl", {entry["path"] for entry in self.check()["problems"]})
        self.assertEqual(prepare_check.cut_archives(self.game), [])

    @unittest.skipIf(os.path.normcase("A") == os.path.normcase("a") or Path(__file__.upper()).exists(),
                     "the file system matches names without regard to case")
    def test_altered_letter_case_passes_check_on_linux(self):
        (self.game / "SIDE").rename(self.game / "Side")
        (self.game / "Side" / "geo.lvl").rename(self.game / "Side" / "GEO.LVL")
        (self.game / "core.lvl").rename(self.game / "CORE.LVL")
        (self.game / "GEO").rename(self.game / "geo")
        (self.game / "geo" / "geo1.lvl").rename(self.game / "geo" / "GEO1.LVL")
        (self.game / "Sound").rename(self.game / "sound")
        (self.install.data / "Battlefront.exe").rename(self.install.data / "battlefront.exe")
        self.game.rename(self.game.parent / "_lvl_pc")
        report = self.check()
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(report["problems"], [])
        self.assertEqual(report["maps"], ["geo1"])
        # A damaged file under altered letter case is still caught.
        write(self.game.parent / "_lvl_pc" / "Side" / "GEO.LVL", b"bad")
        found = {entry["code"] for entry in self.check()["problems"]}
        self.assertEqual(found, {"damaged"})

    @unittest.skipIf(os.path.normcase("A") == os.path.normcase("a") or Path(__file__.upper()).exists(),
                     "the file system matches names without regard to case")
    def test_the_command_resolves_lowercase_gamedata_tree_on_linux(self):
        (self.game / "SIDE").rename(self.game / "side")
        (self.game / "Common").rename(self.game / "common")
        (self.game / "Shell").rename(self.game / "shell")
        self.game.rename(self.game.parent / "_lvl_pc")
        (self.install.data / "Data").rename(self.install.data / "data")
        self.install.data.rename(self.install.root / "gamedata")
        out = Path(self.temp.name) / "out-lower"
        env = {**os.environ, "BFE_GAME_DIR": str(self.install.root), "BFE_CONTENT_DIR": str(out), "PYTHONDONTWRITEBYTECODE": "1"}
        result = subprocess.run([sys.executable, "-u", str(HERE.parent / "tools" / "prepare.py"), "--check", "--jobs", "2"],
                                env=env, capture_output=True, text=True, timeout=120)
        events = [json.loads(line[2:]) for line in result.stdout.splitlines() if line.startswith("@@")]
        self.assertEqual([event["event"] for event in events], ["check"], result.stdout + result.stderr)
        # Only the synthetic exe foliage table fails, never letter case.
        self.assertEqual([entry["code"] for entry in events[0]["problems"]], ["program"])
        self.assertEqual(events[0]["maps"], ["geo1"])

    def test_mounted_disc_direct_data_folder_without_gamedata_passes(self):
        disc = Path(self.temp.name) / "MountedDisc"
        lvl = disc / "Data" / "_LVL_PC"
        write(disc / "Battlefront.exe", b"MZ" + bytes(62))
        write(lvl / "mission.lvl", scripts(geo1r=battle("GEO\\geo1.lvl", "sound\\geo.lvl;geo1cw", "SIDE\\rep.lvl", "SIDE\\geo.lvl")))
        write(lvl / "core.lvl", core(planets__geonosis__mapname1="GEONOSIS: SPIRE"))
        write(lvl / "Shell" / "ENG" / "shell.lvl", missionlist(("GEO1", "planets.geonosis.mapname1", "rc")))
        for name in ("Common/ENG/common.lvl", "Load/load.lvl", "Sound/shell.lvl", "Sound/common.bnk", "Movies/shell.mvs",
                     "Sound/geo.lvl", "SIDE/rep.lvl", "SIDE/geo.lvl", "GEO/geo1.lvl"):
            write(lvl / name, ARCHIVE)
        report = prepare_check.check(lvl)
        self.assertTrue(report["ok"], report["problems"])
        self.assertEqual(report["game"], str(disc))
        self.assertEqual(report["maps"], ["geo1"])
        # Subprocess via BFE_GAME_DIR pointing at the disc root resolves Data/_LVL_PC directly.
        out = Path(self.temp.name) / "out-disc"
        env = {**os.environ, "BFE_GAME_DIR": str(disc), "BFE_CONTENT_DIR": str(out), "PYTHONDONTWRITEBYTECODE": "1"}
        result = subprocess.run([sys.executable, "-u", str(HERE.parent / "tools" / "prepare.py"), "--check", "--jobs", "2"],
                                env=env, capture_output=True, text=True, timeout=120)
        events = [json.loads(line[2:]) for line in result.stdout.splitlines() if line.startswith("@@")]
        self.assertEqual([event["event"] for event in events], ["check"], result.stdout + result.stderr)
        self.assertEqual([entry["code"] for entry in events[0]["problems"]], ["program"])
        self.assertEqual(events[0]["game"], str(disc))
        self.assertEqual(events[0]["maps"], ["geo1"])

    def test_the_program_the_foliage_is_placed_from(self):
        with mock.patch("zero_foliage.placement_table", side_effect=ValueError("Unsupported")):
            found = self.check()["problems"]
        self.assertEqual([(entry["code"], entry["path"]) for entry in found], [("program", "GameData/Battlefront.exe")])
        self.assertIn("modified or replaced", found[0]["message"])
        (self.install.data / "Battlefront.exe").unlink()
        found = self.check()["problems"]
        self.assertEqual([(entry["code"], entry["path"]) for entry in found], [("program", "GameData/Battlefront.exe")])
        self.assertIn("is missing", found[0]["message"])

    def test_mod_manager_keeps_maps_with_optional_armies_or_audio_and_names_a_missing_world(self):
        import zero_mod1
        folders = [self.install.add_on(name, name + "1", name, "aux", files=parts)
                   for name, parts in (("aaa", ("world",)), ("bbb", ("world", "sound")), ("ccc", ()))]
        write(folders[1] / "Data/_LVL_PC/sound/bbb.lvl", b"ucfb")
        write(folders[1] / "Data/_LVL_PC/core.lvl", b"ucfb")
        write(folders[2] / "Data/_LVL_PC/mission.lvl",
              scripts(ccc1r=battle("dc:XXX/room.lvl", "dc:sound/ccc.lvl", "SIDE/rep.lvl", "dc:SIDE/other.lvl")))
        with mock.patch.dict(os.environ, {zero_addon.MOD_ADDONS: os.pathsep.join(map(str, folders))}):
            maps, notes = zero_mod1.mod_maps(zero_addon.mod_add_ons(), set(), zero_addon.missions(self.game),
                                            prepare_check.mission_roots(self.game), self.game)
        self.assertEqual(maps, {"aaa1": "aaa", "bbb1": "bbb"})
        for name, piece in (("aaa1", "SIDE/aux.lvl"), ("aaa1", "sound/aaa.lvl"),
                            ("bbb1", "sound/bbb.lvl"), ("bbb", "core.lvl"),
                            ("ccc1", "SIDE/other.lvl"), ("ccc1", "XXX/room.lvl")):
            self.assertTrue(any(name in note and piece in note for note in notes), notes)

    def test_only_a_named_content_problem_can_skip_a_step(self):
        for detail, status in [("", -9), ("Missing army model", -9), ("Missing army model", 127),
                               ("FileNotFoundError: missing program", 1), ("NameError: missing vehicle", 1),
                               ("TypeError: missing army", 1), ("AttributeError: missing effect", 1),
                               ("ImportError: cannot read world.lvl", 1), ("Missing program", 1),
                               ("ValueError: broken code", 1), ("Disk full", 1)]:
            with self.subTest(detail=detail, status=status):
                self.assertFalse(prepare.addon_content_error(prepare.Ran(False, [detail], status)))
        for detail in ("ValueError: unsupported terrain patch 1 layer list",
                       "struct.error: unpack_from requires a buffer of at least 24 bytes for unpacking 4 bytes at offset 20",
                       "ValueError: Collision polygon cannot be triangulated (degenerate or self-intersecting)",
                       "ValueError: scenery exceeds map geometry file capacity",
                       "no archive for sca1: expected GameData/AddOn/SCA/sca1.lvl"):
            with self.subTest(detail=detail):
                self.assertTrue(prepare.addon_content_error(prepare.Ran(False, [detail], 1)))

    def test_mod_manager_publishes_only_playable_battles_after_a_partial_import(self):
        import zero_mod1
        from types import SimpleNamespace
        folders = [self.install.add_on(name, name + "1", name, "aux", files=("world",))
                   for name in ("aaa", "bbb", "ccc")]
        base, out = self.install.root / "base", self.install.root / "out"
        write(base / "common/shell/shell.json", b'{"maps":[]}')
        write(base / "sides/rep/units.json", b'{"units":{"rep_guard":{}}}')
        write(base / "sides/cis/units.json", b'{"units":{"cis_guard":{}}}')

        write(folders[0] / "Data/_LVL_PC/SIDE/rep.lvl", ARCHIVE)
        write(folders[0] / "Data/_LVL_PC/mission.lvl",
              scripts(aaa1r=battle("dc:AAA/aaa1.lvl", "dc:sound/aaa.lvl", "dc:SIDE/rep.lvl")))
        broken = prepare.Ran(False, ["Could not read CCC/ccc1.lvl"], 1)

        def produce(tool, *args, **kwargs):
            if tool == "zero_shell.py":
                entries = [{"id": key, "eras": {"cw": {"teams": ["rep", "cis"], "mission": key + "r",
                            "extracted": (out / "maps" / key / "map.json").is_file()}}} for key in ("aaa1", "bbb1", "ccc1")]
                write(out / "common/shell/shell.json", json.dumps({"maps": entries}).encode())
            elif tool == "extract.py":
                key = args[0]
                self.assertNotIn("aux", args)
                if key == "--only":
                    return prepare.Ran(False, ["Missing army model"], 1)
                if key == "ccc1" and broken is not None:
                    write(out / "maps/ccc1/partial.bin")
                    return broken
                team = "aux_guard" if key == "bbb1" else "cis_guard"
                setup = {"sides": ["rep", "cis", "aux"], "teams": {
                    "1": {"classes": [["aux_guard", 1], ["rep_guard", 1]]}, "2": {"classes": [[team, 1]]}}}
                world = {"meshes": [1], "commandPosts": [{}], "missions": {key + "r": {"mission": setup}}}
                write(out / "maps" / key / "map.json", json.dumps(world).encode())
            elif tool == "zero_environment.py":
                write(out / "maps" / args[0] / "environment/partial.bin")
                return prepare.Ran(False, ["Unreadable fire effect"])
            return prepare.Ran(True)

        env = {"BFE_BASE_CONTENT": str(base), zero_addon.MOD_ADDONS: os.pathsep.join(map(str, folders))}
        with mock.patch.dict(os.environ, env), mock.patch.object(zero_mod1, "GAME", self.game), \
                mock.patch.object(zero_mod1, "PUBLIC", out), mock.patch.object(prepare, "PUBLIC", out), \
                mock.patch("prepare.emit"), mock.patch("prepare.say"), mock.patch("prepare.run_tool", side_effect=produce):
            def attempt():
                status = zero_mod1.prepare_mod(SimpleNamespace(jobs=2))
                return status, json.loads((out / zero_mod1.RECEIPT).read_bytes())

            status, receipt = attempt()
            self.assertFalse((out / "maps/ccc1").exists())
            self.assertEqual([m["id"] for m in json.loads((out / "common/shell/shell.json").read_bytes())["maps"]], ["aaa1"])
            self.assertTrue(any("game's SIDE/rep.lvl instead" in p for p in receipt["problems"]), receipt)
            for run in (receipt, attempt()[1]):
                self.assertTrue(all(p.startswith("Map left out: ") for p in run["problems"][:2]), run)
                self.assertTrue(any("CCC/ccc1.lvl" in p for p in run["problems"][:2]), run)
            for broken in (prepare.Ran(False, [], -9), prepare.Ran(False, ["NameError: unknown variable"], 1)):
                code, failed = attempt()
                self.assertEqual(code, 1)
                self.assertFalse(failed["complete"] or failed["nothingToPrepare"])
                self.assertEqual([e["id"] for e in failed["failures"]], ["map:ccc1"])
            broken = None
            code, recovered = attempt()
            self.assertEqual(code, 0)
            self.assertEqual([m["map"] for m in recovered["missions"] if m["plays"]], ["aaa1", "ccc1"])
            self.assertFalse(any("CCC/ccc1.lvl" in p for p in recovered["problems"]))
        self.assertEqual(status, 0, receipt)
        self.assertEqual([m["map"] for m in receipt["missions"] if m["plays"]], ["aaa1"])
        self.assertFalse((out / "maps/aaa1/environment").exists())
        ready = json.loads((out / "maps/aaa1/map.json").read_bytes())["missions"]["aaa1r"]["mission"]
        self.assertEqual(ready["teams"]["1"]["classes"], [["rep_guard", 1]])
        for terms in (("bbb1r", "team 2", "SIDE/aux.lvl"), ("ccc1", "CCC/ccc1.lvl"), ("aaa1", "fire effect")):
            self.assertTrue(any(all(t in p for t in terms) for p in receipt["problems"]), receipt)

    def test_a_primary_team_without_a_roster_cannot_start_a_2004_battle(self):
        import zero_mod1
        out = self.install.root / "out"
        mission = {"teams": {"1": {"classes": []}, "2": {"classes": [["guard", 1]]}}, "sides": ["rep"]}
        write(out / "maps/abc/map.json", json.dumps({"missions": {"abcr": {"mission": mission}}}).encode())
        write(out / "sides/rep/units.json", b'{"units":{"guard":{}}}')
        row = {"plays": True, "prepared": True, "script": "abcr", "map": "abc", "mapName": "Town"}
        notes = []
        with mock.patch.object(zero_mod1, "PUBLIC", out):
            zero_mod1.check_battles(out, [row], notes)
        self.assertFalse(row["plays"] or row["prepared"])
        self.assertEqual(notes, ["Town (abcr): team 1 has no soldiers listed in mission.lvl."])

    def test_add_ons_are_reported_and_never_fail_the_check(self):
        self.install.add_on("Abc", "abc1", "ABC: GOOD", "abc")
        self.install.add_on("Brk", "brk1", "BRK: NO ARMY", "brk", files=("world", "sound"))
        junk = self.install.data / "AddOn" / "Junk"
        write(junk / "addme.script", b"not a script")
        write(junk / "Data" / "_LVL_PC" / "mission.lvl", ARCHIVE)
        report = self.check()
        self.assertTrue(report["ok"], report["problems"])
        found = {entry["name"]: entry for entry in report["addOns"]}
        self.assertEqual(sorted(found), ["abc", "brk", "junk"])
        self.assertEqual(found["abc"]["maps"], [{"id": "abc1", "name": "ABC: GOOD", "problems": []}])
        self.assertEqual(found["abc"]["folder"], "Abc")
        brk = found["brk"]["maps"][0]
        self.assertEqual(found["brk"]["problems"], [])
        self.assertEqual([entry["message"] for entry in brk["problems"]], ["It needs an army, SIDE/brk.lvl, which isn't in the add-on or the game."])
        self.assertEqual([entry["code"] for entry in found["junk"]["problems"]], ["damaged"], "its own script can't be read: all of it")
        self.assertEqual(found["junk"]["maps"], [])

    def test_the_command_reports_one_check_event_and_writes_nothing(self):
        out = Path(self.temp.name) / "out"
        env = {**os.environ, "BFE_GAME_DIR": str(self.install.root), "BFE_CONTENT_DIR": str(out), "PYTHONDONTWRITEBYTECODE": "1"}
        result = subprocess.run([sys.executable, "-u", str(HERE.parent / "tools" / "prepare.py"), "--check", "--jobs", "4"],
                                env=env, capture_output=True, text=True, timeout=120)
        events = [json.loads(line[2:]) for line in result.stdout.splitlines() if line.startswith("@@")]
        self.assertEqual([event["event"] for event in events], ["check"], result.stdout + result.stderr)
        # The stand-in program has no foliage table: the one problem.
        self.assertEqual([entry["code"] for entry in events[0]["problems"]], ["program"])
        self.assertEqual(result.returncode, 1)
        self.assertGreaterEqual(events[0]["workers"], 1)
        # The desktop app decides by it whether everything is finished before the menus.
        self.assertEqual(events[0]["memory"], prepare.zero_memory.installed())
        self.assertEqual(events[0]["language"]["message"], "This copy's game files are in English.")
        self.assertFalse(out.exists(), "a check writes nothing")


class RunTests(unittest.TestCase):
    """prepare.main() over the synthetic installation, the tools stood in
    for: each writes what the next steps read, or fails as told."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.install = Install(Path(self.temp.name) / "Star Wars Battlefront")
        self.install.add_on("Abc", "abc1", "ABC: GOOD", "abc")
        self.install.add_on("Bad", "bad1", "BAD: BROKEN ARMY", "bad")
        self.out = Path(self.temp.name) / "out"
        self.failing = set()  # steps whose tool fails
        self.ran = []
        self.planned = []  # the battles each --plan-streams run named
        self.events = []
        warmer = mock.patch.object(prepare, "prewarm_sound")
        self.warm = warmer.start()
        self.addCleanup(warmer.stop)
        for name, value in (("GAME", self.install.game), ("PUBLIC", self.out), ("run_tool", self.tool), ("emit", self.emit),
                            ("ffmpeg_ok", lambda: True), ("ktx_ok", lambda: True), ("has_modules", lambda *_: True)):
            patcher = mock.patch.object(prepare, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        # A battle handed to the Enhanced sound service runs the invented tool instead.
        patcher = mock.patch.object(prepare.SoundStage, "_hand_over",
                                    lambda stage, sublevel, session: (self.tool("enhance_audio.py", sublevel), None))
        patcher.start()
        self.addCleanup(patcher.stop)
        before = os.environ.get("BFE_SKIP_ADDONS")
        self.addCleanup(lambda: os.environ.pop("BFE_SKIP_ADDONS", None) if before is None else os.environ.update(BFE_SKIP_ADDONS=before))

    def tearDown(self):
        self.temp.cleanup()

    def emit(self, kind, **fields):
        self.events.append({"event": kind, **fields})

    def tool(self, script, *args, prefix=""):
        """What each tool writes that later steps read: the catalog, an
        army's units, a map's world."""
        args = [str(arg) for arg in args]
        if script == "enhance_audio.py" and args[:1] == ["--plan-streams"]:
            # The shared streams' treatments, planned once before the battles' sound: not a step.
            self.planned.append(args[1:args.index("--stream-session")])
            return prepare.Ran(True)
        key = ("side:" + args[3] if args[:2] == ["--only", "side"] else "common" if args[:2] == ["--only", "common"]
               else "map:" + args[0] if script == "extract.py" else "audio:" + args[0] if script == "enhance_audio.py"
               else "catalog" if args == ["--catalog"] else script)
        self.ran.append(key)
        if key in self.failing:
            return prepare.Ran(False, ["Traceback (most recent call last):", 'File "extract.py", line 1', f"no archive for {key}"])
        if key == "catalog":
            maps = [("geo1", "GEONOSIS: SPIRE"), ("abc1", "ABC: GOOD"), ("bad1", "BAD: BROKEN ARMY")]
            catalog = {"maps": [{"id": map_id, "name": name, "extracted": (self.out / "maps" / map_id / "map.json").exists(),
                                 "eras": {"cw": {"teams": ["rep", "cis"]}}} for map_id, name in maps]}
            write(self.out / "common" / "shell" / "shell.json", json.dumps(catalog).encode())
        elif key.startswith("side:"):
            write(self.out / "sides" / key[5:] / "units.json", json.dumps({"units": {f"{key[5:]}_trooper": {}}}).encode())
        elif key.startswith("map:"):
            write(self.out / "maps" / key[4:] / "map.json", json.dumps({"meshes": [{}], "commandPosts": [{}]}).encode())
        return prepare.Ran(True)

    def run_main(self, *flags):
        self.events.clear()
        self.ran.clear()
        self.planned.clear()
        with mock.patch.object(sys, "argv", ["prepare.py", "--jobs", "4", *flags]):
            code = prepare.main()
        return code, json.loads((self.out / ".prepare.json").read_text())

    def statuses(self):
        return {event["key"]: event["status"] for event in self.events if event["event"] == "step" and event["status"] != "start"}

    def test_optional_era_voices_refresh_on_a_cached_prepare(self):
        from test_voice_streams2 import archive, stream

        sound = self.install.game / "Sound"
        archive(sound / "cw.lvl", stream("cw_vo", [(1, 36, 22050)]))
        write(self.out / "audio/streams/cw_vo.json", b"{}")
        write(self.out / "audio/streams/cw_vo.bin", b"original")
        marker = self.out / "audio/voices/fr/ready.json"
        self.assertEqual(self.run_main("--no-enhanced-sound")[0], 0)
        self.assertFalse(marker.exists())
        local = sound / "FR/CW.LVL"
        archive(local, stream("cw_vo", [(1, 72, 16000)]))
        self.assertEqual(self.run_main("--no-enhanced-sound")[0], 0)
        self.assertNotIn("map:geo1", self.ran)
        self.assertTrue(marker.is_file())
        local.write_bytes(local.read_bytes()[:-8])
        self.assertEqual(self.run_main("--no-enhanced-sound")[0], 0)
        self.assertFalse(marker.exists())
        write(sound / "cw.lvl", local.read_bytes())
        self.assertEqual(prepare_check.cut_archives(self.install.game), ["GameData/Data/_LVL_PC/Sound/cw.lvl"])

    def test_an_add_on_map_whose_army_fails_is_left_out_and_the_game_completes(self):
        self.failing = {"side:bad"}
        code, state = self.run_main()
        self.assertEqual(code, 0)
        self.assertEqual((state["complete"], state["failed"], state["skipped"]), (True, [], []))
        self.assertEqual(state["addOnFailures"], [{"addOn": "Bad", "map": "bad1", "name": "BAD: BROKEN ARMY", "part": "map",
                                                   "step": "side:bad", "reason": "no archive for side:bad"}])
        self.assertNotIn("map:bad1", state["done"], "it is tried again next time")
        self.assertFalse((self.out / "maps" / "bad1").exists(), "what it wrote is gone, so the menu doesn't offer it")
        self.assertTrue((self.out / "maps" / "abc1" / "map.json").exists())
        self.assertEqual(self.statuses()["side:bad"], "left-out")
        # The catalog was made again after the armies and maps, without it.
        self.assertLess(max(self.ran.index("side:bad"), self.ran.index("map:bad1")), self.ran.index("catalog", 1))
        shown = {entry["id"]: entry["extracted"] for entry in json.loads((self.out / "common/shell/shell.json").read_text())["maps"]}
        self.assertEqual(shown, {"geo1": True, "abc1": True, "bad1": False})
        finished = [event for event in self.events if event["event"] == "finished"][0]
        self.assertEqual(finished["failed"], [])
        self.assertEqual([entry["map"] for entry in finished["addOnFailures"]], ["bad1"])

    def test_an_add_on_map_that_comes_out_empty_is_left_out(self):
        def tool(script, *args, prefix=""):
            result = self.tool(script, *args, prefix=prefix)
            if script == "extract.py" and str(args[0]) == "bad1":
                write(self.out / "maps" / "bad1" / "map.json", json.dumps({"meshes": [], "commandPosts": []}).encode())
            return result
        with mock.patch.object(prepare, "run_tool", tool):
            _, state = self.run_main()
        self.assertEqual([(entry["map"], entry["step"]) for entry in state["addOnFailures"]], [("bad1", "map:bad1")])
        self.assertIn("came out empty", state["addOnFailures"][0]["reason"])
        self.assertEqual(state["failed"], [])

    def test_the_games_own_failure_fails_and_says_why(self):
        self.failing = {"map:geo1"}
        code, state = self.run_main()
        self.assertEqual(state["failed"], ["map:geo1"])
        # With whose fault it most likely is: the step's last words name no file of the game and no refusal
        # of the system, so the screen does not send the player to repair the copy.
        self.assertEqual(state["failures"], [{"key": "map:geo1", "label": "Geonosis: Spire", "reason": "no archive for map:geo1",
                                              "cause": "program"}])
        self.assertEqual(state["addOnFailures"], [])
        self.assertEqual(self.statuses()["map:geo1"], "failed")
        self.assertEqual(code, 0, "only the catalog, common and shell stop the tool with an error")

    def test_an_add_ons_sound_that_fails_leaves_only_its_sound_out(self):
        self.failing = {"audio:abc1cw"}
        _, state = self.run_main()
        self.assertEqual([(entry["map"], entry["part"]) for entry in state["addOnFailures"]], [("abc1", "sound")])
        self.assertIn("map:abc1", state["done"])
        self.assertTrue((self.out / "maps" / "abc1" / "map.json").exists())
        self.assertEqual(state["failed"], [])

    def test_desktop_core_plan_defers_only_extras_and_the_menu_resumes_them_once(self):
        with mock.patch.dict(os.environ, BFE_DEFER_EXTRAS="1"):
            code, state = self.run_main()
        self.assertEqual(code, 0)
        self.assertTrue(state["complete"])
        self.assertFalse(state["extras"]["enhancedSound"])
        self.assertIn("map:geo1", state["done"])
        self.assertNotIn("textures", state["done"])
        self.warm.assert_not_called()
        plans = [event["steps"] for event in self.events if event["event"] == "plan"]
        self.assertEqual(len(plans), 2)
        for plan in plans:
            self.assertEqual({s.get("status") for s in plan if s["key"].startswith(("audio:", "textures"))}, {"off"})
        with mock.patch.dict(os.environ, BFE_KEEP_COMPLETE="1"):
            code, state = self.run_main()
        self.assertEqual(code, 0)
        self.assertTrue(state["complete"] and state["extras"]["enhancedSound"])
        self.assertIn("textures", state["done"])
        self.assertNotIn("map:geo1", self.ran)
        self.warm.assert_called_once_with()
        self.assertFalse((self.out / ".locks" / "pycache").exists())

    def test_enhanced_sound_left_out_by_choice_is_complete_and_can_be_added_later(self):
        _, state = self.run_main("--no-enhanced-sound")
        self.warm.assert_not_called()
        self.assertEqual((state["complete"], state["failed"], state["skipped"]), (True, [], []))
        self.assertEqual(state["extras"], {"enhancedSound": False, "soundSteps": 3})
        self.assertFalse([key for key in state["done"] if key.startswith("audio:")])
        self.assertEqual({key: status for key, status in self.statuses().items() if key.startswith("audio:")},
                         {"audio:geo1cw": "off", "audio:abc1cw": "off", "audio:bad1cw": "off"})
        _, state = self.run_main()
        self.assertEqual(sorted(self.ran), ["audio:abc1cw", "audio:bad1cw", "audio:geo1cw"], "only the sound runs")
        self.assertEqual([sorted(battles) for battles in self.planned], [["abc1cw", "bad1cw", "geo1cw"]],
                         "the shared streams planned once, over every battle")
        self.assertEqual(state["extras"], {"enhancedSound": True, "soundSteps": 0})
        self.assertEqual(state["complete"], True)
        # Turned off once the folder has it: it still has it.
        _, state = self.run_main("--no-enhanced-sound")
        self.assertEqual(self.ran, [])
        self.assertEqual(state["extras"], {"enhancedSound": True, "soundSteps": 0})

    def test_the_check_leaves_a_map_out_before_anything_runs_for_it(self):
        (self.install.data / "AddOn" / "Bad" / "Data" / "_LVL_PC" / "Side" / "bad.lvl").unlink()
        _, state = self.run_main()
        self.assertEqual([(entry["map"], entry["step"]) for entry in state["addOnFailures"]], [("bad1", "check")])
        self.assertIn("SIDE/bad.lvl", state["addOnFailures"][0]["reason"])
        self.assertNotIn("map:bad1", self.ran)
        self.assertNotIn("side:bad", self.ran)
        self.assertEqual({key: self.statuses()[key] for key in ("map:bad1", "side:bad", "audio:bad1cw")},
                         {"map:bad1": "left-out", "side:bad": "left-out", "audio:bad1cw": "left-out"})

    def test_an_add_on_whose_files_cant_be_read_is_left_out_whole(self):
        write(self.install.data / "AddOn" / "Bad" / "addme.script", b"not a script")
        _, state = self.run_main()
        self.assertEqual([(entry["addOn"], entry["part"]) for entry in state["addOnFailures"]], [("Bad", "add-on")])
        self.assertEqual(state["skippedAddOns"], ["bad"])
        self.assertEqual(state["addOns"], ["abc", "bad"], "installed is installed: the desktop app compares these")
        self.assertEqual([add_on.name for add_on in zero_addon.add_ons(self.install.game)], ["abc"], "the tools don't see it")
        # Readable again: what lists the add-ons runs again.
        write(self.install.data / "AddOn" / "Bad" / "addme.script", addme("BAD1", "BAD: BROKEN ARMY", "r"))
        _, state = self.run_main()
        self.assertEqual(state["skippedAddOns"], [])
        self.assertIn("catalog", self.ran)

    def test_a_map_prepared_again_makes_the_catalog_and_effects_again(self):
        self.failing = {"map:abc1"}
        _, state = self.run_main()
        self.assertIn("catalog-update", state["done"])
        self.failing = set()
        _, state = self.run_main()
        self.assertIn("map:abc1", self.ran)
        self.assertIn("zero_environment.py", self.ran)
        self.assertEqual(self.ran.count("catalog"), 1, "catalog-update ran again, after the map")
        self.assertTrue(json.loads((self.out / "common/shell/shell.json").read_text())["maps"][1]["extracted"])
        self.assertEqual(state["addOnFailures"], [])


if __name__ == "__main__":
    unittest.main()
