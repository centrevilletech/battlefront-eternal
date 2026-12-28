"""A mod's user scripts read as class rules (tools/zero_mod_skins.py): paths that stay in their
folders, sets of choices sized before they are made, failed replays never read as changes, and
what is not read listed for the player. Nothing retail: every mission, class and option here is
invented."""

import json
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_addon_import import chunk, ucfb  # noqa: E402
from zero_hash import fnv1a  # noqa: E402
from zero_skin_sources import side_path, side_reads, SkinSources  # noqa: E402
import extract  # noqa: E402
import zero_mod_skins as skins  # noqa: E402
from zero_scripts2 import script_chain  # noqa: E402


def run(mission, configuration, props=None, reads=(), calls=(), error=None, same=None):
    """A run as `bfe-script-tool userscripts` prints it."""
    out = {"mission": mission, "configuration": configuration}
    if error is not None:
        out["error"] = error
    elif same is not None:
        out["same"] = same
    else:
        listed = [{"name": "SetClassProperty", "args": [c, p, v]} for (c, p), v in (props or {}).items()]
        listed += [{"name": "ReadDataFile", "args": [r]} for r in reads]
        listed += [{"name": name, "args": args} for name, args in calls]
        out["manifest"] = {"calls": listed}
    return out


def flag_choice(cid, *flags, other=False):
    files = [{"target": f"side/skinchanger/{f}.txt", "action": {"kind": "flag-file"}} for f in flags]
    if other:
        files.append({"target": "sound/harbour.lvl", "action": {"kind": "overlay"}})
    return {"id": cid, "files": files}


class PathsStayInTheirFolders(unittest.TestCase):
    def test_only_side_archives_under_the_game_folder_are_read(self):
        self.assertEqual(side_path("SIDE\\SkinChanger\\Coats.lvl;harbour"), "side/skinchanger/coats.lvl")
        self.assertEqual(side_path("side\\rep.lvl"), "side/rep.lvl")
        for bad in ["side\\..\\..\\other.lvl", "\\side\\rep.lvl", "/side/rep.lvl", "c:side\\rep.lvl",
                    "dc:side\\rep.lvl", "side\\\\rep.lvl", "side\\.\\rep.lvl", "sound\\harbour.lvl", "side\\rep.txt"]:
            self.assertIsNone(side_path(bad), bad)
        inputs = [("side\\rep.lvl;Alpha", "Bravo"), ("side\\..\\x.lvl",), ("side\\skinchanger\\a.lvl",),
                  ("dc:side\\rep.lvl", "Bravo"), ("dc:side/../rep.lvl",)]
        for addon in ("one", "two"):
            mission = {"addOn": addon, "scopedSides": {"rep": f"{addon}__rep"}}
            self.assertEqual(list(side_reads(mission, inputs)),
                             [("side/rep.lvl", "rep", ("alpha", "bravo")), ("side/skinchanger/a.lvl", None, ()),
                              (f"dc:side/{addon}__rep.lvl", f"{addon}__rep", ("bravo",))])
            mission["localOnlySides"] = ["rep"]
            self.assertEqual(next(side_reads(mission, inputs)),
                             (f"dc:side/{addon}__rep.lvl", f"{addon}__rep", ("alpha", "bravo")))

    def test_physical_files_exclude_managed_markers_and_disabled_scripts(self):
        with tempfile.TemporaryDirectory() as temp:
            game = Path(temp)
            folder = game / "Side" / "SkinChanger"
            folder.mkdir(parents=True)
            for name in ("CW.lvl", "Red.txt", "misc.exe"):
                (folder / name).touch()
            (game / "user_script_9.lvl").touch()
            red = flag_choice("red", "red")
            groups = [{"id": "coat", "choices": [flag_choice("auto"), red]}]
            physical = skins.physical_files(game, groups)
            self.assertEqual(physical, {"side/skinchanger/cw.lvl", "user_script_9.lvl"})
            self.assertIn("side/skinchanger/red.txt", skins.present_files(groups, {"coat": red}, physical))
            off = {"files": [{"target": "user_script_9.lvl", "action": {"kind": "disable"}}]}
            self.assertEqual(skins.present_files(groups, {"script": off}, physical), ["side/skinchanger/cw.lvl"])

    def test_only_the_recorded_probes_go_into_the_playable_mission(self):
        setup = {"script": "yardc_con", "calls": []}
        scripts = {"yardc_con": b"\x1bLua\x50"}
        self.assertNotIn("presentFiles", script_chain("yard", setup, scripts).manifest)
        setup["presentFiles"] = ["side/skinchanger/cw.lvl"]
        chain = script_chain("yard", setup, scripts)
        self.assertEqual(chain.manifest["presentFiles"], setup["presentFiles"])

    def test_a_body_name_that_is_not_a_plain_file_name_is_never_written(self):
        for good in ["rep_inf_scout", "scout.2", "scout-red"]:
            self.assertTrue(skins.BODY_NAME.fullmatch(good), good)
        for bad in ["../../outside", "/tmp/outside", "c:outside", "a/b", "a\\b", ".hidden", ""]:
            self.assertIsNone(skins.BODY_NAME.fullmatch(bad), bad)
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "skins" / "pack" / "actors"
            for bad in ["../../outside", "..", "sub/inner"]:
                self.assertIsNone(extract.write_actor({bad: [{}]}, {bad: {}}, bad, out, swbf2=True))
            self.assertEqual(list(Path(temp).rglob("*")), [])


