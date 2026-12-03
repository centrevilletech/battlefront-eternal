import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_movies2  # noqa: E402


class MenuMovies2005(unittest.TestCase):
    def test_only_the_movies_a_backdrop_fade_plays_in_archive_order(self):
        index = [{"hash": h, "offset": 16 * i, "length": 8} for i, h in enumerate((7, 3, 9, 5))]
        config = {
            1: {"fadeIn": 1.0, "fadeOut": 1.0, "segments": [[9, 0]]},
            2: {"fadeIn": 0.0, "fadeOut": 0.2, "segments": [[3, 0]]},  # a campaign transition
            4: {"fadeIn": 1.0, "fadeOut": 1.0, "segments": [[7, 0]]},
            6: {"fadeIn": 1.0, "fadeOut": 1.0, "segments": []},  # a base the others inherit
        }
        self.assertEqual([m["hash"] for m in zero_movies2.backdrop_movies(index, config)], [7, 9])

    def test_a_copy_without_a_movie_archive_gets_an_empty_list(self):
        with tempfile.TemporaryDirectory() as root:
            game = Path(root) / "game" / "GameData" / "data" / "_lvl_pc"
            game.mkdir(parents=True)
            out = Path(root) / "out"
            found = zero_movies2.write(game, out)
            self.assertEqual(found, {"version": 1, "backdrop": [], "movies": {}})
            self.assertEqual(json.loads((out / zero_movies2.MANIFEST).read_bytes()), found)
            self.assertFalse((out / "movies" / "manifest.json.part").exists())


if __name__ == "__main__":
    unittest.main()
