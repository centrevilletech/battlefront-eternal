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
        (path / "maps").mkdir(parents=True)
        if family == server.SWBF1:
            (path / ".prepare.json").write_text(json.dumps({"mapImportVersion": self.versions["maps"], "failed": [], "complete": False}))
        else:
            (path / ".prepare-swbf2.json").write_text(json.dumps({"family": family, "swbf2Version": self.versions["swbf2"], "failed": []}))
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

    def test_standalone_second_game_and_stale_receipt(self):
        self.receipt(server.SWBF2, self.data)
        self.assertTrue(server.current(self.data, [server.SWBF2]))
        self.assertFalse(server.current(self.data, [server.SWBF1]))
        (self.data / ".prepare-swbf2.json").write_text('{"family":"swbf2","swbf2Version":0}')
        self.assertFalse(server.current(self.data))

    def test_the_server_reads_missions_for_its_own_game(self):
        self.install(server.SWBF1, self.retail / "Original")
        self.install(server.SWBF2, self.retail / "Second")
        binary = self.root / "bfeserver"
        binary.touch()
        args = ["prepare_server.py", "prepare", "--game", str(self.retail), "--data", str(self.data), "--server", str(binary), "--jobs", "2"]
        def prepare(command, *, env):
            self.assertIn("--core-only", command)
            family = env["BFE_FAMILY"]
            out = Path(env["BFE_CONTENT_DIR"])
            self.assertEqual(out, self.data if family == server.SWBF1 else self.data / "swbf2/.content")
            if family == server.SWBF2:
                self.assertEqual((env["BFE_SCRIPT_TOOL"], env["BFE_SCRIPT_TOOL_ARG"]), (str(binary), "--mission-recorder"))
            self.receipt(family, out)
            return server.subprocess.CompletedProcess(command, 0)
        with patch.object(sys, "argv", args), patch.object(server.subprocess, "run", side_effect=prepare) as run:
            self.assertEqual(server.main(), 0)
            self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
