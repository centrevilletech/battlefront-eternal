"""Keep the synthetic room independent of the installed games and the user's profile."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[1] / "tools"
sys.path.insert(0, str(TOOLS))
from zero_shell import movie_index

spec = importlib.util.spec_from_file_location("platform_smoke_native", TOOLS / "platform-smoke-native.py")
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)


class PlatformSmokeTests(unittest.TestCase):
    def test_menu_opens_an_empty_private_archive_without_touching_saved_movies(self):
        with tempfile.TemporaryDirectory() as name:
            parent = Path(name)
            installed = parent / "installed" / "Movies" / "shell.mvs"
            installed.parent.mkdir(parents=True)
            installed.write_bytes(b"existing movie archive")
            root = parent / "temporary profile"
            with patch.dict(os.environ, BFE_GAME_DIR=str(installed.parents[1])):
                env = smoke.smoke_environment(root, root / "profile")
                self.assertEqual(os.environ["BFE_GAME_DIR"], str(installed.parents[1]))
            archive = Path(env["BFE_GAME_DIR"]) / "Movies" / "shell.mvs"
            self.assertTrue(archive.is_relative_to(root))
            self.assertEqual(archive.read_bytes()[:4], b"ucfb")
            self.assertEqual(movie_index(archive.read_bytes()), [])
            self.assertEqual(installed.read_bytes(), b"existing movie archive")

    def test_profile_renderer_and_mesa_cache_are_private_to_the_run(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            profile = root / "profile"
            with patch.dict(os.environ, BFE_USER_DATA_DIR="existing", BFE_RENDERER="openxr",
                            XDG_CONFIG_HOME="personal", MESA_SHADER_CACHE_DIR="shared"):
                env = smoke.smoke_environment(root, profile)
                self.assertEqual(os.environ["BFE_RENDERER"], "openxr")
            self.assertNotIn("BFE_RENDERER", env)
            self.assertEqual(Path(env["BFE_USER_DATA_DIR"]), profile)
            self.assertEqual(Path(env["XDG_CONFIG_HOME"]), root)
            self.assertEqual(Path(env["MESA_SHADER_CACHE_DIR"]), root)


if __name__ == "__main__":
    unittest.main()