class SelectedArchives(unittest.TestCase):
    def test_first_person_rules_keep_the_archive_and_model_together(self):
        status = skins.rule_status({"army/scout": {"base": "soldier"}}, {}, {})
        self.assertEqual(status("army/scout", "firstperson", r"army\winter;scout_arms"), "look")
        self.assertEqual(status("army/scout", "firstperson", "scout_arms"), "ignored")
        self.assertEqual(status("army/scout", "firstperson", "army/winter;"), "ignored")
        self.assertEqual(status("army/scout", "geometrylowres", "scout_low"), "ignored")

    def test_prepared_mask_distinguishes_incomplete_metadata_from_old_armies(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp) / "sides/army/actors"
            folder.mkdir(parents=True)
            (folder / "coat.json").write_text(json.dumps({"parts": [{}, {}]}))
            def mask():
                return skins.prepared_mask([temp], "army", "coat")
            self.assertIsNone(mask())
            (folder / "skin.version").write_text("1\n")
            self.assertEqual(mask(), set())
            for data in (b"\x01", b"\x01\x02\x00", b"\x01\x03"):
                (folder / "coat.skin").write_bytes(data)
                self.assertEqual(mask(), set())
            (folder / "coat.skin").write_bytes(b"\x01\x02")
            self.assertEqual(mask(), {1, 2})

    @staticmethod
    def package(name, channel, color):
        # Same authored names, independent skeleton, channel and pixel values in each package.
        root = b"DummyRoot\0"
        matrix = struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, color, 0, 0)
        skeleton = chunk(b"skel", chunk(b"INFO", b"Coat\0\x01\0") + chunk(b"NAME", root)
                         + chunk(b"PRNT", b"\0") + chunk(b"XFRM", matrix))
        segment = (chunk(b"BNAM", root) + chunk(b"TNAM", bytes(4) + b"shirt\0")
                   + chunk(b"MNAM", (b"fixed", b"override_texture", b"override_texture2")[channel] + b"\0")
                   + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2))
                   + chunk(b"VBUF", struct.pack("<III", 3, 12, 2) + bytes(36)))
        model = chunk(b"modl", chunk(b"NAME", b"coat\0") + chunk(b"INFO", bytes(72)) + chunk(b"segm", segment))
        fmt = chunk(b"INFO", struct.pack("<IHHHHI", 21, 1, 1, 1, 1, 1))
        texture = chunk(b"tex_", chunk(b"NAME", b"Shirt\0") + chunk(b"FMT_", fmt + chunk(b"FACE", bytes([color] * 4))))
        body = skeleton + model + texture
        return chunk(b"lvl_", struct.pack("<II", fnv1a(name), len(body)) + body)

    # SkinSources keeps archives in its cache. Windows cannot delete a mapped fixture.
    @mock.patch("zero_skin_sources.read_archive", Path.read_bytes)
    def test_one_replays_body_skeleton_and_sheets_never_leak_into_another(self):
        with tempfile.TemporaryDirectory() as temp:
            game = Path(temp)
            side = game / "side"
            (side / "skins").mkdir(parents=True)
            (side / "army.lvl").write_bytes(ucfb(self.package("unread", 0, 9), self.package("scout", 1, 1)))
            (side / "skins/coat.lvl").write_bytes(ucfb(self.package("snow", 2, 2)))
            sources = SkinSources(game, game / "out", [])
            army = ("side/army.lvl", "scout")
            snow = ("side/skins/coat.lvl;snow",)
            missing = sources.scope(tuple(side_reads({}, [("side/absent.lvl", "scout"), snow])))
            self.assertNotIn("absent", missing.sides)
            looks = []
            for reads in ((snow, army), (army,), (army, snow)):
                scope = sources.scope(tuple(side_reads({}, reads)))
                looks.append(sources.actor(scope, "coat"))
            self.assertEqual(looks[1], looks[2])
            self.assertNotEqual(looks[0][0], looks[1][0])
            written, paths = sources.finish()
            self.assertEqual(len(written), 2)
            self.assertEqual(len(paths), 2)
            for (key, mask), expected in zip(looks, [2, 1, 1]):
                root = game / "out/actors"
                actor = json.loads((root / f"{key}.json").read_bytes())
                self.assertEqual(actor["bones"][0]["local"][12], expected)
                self.assertEqual(mask, {expected})
                self.assertEqual((root / f"{key}.skin").read_bytes(), bytes([expected]))
                sheet = actor["parts"][0]["texture"]
                self.assertEqual(sources.images[sheet].rgba, bytes([expected] * 4))
                self.assertTrue((game / "out" / paths[sheet]).is_file())

    @mock.patch("zero_skin_sources.read_archive", Path.read_bytes)
    def test_blank_accessory_and_channel_masks_allow_body_changes(self):
        with tempfile.TemporaryDirectory() as temp:
            game = Path(temp)
            side = game / "side"
            side.mkdir()
            (side / "army.lvl").write_bytes(ucfb(*(self.package(f"p{i}", i, i + 1) for i in range(3))))
            prepared = {"army/scout": {"model": "old", "base": "soldier", "props": {}, "package": "p0"}}
            sources = SkinSources(game, game / "out", [])
            props = {("scout", "geometryname"): "CoAt", ("scout", "geometryaddon"): "rep_addon_blank",
                     ("scout", "overridetexture"): " SHIRT ", ("scout", "overridetexture2"): "absent"}
            for channel in range(3):
                package = f"p{channel}"
                prepared["army/scout"]["package"] = package
                scope = sources.scope(tuple(side_reads({}, [("side/army.lvl", package)])))
                look = skins.resolve_look(sources, scope, prepared, props)
                self.assertEqual(look["army/scout", "geometryaddon"], skins.Asset("", "look"))
                self.assertEqual(look["army/scout", "geometryname"].status, "look")
                self.assertEqual(("army/scout", "overridetexture") in look, channel == 1)
                self.assertEqual(("army/scout", "overridetexture2") in look, channel == 2)
                if channel == 1:
                    self.assertEqual(look["army/scout", "overridetexture"].key, sources.texture(scope, "shirt"))
                if channel == 2:
                    self.assertEqual(look["army/scout", "overridetexture2"].value, "")
                self.assertEqual(len(sources.problems), int(channel == 2))

            props["scout", "geometryaddon"] = "Coat"
            props["scout", "addonattachjoint"] = "DummyRoot"
            look = skins.resolve_look(sources, scope, prepared, props)
            addon = look["army/scout", "geometryaddon"]
            self.assertEqual(addon.status, "look")
            self.assertTrue((game / "out/actors" / f"{addon.key}.json").is_file())
            self.assertEqual(look["army/scout", "addonattachjoint"], "DummyRoot")
            props["scout", "geometryaddon"] = "missing"
            look = skins.resolve_look(sources, scope, prepared, props)
            self.assertEqual(look["army/scout", "geometryaddon"].status, "ignored")
            self.assertEqual(look["army/scout", "geometryname"].status, "look")
            self.assertNotIn(("army/scout", "addonattachjoint"), look)
            self.assertIn("missing accessory", sources.problems[-1])

    def test_two_addons_with_the_same_class_keep_independent_properties(self):
        with tempfile.TemporaryDirectory() as temp:
            for side in ("army", "a__army", "b__army"):
                path = Path(temp) / "sides" / side
                path.mkdir(parents=True)
                units = {"Scout": {"base": "soldier", "model": side}}
                (path / "units.json").write_text(json.dumps({"units": units}))
            prepared = skins.prepared_classes([temp])
            self.assertEqual(prepared["b__army/scout"]["model"], "b__army")
            self.assertEqual(prepared["a__army/scout"]["model"], "a__army")
            self.assertEqual(prepared["army/scout"]["model"], "army")


