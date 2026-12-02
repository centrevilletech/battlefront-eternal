"""A copy of the game at the root of a drive (a mounted disc, a folder holding Data/_LVL_PC or _LVL_PC directly)
has fewer folders above its _LVL_PC than a Steam install: the tools count none of them."""
import os
from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_paths  # noqa: E402


class InstallRootTests(unittest.TestCase):
    def test_every_layout_finds_the_folder_the_copy_is_installed_in(self):
        root = Path(os.sep)
        for game, install in (
                (root / "games" / "SWBF" / "GameData" / "Data" / "_LVL_PC", root / "games" / "SWBF"),
                (root / "games" / "SWBF" / "GameData" / "data" / "_lvl_pc", root / "games" / "SWBF"),
                (root / "Data" / "_LVL_PC", root),
                (root / "_LVL_PC", root),
                (root / "disc", root / "disc")):
            with self.subTest(game=game):
                self.assertEqual(zero_paths.install_root(game), install)

    def test_a_failure_is_described_for_a_copy_at_the_root_of_a_drive(self):
        import prepare
        Ran = prepare.Ran
        for game in (Path(os.sep) / "_LVL_PC", Path(os.sep) / "Data" / "_LVL_PC",
                     Path(os.sep) / "games" / "SWBF" / "GameData" / "Data" / "_LVL_PC"):
            with self.subTest(game=game), mock.patch.object(prepare, "GAME", game):
                inside = str(zero_paths.install_dir(game) / "SIDE" / "rep.lvl")
                self.assertIn("rep.lvl", prepare.why(Ran(False, [f"cannot read {inside}"], 1)))
                error = FileNotFoundError(2, "No such file or directory", inside)
                self.assertIn("rep.lvl", prepare.plainly(error, "reading the armies"))


if __name__ == "__main__":
    unittest.main()
