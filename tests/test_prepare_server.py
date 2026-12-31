"""Dedicated server libraries can contain either game or both games."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import prepare_server as server


class ServerLibrary(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        # The tool answers with resolved paths; macOS keeps the temporary folder behind a link
        # (/var -> /private/var), so the expected paths are resolved too.
        self.root = Path(temporary.name).resolve()
        self.retail = self.root / "owned"
        self.data = self.root / "prepared"
        self.retail.mkdir()
        self.versions = json.loads((server.TOOLS / "content-version.json").read_text())

    def install(self, family, path):
        game = path / "GameData"
        game.mkdir(parents=True)
        (game / server.PROFILES[family].program_name).touch()
        return path

    def receipt(self, family, path):
        (path / "maps").mkdir(parents=True, exist_ok=True)
        if family == server.SWBF1:
            (path / ".prepare.json").write_text(json.dumps({"mapImportVersion": self.versions["maps"], "failed": [], "complete": False}))
        else:
            import zero_outputs2 as products
            for relative in ["maps/zz1/map.json", "maps/zz1/geom.bin", "maps/zz1/hud/catalog.json",
                             "common/common.json", "firstperson/manifest.json", "firstperson/anims.bin",
                             *products.INTERFACE_RECORDS]:
                product = path / relative
                product.parent.mkdir(parents=True, exist_ok=True)
                product.write_text("{}")
            outputs = products.inventory(path, standalone=path == self.data)
            outputs["*"] = []
            plan = ["map:zz1", "common"]
            record = products.Receipt(path / ".prepare-swbf2.json", self.retail)
            record.save(swbf2Version=self.versions["swbf2"], complete=True, plan=plan, done=plan, outputs=outputs)
            (path / "missions.json").write_text('{"missions":[]}')

    def test_existing_install_and_mixed_library(self):
        one = self.install(server.SWBF1, self.retail)
        self.assertEqual(server.owned_games(self.retail), {server.SWBF1: one})
        two = self.install(server.SWBF2, self.retail / "swbf2")
        self.assertEqual(server.owned_games(self.retail), {server.SWBF1: one, server.SWBF2: two})
        self.receipt(server.SWBF1, self.data)
        self.assertTrue(server.current(self.data))
        self.assertFalse(server.current(self.data, [server.SWBF1, server.SWBF2]))
        self.receipt(server.SWBF2, self.data / "swbf2/.content")
        self.assertTrue(server.current(self.data, [server.SWBF1, server.SWBF2]))

    def test_games_in_separate_install_folders(self):
        two = self.install(server.SWBF2, self.retail / "Second Game")
        self.assertEqual(server.owned_games(self.retail), {server.SWBF2: two})
        one = self.install(server.SWBF1, self.retail / "Original Game")
        self.assertEqual(server.owned_games(self.retail), {server.SWBF1: one, server.SWBF2: two})

    def test_both_games_need_their_map_upgrade_once(self):
        games = [server.SWBF1, server.SWBF2]
        second = self.data / "swbf2/.content"
        self.receipt(server.SWBF1, self.data)
        self.receipt(server.SWBF2, second)
        one, two = self.data / ".prepare.json", second / ".prepare-swbf2.json"
        current_one, current_two = one.read_bytes(), two.read_bytes()
        two.write_text(json.dumps(dict(json.loads(current_two), mapImportVersion=20, swbf2Version=25)))
        for version in (19, 20):
            one.write_text(json.dumps(dict(json.loads(current_one), mapImportVersion=version)))
            for game in games:
                self.assertFalse(server.current(self.data, [game]))
        one.write_bytes(current_one)
        self.assertTrue(server.current(self.data, [server.SWBF1]))
        self.assertFalse(server.current(self.data, games))
        two.write_bytes(current_two)
        self.assertTrue(server.current(self.data, games, fresh=True))
        self.assertTrue(server.current(self.data, games))

    def test_2004_capes_and_seats_keep_a_previously_prepared_second_game(self):
        self.receipt(server.SWBF2, self.data)
        path = self.data / ".prepare-swbf2.json"
        record = json.loads(path.read_bytes())
        path.write_text(json.dumps(dict(record, muzzleVersion=3, commonVersion=2)))
        self.assertTrue(server.current(self.data, [server.SWBF2]))

    def test_2004_map_upgrade_keeps_2005_server_and_cached_steps(self):
        import zero_outputs2 as products
        self.receipt(server.SWBF2, self.data)
        path = self.data / ".prepare-swbf2.json"
        record = json.loads(path.read_bytes())
        for version, supported in [(16, True), (17, True), (18, True), (19, True), (20, True), (15, False), (999, False), (None, False)]:
            with self.subTest(version=version):
                path.write_text(json.dumps(dict(record, mapImportVersion=version)))
                self.assertEqual(server.current(self.data, [server.SWBF2]), supported)
                resume = products.Receipt(path, self.retail)
                self.assertEqual("map:zz1" in resume.data["done"], supported)

    def test_standalone_second_game_and_stale_receipt(self):
        self.receipt(server.SWBF2, self.data)
        self.assertTrue(server.current(self.data, [server.SWBF2]))
        self.assertFalse(server.current(self.data, [server.SWBF1]))
        (self.data / ".prepare-swbf2.json").write_text('{"family":"swbf2","swbf2Version":0}')
        self.assertFalse(server.current(self.data))

    def test_unfinished_or_failed_second_game_does_not_pass(self):
        self.receipt(server.SWBF2, self.data)
        path = self.data / ".prepare-swbf2.json"
        good = json.loads(path.read_text())
        for change in ({"complete": False}, {"done": ["common"]}, {"failed": ["common"]}, {"skipped": ["map:zz1"]},
                       {"plan": []}, {"outputs": {}}, {"plan": [["map:zz1"]]}, {"commonVersion": 0},
                       {"outputs": {**good["outputs"], "side:unknown": []}},
                       {"outputs": {**good["outputs"], "common": []}}):
            with self.subTest(change=change):
                path.write_text(json.dumps({**good, **change}))
                self.assertFalse(server.current(self.data))
        path.write_text(json.dumps(good))
        (self.data / "maps/zz1/geom.bin").unlink()
        self.assertFalse(server.current(self.data))

    def standalone_upgrade(self):
        self.install(server.SWBF2, self.retail / "Second")
        self.receipt(server.SWBF2, self.data)
        path = self.data / ".prepare-swbf2.json"
        old = json.loads(path.read_text())
        old.update(complete=False, swbf2Version=20)
        path.write_text(json.dumps(old))
        binary = self.root / "bfeserver"
        binary.touch()
        return ["prepare_server.py", "prepare", "--game", str(self.retail), "--data", str(self.data), "--server", str(binary)]

    def test_standalone_second_game_upgrades_in_place_and_keeps_mods(self):
        import zero_outputs2 as products

        args = self.standalone_upgrade()
        saved = self.data / "mods" / "state.json"
        saved.parent.mkdir()
        saved.write_bytes(b"choices")
        def prepare(command, *, env):
            self.assertEqual(Path(env["BFE_CONTENT_DIR"]), self.data)
            self.assertEqual(env["BFE_DEFER_EXTRAS"], "1")
            self.assertNotIn("--core-only", command)
            with patch.dict(server.os.environ, env):
                self.assertNotIn("mods/state.json", [row[0] for rows in products.inventory(self.data).values() for row in rows])
            self.receipt(server.SWBF2, self.data)
            return server.subprocess.CompletedProcess(command, 0)
        with patch.object(sys, "argv", args), patch.object(server.subprocess, "run", side_effect=prepare) as run:
            self.assertEqual(server.main(), 0)
            run.assert_called_once()
        self.assertTrue(server.current(self.data))
        self.assertFalse((self.data / "swbf2").exists())
        self.assertEqual(saved.read_bytes(), b"choices")

    def test_standalone_upgrade_refuses_foreign_files_or_a_second_game_before_writing(self):
        args = self.standalone_upgrade()
        def refuse():
            before = {p: p.read_bytes() for p in self.data.rglob("*") if p.is_file()}
            with patch.object(sys, "argv", args), patch.object(server.subprocess, "run") as run:
                with self.assertRaises(ValueError):
                    server.main()
                run.assert_not_called()
            self.assertEqual({p: p.read_bytes() for p in self.data.rglob("*") if p.is_file()}, before)
        for name in [".prepare.json", "personal.txt", "maps/zz1/other.bin", "missions.json"]:
            with self.subTest(name=name):
                file = self.data / name
                file.write_text("{}")
                refuse()
                file.unlink()
        nested = self.data / "swbf2" / ".content"
        nested.mkdir(parents=True)
        refuse()
        nested.rmdir()
        self.install(server.SWBF1, self.retail / "Original")
        refuse()
        (self.data / ".prepare-swbf2.json").unlink()
        (self.data / ".bfe-family.json").write_text('{"family":"swbf2","format":1}')
        refuse()

    def test_the_server_reads_missions_for_its_own_game(self):
        self.install(server.SWBF1, self.retail / "Original")
        self.install(server.SWBF2, self.retail / "Second")
        binary = self.root / "bfeserver"
        binary.touch()
        args = ["prepare_server.py", "prepare", "--game", str(self.retail), "--data", str(self.data), "--server", str(binary), "--jobs", "2"]
        def prepare(command, *, env):
            family = env["BFE_FAMILY"]
            out = Path(env["BFE_CONTENT_DIR"])
            self.assertEqual(out, self.data if family == server.SWBF1 else self.data / "swbf2/.content")
            if family == server.SWBF2:
                self.assertEqual(env["BFE_DEFER_EXTRAS"], "1")
                self.assertNotIn("--core-only", command)
                self.assertEqual((env["BFE_SCRIPT_TOOL"], env["BFE_SCRIPT_TOOL_ARG"]), (str(binary), "--mission-recorder"))
            else:
                self.assertIn("--core-only", command)
            self.receipt(family, out)
            return server.subprocess.CompletedProcess(command, 0)
        with patch.object(sys, "argv", args), patch.object(server.subprocess, "run", side_effect=prepare) as run:
            self.assertEqual(server.main(), 0)
            self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