class SetsOfChoicesAreSizedFirst(unittest.TestCase):
    def test_the_count_is_that_of_the_sets_made(self):
        import itertools
        for sizes in [(2, 2), (3, 2, 4), (2, 2, 2, 2)]:
            options = [[None] + list(range(n - 1)) for n in sizes]
            made = [p for p in itertools.product(*options) if sum(x is not None for x in p) > 1]
            self.assertEqual(skins.combo_count(options), len(made), sizes)

    def test_too_many_sets_are_never_made(self):
        # Twenty-five on/off groups changing the same class: millions of sets, refused at once.
        groups = [{"id": f"g{n}", "default": "off", "choices": [flag_choice("off"), flag_choice("on", f"f{n}")]}
                  for n in range(25)]
        by_id = {g["id"]: g for g in groups}
        default_id = {g["id"]: "off" for g in groups}
        problems = []
        with mock.patch("itertools.product", side_effect=AssertionError("made")):
            self.assertEqual(skins.plan_combos([[g["id"] for g in groups]], by_id, default_id, 256, problems), [])
        self.assertIn("33554406 sets of choices", problems[0])
        # Clusters within the limit each, past it together: the later is read choice by choice.
        clusters = [["g0", "g1", "g2"], ["g3", "g4", "g5"]]
        problems = []
        combos = skins.plan_combos(clusters, by_id, default_id, 6, problems)
        self.assertEqual(len(combos), 4)
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("g3 + g4 + g5"))

    def test_missions_are_replayed_a_few_at_a_time_with_their_campaign(self):
        missions = [{"key": f"harbour{n}_con", "archive": "mission.lvl", "script": f"harbour{n}_con", "campaign": n == 3}
                    for n in range(skins.MISSION_BATCH + 3)]
        specs = []

        def tool(argv, **_):
            spec = json.loads(Path(argv[-1]).read_text(encoding="utf-8"))
            specs.append(spec)
            runs = [run(m["id"], c["id"], {}) for m in spec["missions"] for c in spec["configurations"]]
            return subprocess.CompletedProcess(argv, 0, json.dumps({"runs": runs}), "")

        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 2 * skins.MISSION_BATCH), \
                mock.patch.object(skins, "script_tool", return_value=Path(sys.executable)), \
                mock.patch.object(skins, "script_tool_args", return_value=[]), \
                mock.patch.object(skins.subprocess, "run", side_effect=tool), \
                mock.patch.object(skins, "step_progress") as progress:
            runs = skins.replay(missions, [("user_script_9", Path(temp) / "user_script_9.lvl")],
                                [("base", ["cw.lvl"]), ("army=red", ["cw.lvl", "red.txt"])], Path(temp), "first", (0.1, 0.5),
                                jobs=1)
        self.assertEqual(progress.call_count, 2)
        self.assertAlmostEqual(progress.call_args_list[0].args[0], 0.1 + 0.4 * skins.MISSION_BATCH / len(missions))
        self.assertAlmostEqual(progress.call_args_list[1].args[0], 0.5)
        self.assertEqual(len(runs), 2 * len(missions))
        self.assertEqual(specs[0]["present"], ["cw.lvl"])
        self.assertEqual(specs[0]["configurations"], [{"id": "base", "present": []},
                                                     {"id": "army=red", "present": ["red.txt"]}])
        self.assertEqual([len(s["missions"]) for s in specs], [skins.MISSION_BATCH, 3])
        self.assertEqual([m["campaign"] for s in specs for m in s["missions"]].count(True), 1)
        # The recorder opens it, so it keeps this machine's own spelling: a long Windows path takes no other.
        self.assertEqual(specs[0]["userScripts"][0]["archive"], str(Path(temp) / "user_script_9.lvl"))


