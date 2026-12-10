"""A mod's user scripts read as class rules (tools/zero_mod_skins.py): paths that stay in their
folders, sets of choices sized before they are made, failed replays never read as changes, and
what is not read listed for the player. Nothing retail: every mission, class and option here is
invented."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import extract  # noqa: E402
import zero_mod_skins as skins  # noqa: E402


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
        self.assertEqual(skins.side_path("SIDE\\SkinChanger\\Coats.lvl;harbour"), "side/skinchanger/coats.lvl")
        self.assertEqual(skins.side_path("side\\rep.lvl"), "side/rep.lvl")
        for bad in ["side\\..\\..\\other.lvl", "\\side\\rep.lvl", "/side/rep.lvl", "c:side\\rep.lvl",
                    "dc:side\\rep.lvl", "side\\\\rep.lvl", "side\\.\\rep.lvl", "sound\\harbour.lvl", "side\\rep.txt"]:
            self.assertIsNone(skins.side_path(bad), bad)
        self.assertEqual(skins.side_sources([["side\\rep.lvl", "side\\..\\x.lvl", "side\\skinchanger\\a.lvl"]]),
                         ["side/skinchanger/a.lvl", "side/rep.lvl"])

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
                mock.patch.object(skins, "script_tool", return_value=Path(sys.executable)), \
                mock.patch.object(skins, "script_tool_args", return_value=[]), \
                mock.patch.object(skins.subprocess, "run", side_effect=tool):
            runs = skins.replay(missions, [("user_script_9", Path(temp) / "user_script_9.lvl")],
                                [("base", [])], Path(temp), "first")
        self.assertEqual(len(runs), len(missions))
        self.assertEqual([len(s["missions"]) for s in specs], [skins.MISSION_BATCH, 3])
        self.assertEqual([m["campaign"] for s in specs for m in s["missions"]].count(True), 1)
        self.assertNotIn("\\", specs[0]["userScripts"][0]["archive"])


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

    def test_names_differing_in_case_keep_the_first_archives(self):
        self.assertEqual(skins.fold_first({"Rep_Scout": "first", "rep_scout": "second"}), {"rep_scout": "first"})

    def test_other_calls_the_scripts_make_are_named(self):
        hero = ("SetHeroClass", [1, "hero_a"])
        alone, _, _ = skins.recorded([run("harbour_con", "mission", {}, calls=[hero, ("GetWorldName", [])])])
        runs, _, _ = skins.recorded([run("harbour_con", "base", {}, calls=[("SetHeroClass", [1, "hero_b"]),
                                                                          ("AddUnitClass", [1, "extra", 2]),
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
