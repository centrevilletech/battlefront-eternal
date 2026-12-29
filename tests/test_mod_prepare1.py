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
            self.assertEqual(zero_mod1.side_reads(b"chunk"), ({"qrk"}, {"rep"}))

    def test_classic_battle_keeps_stock_soldiers_beside_an_addons_own(self):
        from types import SimpleNamespace
        game = self.base / "SIDE"
        custom = self.public / "side"
        game.mkdir()
        custom.mkdir(parents=True)
        for name in ("all.lvl", "rep.lvl"):
            (game / name).write_bytes(b"ucfb\x04\0\0\0game")
            (custom / name).write_bytes(b"ucfb\x04\0\0\0mine")
        joined = self.public / "joined"
        zero_mod1.join_shared_sides({"all"}, self.base, [SimpleNamespace(root=self.public)], joined)
        self.assertEqual((joined / "all.lvl").read_bytes(), b"ucfb\x08\0\0\0gamemine")
        self.assertFalse((joined / "rep.lvl").exists())

    def test_the_library_armies_are_those_with_units(self):
        write_json(self.base / "sides/rep/units.json", {"units": {"rep_inf": {}}})
        write_json(self.base / "sides/cor/units.json", {"units": {}})
        self.assertEqual(zero_mod1.library_sides(self.base), {"rep"})

    def test_only_a_doubled_side_archive_folder_is_collapsed(self):
        targets = {"side/side/all.lvl": "wrapped", "side/side/cis.lvl": "wrapped-cis",
                   "side/cis.lvl": "direct", "side/side/readme.txt": "text", "sound/sound/a.lvl": "bank"}
        self.assertEqual(zero_mod1.normalized_replacements(targets), {
            "side/all.lvl": "wrapped", "side/cis.lvl": "direct",
            "side/side/readme.txt": "text", "sound/sound/a.lvl": "bank"})

    def test_missing_auxiliary_side_is_reported_but_playable_armies_stay_required(self):
        entry = {"id": "abc", "eras": {"gcw": {"teams": ["all", "imp"]}}}
        setup = {"sides": ["all", "imp", "rebels", "local", "ships"],
                 "teams": {"3": {"classes": [["local_inf_guard", 2]]}}}
        path = self.public / "ships.lvl"
        path.parent.mkdir()
        path.touch()
        problems = []
        with mock.patch.object(zero_mod1, "mission_setup", return_value=setup), \
                mock.patch.object(zero_mod1.zero_addon, "side_archive", side_effect=lambda side, game: game / f"{side}.lvl"):
            planned = zero_mod1.battle_sides(entry, {"abca": b"script"}, self.public, problems)
        self.assertEqual(planned, ["all", "imp", "local", "ships"])
        self.assertEqual(problems, ["abc: skipped missing auxiliary archive SIDE/rebels.lvl"])

    def test_a_choice_of_armies_for_an_addon_does_not_replace_stock_missions(self):
        from types import SimpleNamespace
        self.public.mkdir()
        path = self.public / "mission.lvl"
        path.write_bytes(b"active")
        alternative = self.public / "alternate.lvl"
        alternative.write_bytes(b"variant")
        addon = SimpleNamespace(root=self.public)
        scripts = {b"active": {"abc1a": b"a"}, b"variant": {"abc1a": b"b"}}
        with mock.patch.object(zero_mod1, "mission_scripts", side_effect=scripts.get):
            self.assertTrue(zero_mod1.addon_mission_variant(alternative, [addon]))
            scripts[b"variant"]["hot1i"] = b"h"
            self.assertFalse(zero_mod1.addon_mission_variant(alternative, [addon]))

    def test_separate_infantry_archive_supplies_the_fielded_army(self):
        stock = self.base / "SIDE"
        stock.mkdir()
        (stock / "imp.lvl").write_bytes(b"ucfb\x04\0\0\0game")
        custom = self.public / "Side"
        custom.mkdir(parents=True)
        (custom / "imperials.lvl").write_bytes(b"ucfb\x04\0\0\0mine")
        folder = self.public / "joined"
        own = {"imperials"}
        setup = {"sides": ["imp", "imperials"], "teams": {
            "1": {"name": "Empire", "classes": [["imp_inf_guard", 3]]}}}
        with mock.patch.object(zero_mod1, "mission_setup", return_value=setup), \
                mock.patch("zero_odf.entity_classes", return_value={"imp_inf_guard": {}}):
            zero_mod1.join_army_parts(self.public, self.base, folder, own, [b"script"])
        self.assertEqual(own, {"imperials", "imp"})
        self.assertEqual((folder / "imp.lvl").read_bytes(), b"ucfb\x08\0\0\0gamemine")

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

    def test_a_stopped_run_starts_over_when_the_library_gains_a_class_of_a_replaced_army(self):
        """A resumed run must end as a clean one does: a replaced army keeps the library's classes too."""
        army = write_json(self.base / "sides/gam/units.json", {"units": {"gam_inf_guard": {}}})
        key = lambda sides=("gam",): zero_mod1.resume_key({}, {}, set(), set(), set(), [], sides, self.base)
        first, other = key(), key(())
        self.assertEqual(key(), first, "the same inputs go on")
        write_json(army, {"units": {"gam_inf_guard": {}, "gam_inf_new": {}}})
        self.assertNotEqual(key(), first)
        self.assertEqual(key(()), other, "a mod that leaves the army alone goes on")
        write_json(army, {"units": {"gam_inf_Guard": {}}})
        self.assertNotEqual(key(), first, "the spelling becomes a key in the prepared units")

    def test_interrupted_writes_do_not_join_the_finished_files(self):
        folder = self.public / "audio" / "voice"
        folder.mkdir(parents=True)
        for name in (".bfe-bank-" + "a" * 32 + ".part", "voice.bin.123.part", "bank.bin", "keep.part"):
            (folder / name).write_bytes(b"data")
        zero_mod1.discard_interrupted_writes(self.public)
        self.assertEqual(sorted(p.name for p in folder.iterdir()), ["bank.bin", "keep.part"])

    def test_the_notes_say_what_a_battle_leaves_out_and_where(self):
        def world(map_id, root, **changes):
            mission = {"sides": ["gam"], "pools": changes.pop("pools", {}),
                       "teams": {"1": {"classes": [["gam_inf_Guard", 4]]}, "2": {"classes": [[changes.pop("second", "gam_inf_guard"), 4]]},
                                 "3": {"classes": [["gam_inf_none", 1]]}}}
            write_json(root / "maps" / map_id / "map.json", {"missions": {map_id + "c": {"mission": mission}}, "spawns": {"a": [], "b": [1]},
                                                             "commandPosts": [{"spawnPath": changes.pop("path", "b")}]})
        write_json(self.base / "sides/gam/units.json", {"units": {"gam_inf_guard": {}, "gam_inf_gone": {}}})
        write_json(self.public / "sides/gam/units.json", {"units": {"gam_inf_guard": {}}})
        write_json(self.public / "common/shell/shell.json", {"maps": [{"id": "qq1", "name": "QUARRY"}]})
        world("qq1", self.public, pools={"mine": 500}, path="a")
        world("qq2", self.base, second="gam_inf_gone", pools={"mine": 500}, path="a")
        world("qq3", self.public, pools={"mine": 200, "powerupitem": 56})
        with mock.patch.object(zero_mod1, "PUBLIC", self.public):
            self.assertEqual(zero_mod1.battle_notes(self.base, {"qq1", "qq3"}, ["gam"]), [
                "Mines and pickups at once are limited to 128 each: QUARRY.",
                "Soldiers the mod's armies leave out are not offered: STOCK.",
                "Command posts without a spawn point are passed over for a first spawn: QUARRY."])
            self.assertEqual(zero_mod1.battle_notes(self.base, {"qq3"}, []), [])

    def test_prepared_mod_and_base_library_contain_no_host_paths(self):
        """Walk prepared outputs of both an invented mod and an invented base library
        and assert no prepared file leaks the preparing machine's temp root or home folder."""
        import os
        import struct
        import zero_ai
        import zero_ai_classes
        import zero_shell
        from zero_hash import fnv1a

        def chunk(tag, *parts):
            body = b"".join(parts)
            raw_tag = tag.encode("latin-1") if isinstance(tag, str) else struct.pack("<I", tag)
            out = raw_tag + struct.pack("<I", len(body)) + body
            return out + b"\0" * (-len(out) % 4)

        def ucfb(*sections):
            return chunk("ucfb", *sections)

        def bink(size=200):
            head = b"BIKi" + struct.pack("<10I", size - 8, 30, 1000, 0, 800, 600, 2997, 100, 0, 0)
            return head + b"\x55" * (size - len(head))

        def mvs(movies):
            words = [fnv1a("Name"), fnv1a("shell"), fnv1a("NumSegments"), len(movies), fnv1a("SegmentInfo")]
            for name, data, padding in movies:
                words += [fnv1a("Segment"), fnv1a("Name"), name, fnv1a("Length"), len(data), fnv1a("Padding"), padding,
                          fnv1a("SegmentEnd")]
            info = chunk(fnv1a("Info"), struct.pack(f"<{len(words)}I", *words))
            body = b"".join(data + b"\0" * padding for _, data, padding in movies)
            return ucfb(info, chunk(fnv1a("Data"), body))

        world_lvl = ucfb(chunk("wrld", chunk("NAME", b"qq1\0")))
        side_lvl = ucfb(chunk("entc", chunk("BASE", b"soldier\0"), chunk("TYPE", b"qrk_inf\0")))
        movie_mvs = mvs([(fnv1a("qq1fly"), bink(), 0)])
        sentinel = "bfe_host_sentinel_dir"

        def assert_tree_clean(tree_root, forbidden):
            files = sorted(p for p in tree_root.rglob("*") if p.is_file())
            self.assertTrue(files, f"expected prepared files under {tree_root}")
            for file_path in files:
                text = file_path.read_bytes().decode("utf-8", errors="ignore")
                for marker in forbidden:
                    if marker:
                        self.assertNotIn(
                            marker, text,
                            f"{file_path.relative_to(tree_root)} leaked host path marker {marker!r}",
                        )

        with tempfile.TemporaryDirectory(prefix=f"{sentinel}_") as tmp:
            root = Path(tmp).resolve()
            home_str = str(Path.home().resolve())
            forbidden = [sentinel, str(root), root.as_posix(), home_str, Path.home().resolve().as_posix()]

            # 1. Invented base 2004 library preparation outputs.
            game = root / "Game" / "GameData" / "Data" / "_LVL_PC"
            (game / "BB1").mkdir(parents=True)
            (game / "SIDE").mkdir(parents=True)
            (game / "Movies").mkdir(parents=True)
            (game / "BB1" / "bb1.lvl").write_bytes(world_lvl)
            (game / "SIDE" / "rep.lvl").write_bytes(side_lvl)
            (game / "Movies" / "shell.mvs").write_bytes(movie_mvs)

            base_pub = root / "base_prepared"
            with mock.patch.object(zero_ai, "GAME", game), mock.patch.object(zero_ai_classes, "GAME", game), mock.patch.object(zero_ai_classes, "SHARED", []):
                zero_ai.export_map("bb1", archive=game / "BB1" / "bb1.lvl", out=base_pub / "maps")
                zero_ai_classes.extract("rep", archive=game / "SIDE" / "rep.lvl", out_path=base_pub / "sides" / "rep" / "ai.json")
            base_idx = zero_shell.movie_index(movie_mvs)
            zero_shell.write_movie_index({"qq1fly": {**base_idx[0], "file": "qq1fly.bik"}}, game=game, public=base_pub)
            assert_tree_clean(base_pub, forbidden)

            # 2. Invented 2004 mod prepared in two differently-named user profiles.
            snapshots = []
            for profile in ("user_alpha", "user_beta"):
                addon = root / profile / "mods" / "invented-mod" / "source" / "wrap" / "qq1"
                mod_lvl = addon / "Data" / "_lvl_pc" / "qq1" / "qq1.lvl"
                mod_side = addon / "Data" / "_lvl_pc" / "Side" / "qrk.lvl"
                mod_mvs = addon / "Data" / "_lvl_pc" / "Movies" / "qq1.mvs"
                for p in (mod_lvl, mod_side, mod_mvs):
                    p.parent.mkdir(parents=True, exist_ok=True)
                (addon / "addme.script").write_bytes(b"ucfb")
                mod_lvl.write_bytes(world_lvl)
                mod_side.write_bytes(side_lvl)
                mod_mvs.write_bytes(movie_mvs)

                mod_pub = root / profile / "mod_prepared"
                with mock.patch.dict(os.environ, {"BFE_MOD_ADDONS": str(addon)}), \
                        mock.patch.object(zero_ai, "GAME", game), \
                        mock.patch.object(zero_ai_classes, "GAME", game), \
                        mock.patch.object(zero_ai_classes, "SHARED", []):
                    zero_ai.export_map("qq1", archive=mod_lvl, out=mod_pub / "maps")
                    zero_ai_classes.extract("qrk", archive=mod_side, out_path=mod_pub / "sides" / "qrk" / "ai.json")
                    mod_idx = zero_shell.movie_index(movie_mvs)
                    zero_shell.write_movie_index(
                        {"qq1fly": {**mod_idx[0], "file": "qq1fly.bik", "archive": str(mod_mvs)}},
                        game=game, public=mod_pub,
                    )
                zero_mod1.write_root_catalog(mod_pub, self.base, [{"id": "qq1", "name": "QUARRY", "fly": "movies/qq1fly.webm", "eras": {}}])
                write_json(mod_pub / "audio/index.json", {"maps": {"qq1": "qq2cw"}, "missions": {"qq1c": "qq2cw"}})
                zero_mod1.write_root_sound_index(mod_pub, self.base)

                assert_tree_clean(mod_pub, forbidden)
                snapshots.append({
                    p.relative_to(mod_pub).as_posix(): p.read_bytes()
                    for p in sorted(mod_pub.rglob("*")) if p.is_file()
                })
            self.assertEqual(snapshots[0], snapshots[1], "two machines/profiles preparing the same mod must get identical files")


if __name__ == "__main__":
    unittest.main()