def replay_missions(count):
    return [{"key": f"harbour{i}_con", "archive": "mission.lvl", "script": f"harbour{i}_con"}
            for i in range(count)]


def ok_tool(spec, argv):
    runs = [run(m["id"], c["id"], {("scout", "geometryname"): f"scout_{c['id']}"})
            for m in spec["missions"] for c in spec["configurations"]]
    return subprocess.CompletedProcess(argv, 0, json.dumps({"runs": runs}), "")


def tool_of(behave, calls=None):
    def tool(argv, **_):
        spec = json.loads(Path(argv[-1]).read_text(encoding="utf-8"))
        if calls is not None:
            calls.append(spec)
        return behave(spec, argv)
    return tool


class ReplaysFinishOrFailPlainly(unittest.TestCase):
    def recorded(self, behave, missions, configurations, temp, jobs=2, calls=None, stalls=None):
        with mock.patch.object(skins, "script_tool", return_value=Path(sys.executable)), \
                mock.patch.object(skins, "script_tool_args", return_value=[]), \
                mock.patch.object(skins.subprocess, "run", side_effect=tool_of(behave, calls)):
            return skins.replay_recorded(missions, [("user_script_9", Path(temp) / "user_script_9.lvl")],
                                         configurations, Path(temp), "first", (0., 1.), jobs=jobs, stalls=stalls)

    def test_a_wedged_mission_is_retried_once_then_fails_the_step_naming_it(self):
        alone_attempts = []

        def behave(spec, argv):
            if any(m["id"] == "harbour2_con" for m in spec["missions"]):
                if len(spec["missions"]) == 1:
                    alone_attempts.append(1)
                raise subprocess.TimeoutExpired(argv, 1)
            return ok_tool(spec, argv)

        configurations = [("base", ["cw.lvl"]), ("army=red", ["cw.lvl", "red.txt"])]
        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 4):
            with self.assertRaises(RuntimeError) as caught:
                self.recorded(behave, replay_missions(5), configurations, temp, jobs=3)
        self.assertIn("harbour2_con", str(caught.exception))
        self.assertIn("did not finish", str(caught.exception))
        self.assertEqual(len(alone_attempts), 2, "the isolated mission is retried once alone")

    def test_a_wedged_mission_that_recovers_on_retry_is_read(self):
        attempts = []

        def behave(spec, argv):
            if [m["id"] for m in spec["missions"]] == ["harbour2_con"]:
                attempts.append(1)
                if len(attempts) == 1:
                    raise subprocess.TimeoutExpired(argv, 1)
            elif any(m["id"] == "harbour2_con" for m in spec["missions"]):
                raise subprocess.TimeoutExpired(argv, 1)
            return ok_tool(spec, argv)

        configurations = [("base", ["cw.lvl"]), ("army=red", ["cw.lvl", "red.txt"])]
        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 4):
            out, failed, _ = self.recorded(behave, replay_missions(5), configurations, temp, jobs=1)
        self.assertIn(("harbour2_con", "army=red"), out)
        self.assertFalse(failed)

    def test_one_worker_with_the_bad_mission_first_fails_naming_it(self):
        calls = []

        def behave(spec, argv):
            if any(m["id"] == "harbour0_con" for m in spec["missions"]):
                raise subprocess.TimeoutExpired(argv, 1)
            return ok_tool(spec, argv)

        # One batch of every mission, as the missions-alone pass makes: splitting it
        # must not count as three failed batches and give up on the wrong reason.
        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 512):
            with self.assertRaises(RuntimeError) as caught:
                self.recorded(behave, replay_missions(9), [("base", ["cw.lvl"])], temp, jobs=1, calls=calls)
        self.assertIn("harbour0_con", str(caught.exception))
        self.assertLessEqual(len(calls), 8)

    def test_a_recorder_that_never_finishes_fails_the_step_plainly(self):
        calls = []

        def behave(spec, argv):
            raise subprocess.TimeoutExpired(argv, 1)

        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 4):
            with self.assertRaises(RuntimeError) as caught:
                self.recorded(behave, replay_missions(9), [("base", ["cw.lvl"])], temp, jobs=1, calls=calls)
        self.assertIn("did not finish", str(caught.exception))
        self.assertLessEqual(len(calls), 6, "a wedged recorder is given up on, not retried all night")

    def test_the_steps_total_limit_fails_plainly_without_running_the_recorder(self):
        import time
        calls = []
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(RuntimeError) as caught:
                self.recorded(ok_tool, replay_missions(2), [("base", ["cw.lvl"])], temp,
                              stalls=skins._Stalls(time.monotonic() - 1), calls=calls)
        self.assertIn("second limit", str(caught.exception))
        self.assertEqual(calls, [])

    def test_configurations_with_the_same_files_replay_once(self):
        calls = []
        configurations = [("base", ["cw.lvl"]), ("army=red", ["cw.lvl", "red.txt"]),
                          ("coat=red", ["red.txt", "cw.lvl"])]
        with tempfile.TemporaryDirectory() as temp:
            out, failed, _ = self.recorded(ok_tool, replay_missions(2), configurations, temp, calls=calls)
        seen = [c["id"] for spec in calls for c in spec["configurations"]]
        self.assertEqual(sorted(set(seen)), ["army=red", "base"])
        self.assertEqual(out[("harbour0_con", "coat=red")].properties,
                         out[("harbour0_con", "army=red")].properties)
        self.assertFalse(failed)

    def test_parallel_batches_read_the_same_as_one_at_a_time(self):
        configurations = [("base", ["cw.lvl"])] + [(f"army={i}", ["cw.lvl", f"{i}.txt"]) for i in range(5)]
        with tempfile.TemporaryDirectory() as temp, \
                mock.patch.object(skins, "REPLAYS_PER_BATCH", 12):
            one = self.recorded(ok_tool, replay_missions(7), configurations, temp, jobs=1)
            fractions = []
            with mock.patch.object(skins, "step_progress", side_effect=fractions.append):
                many = self.recorded(ok_tool, replay_missions(7), configurations, temp, jobs=4)
        self.assertEqual(one, many)
        self.assertEqual(fractions, sorted(fractions))
        self.assertEqual(fractions[-1], 1.0)
        self.assertGreater(len(fractions), 1, "progress lands as batches finish, not only at the end")


class FailedReplaysAreNeverChanges(unittest.TestCase):
    RED = {("scout", "geometryname"): "scout_red"}

    def replays(self):
        alone, _, _ = skins.recorded([run("harbour_con", "mission", {}), run("dock_con", "mission", {}),
                                      run("pier_con", "mission", error="no such world")])
        runs, failed, errors = skins.recorded([
            run("harbour_con", "base", self.RED),
            run("harbour_con", "coat=blue", error="attempt to index a nil value"),
            run("harbour_con", "coat=green", same="coat=blue"),
            run("harbour_con", "coat=plain", {}),
            run("dock_con", "base", error="attempt to call a nil value"),
            run("dock_con", "coat=blue", {("scout", "geometryname"): "scout_blue"}),
            run("pier_con", "base", self.RED),
        ])
        return alone, runs, failed, errors

    def test_a_mission_or_choice_whose_replay_failed_is_left_out(self):
        alone, runs, failed, errors = self.replays()
        self.assertIn(("harbour_con", "coat=green"), failed, "the same as a failed run")
        self.assertEqual(len(errors), 2)
        configs = ["base", "coat=blue", "coat=green", "coat=plain"]
        per_mission, skipped = skins.replays_of(["harbour_con", "dock_con", "pier_con"], configs, alone, runs)
        self.assertEqual(skipped, ["dock_con", "pier_con"])
        self.assertEqual(sorted(per_mission["harbour_con"]), ["base", "coat=plain"])

        prepared = {"scout": {"side": "blue", "base": "soldier", "model": "scout", "props": {}}}
        status = skins.rule_status(prepared, {"scout_red", "scout_blue"}, {})
        entries, sets, missions, works = skins.mission_records(per_mission, configs, prepared, status, {"coat": "player-choice"})
        self.assertEqual(sorted(missions["harbour_con"]["choices"]), ["coat=plain"])
        self.assertEqual(works, {"coat=plain"}, "a failed choice never wipes the defaults' look")

    def test_the_problems_reach_the_preparation(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "skins" / "pack"
            problems = [f"problem {n}" for n in range(skins.PROBLEM_LIMIT + 5)]
            groups = [{"id": "coat", "default": "red", "choices": [flag_choice("red", "red"), flag_choice("blue", "blue")]}]
            skins.write_rules(out, {}, [("user_script_9", Path(temp))], groups, {"coat": "player-choice"}, {}, [], [],
                              {}, {}, set(), [("coat=blue", {"coat": groups[0]["choices"][1]})], problems)
            listed = skins.problems_of(Path(temp), "pack")
        self.assertEqual(len(listed), skins.PROBLEM_LIMIT + 1)
        self.assertEqual(listed[0], "Class looks: problem 0")
        self.assertEqual(listed[-1], "Class looks: and 5 more")


class WhatIsShownAndWhatIsNotRead(unittest.TestCase):
    def test_a_set_of_choices_that_shows_keeps_its_choices_and_other_actions_stay(self):
        groups = [{"id": "coat", "default": "red", "choices": [flag_choice("red"), flag_choice("blue", "b"), flag_choice("loud", other=True)]},
                  {"id": "hat", "default": "none", "choices": [flag_choice("none"), flag_choice("tall", "t")]}]
        singles = [("coat=blue", {"coat": groups[0]["choices"][1]}), ("coat=loud", {"coat": groups[0]["choices"][2]}),
                   ("hat=tall", {"hat": groups[1]["choices"][1]})]
        hidden, choices = skins.hidden_of(groups, singles, {"coat=blue", "hat=tall"})
        self.assertEqual((hidden, choices), ([], {}), "a choice with a sound of its own is never hidden")
        hidden, choices = skins.hidden_of(groups, singles, set())
        self.assertEqual((hidden, choices), (["hat"], {"coat": ["blue"]}))
        # A default naming no choice is the first one, as everywhere.
        self.assertEqual(skins.default_choice({"default": "gone", "choices": [{"id": "a"}, {"id": "b"}]})["id"], "a")
        self.assertFalse(skins.plain_id("a=b") or skins.plain_id("a&b") or skins.plain_id(""))

    def test_cancelled_combo_suppresses_singles_and_a_passenger_earns_no_credit(self):
        prepared = {"scout": {"base": "soldier", "model": "grey", "props": {}}}
        status = skins.rule_status(prepared, {"red"}, {"blue": "blue.png"})
        self.assertEqual(status("scout", "geometryaddon", "rep_addon_blank"), "look")
        self.assertEqual(status("scout", "overridetexture", "blue "), "look")
        self.assertEqual(skins.applied({("scout", "geometryaddon"): ("", "look")}, prepared), {})
        red = {("scout", "geometryname"): "red"}
        ids = ["base", "a=on", "b=on", "c=on", "a=on&b=on", "a=on&c=on", "b=on&c=on"]
        replayed = dict(zip(ids, [{}, red, {}, {}, {}, red]))
        status = skins.rule_status(prepared, {"red"}, {})
        _, sets, missions, works = skins.mission_records({"yard": replayed}, ids, prepared, status, {})
        combos = missions["yard"]["combos"]
        self.assertEqual(sets[combos["a=on&b=on"]], [])
        self.assertNotIn("b=on&c=on", combos)
        self.assertEqual(works, {"a=on", "b=on"})

    def test_vehicle_notice_is_a_postload_play_rule_and_a_switch_can_remove_it(self):
        def record(cid, radii):
            row = run("space", cid, {("@mission", "aivehiclenotifyradius"): 999})
            calls = row["manifest"]["calls"]
            calls.append({"name": "SetAIVehicleNotifyRadius", "phase": "ScriptInit", "args": [100]})
            calls.extend({"name": "SetAIVehicleNotifyRadius", "phase": "ScriptPostLoad", "args": [r]} for r in radii)
            return row
        alone, _, _ = skins.recorded([record("mission", [])])
        runs, _, _ = skins.recorded([record("base", [80, 30]), record("slot=off", [])])
        ids = ["base", "slot=off"]
        self.assertEqual(skins.unread_calls(["space"], ids, alone, runs), [])
        found, _ = skins.replays_of(["space"], ids, alone, runs)
        rules, sets, rows, _ = skins.mission_records(found, ids, {}, skins.rule_status({}, set(), {}), {"slot": "server-choice"})
        self.assertEqual(rules[sets[rows["space"]["base"]][0]], ["@mission", "aivehiclenotifyradius", "30", "play"])
        self.assertIsNone(rules[sets[rows["space"]["choices"]["slot=off"]][0]][2])

    def test_skin_helper_calls_select_the_default_and_disabled_replays_in_order(self):
        mission = run("yard", "mission", calls=[("ChangeSkin", ["Winter"]), ("ChangeSkin", ["Scout"])])
        base = run("yard", "base", {("scout", "geometryname"): "coat"})
        base["manifest"]["calls"].extend(
            {"name": "mission:ChangeSkin", "phase": phase, "args": [name]}
            for phase, name in [("ScriptInit", "Winter"), ("ScriptInit", "Scout"), ("ScriptPostLoad", "Manual")])
        alone, _, _ = skins.recorded([mission])
        replays, _, _ = skins.recorded([base, run("yard", "slot=off")])
        ids = ["base", "slot=off"]
        self.assertEqual(skins.unread_calls(["yard"], ids, alone, replays), [])
        found, _ = skins.replays_of(["yard"], ids, alone, replays)
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            skins.write_rules(out, {}, [], [], {"slot": "server-choice"}, found, ids, [],
                              {"scout": {"base": "soldier", "model": "old", "props": {}}}, {}, {"coat"}, [], [],
                              skin_requests={"yard": replays["yard", "base"].skin_requests})
            data = json.loads((out / "rules.json").read_text())
        row = data["missions"]["yard"]
        self.assertEqual(row["skinRequests"], ["Winter", "Scout"])
        self.assertEqual(data["rules"][data["sets"][row["base"]][0]][2:], ["coat", "look"])
        self.assertIsNone(data["rules"][data["sets"][row["choices"]["slot=off"]][0]][2])

    def test_other_calls_the_scripts_make_are_named(self):
        hero = ("SetHeroClass", [1, "hero_a"])
        alone, _, _ = skins.recorded([run("harbour_con", "mission", {}, calls=[hero, ("GetWorldName", [])])])
        runs, _, _ = skins.recorded([run("harbour_con", "base", {}, calls=[("SetHeroClass", [1, "hero_b"]),
                                                                          ("AddUnitClass", [1, "extra", 2]),
                                                                          ("uf_updateClassIndex", ["extra"]),
                                                                          ("ScriptCB_IsFileExist", ["x"])])])
        self.assertEqual(skins.unread_calls(["harbour_con"], ["base"], alone, runs), ["AddUnitClass", "SetHeroClass"])
        runs, _, _ = skins.recorded([run("harbour_con", "base", {}, calls=[hero])])
        self.assertEqual(skins.unread_calls(["harbour_con"], ["base"], alone, runs), [])

    def test_a_choice_taking_one_script_out_keeps_the_others(self):
        scripts = [("user_script_4", Path("a.lvl")), ("user_script_5", Path("b.lvl"))]
        disable = {"target": "data/_lvl_pc/user_script_4.lvl", "action": {"kind": "disable"}}
        group = {"id": "extra-script", "scope": "server-choice", "default": "on",
                 "choices": [{"id": "on", "files": []}, {"id": "off", "files": [disable]}]}
        self.assertEqual(skins.script_switches({"options": [group]}, scripts), [(group, "off", scripts[1:])])
        self.assertEqual(skins.script_switches({"options": [dict(group, default="off")]}, scripts), [],
                         "the default choice is the base, never a switch")

    def test_user_scripts_without_choices_are_named_as_not_read(self):
        with tempfile.TemporaryDirectory() as temp:
            script = Path(temp) / "user_script_3.lvl"
            script.write_bytes(b"ucfb\0\0\0\0")
            replaces = {"user_script_3.lvl": str(script)}
            self.assertIn("user_script_3.lvl", skins.unread_scripts({"options": []}, replaces)[0])
            spec = {"options": [{"id": "coat", "choices": [flag_choice("red", "r")]}]}
            self.assertEqual(skins.unread_scripts(spec, replaces), [])


if __name__ == "__main__":
    unittest.main()
