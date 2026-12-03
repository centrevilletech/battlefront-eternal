import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_hud_icon  # noqa: E402
import zero_reticles2  # noqa: E402


def part(positions, indices):
    return {"positions": positions, "uvs": [(0., 0.)] * len(positions), "indices": indices, "texture": ""}


class ReticleShapes2005(unittest.TestCase):
    # An arc piece and a small square, the second wound the other way: the outlines share the picture's
    # frame and size, and every triangle turns the same way.
    def test_outlines_lie_on_the_picture_and_turn_one_way(self):
        parts = [
            part([(0., 0., 0.), (2., 0., 0.), (2., 1., 0.), (0., 1., 0.)], [0, 1, 2, 0, 2, 3]),
            part([(0.5, 2., 0.), (0.5, 2.5, 0.), (1., 2.5, 0.)], [0, 1, 2]),
        ]
        width, height, pixels = zero_hud_icon.raster(parts, lambda name: None)
        drawn = zero_hud_icon.outlines(parts)
        self.assertEqual(drawn[:2], (width, height))
        triangles = drawn[2]
        self.assertEqual(len(triangles), 3)
        for ax, ay, bx, by, cx, cy in triangles:
            self.assertGreater((by - cy) * (ax - cx) + (cx - bx) * (ay - cy), 0)
            # Each triangle's middle is painted in the picture.
            i, j = int((ax + bx + cx) / 3), int((ay + by + cy) / 3)
            self.assertEqual(pixels[4 * (width * j + i) + 3], 255)
        # The one pixel margin: no corner leaves the picture's inner frame.
        for t in triangles:
            self.assertTrue(all(1 - 1e-6 <= v <= width - 1 + 1e-6 for v in t[0::2]))
            self.assertTrue(all(1 - 1e-6 <= v <= height - 1 + 1e-6 for v in t[1::2]))

    def test_only_the_aiming_reticle_models(self):
        self.assertTrue(zero_reticles2.wanted("hud_main_reticule_outline"))
        self.assertFalse(zero_reticles2.wanted("hud_weapon_backdrop"))
        self.assertFalse(zero_reticles2.wanted("rep_weap_inf_rifle"))

    def test_a_copy_without_the_hud_archive_gets_no_shapes(self):
        with tempfile.TemporaryDirectory() as root:
            game = Path(root) / "game" / "GameData" / "data" / "_lvl_pc"
            game.mkdir(parents=True)
            out = Path(root) / "out"
            self.assertEqual(zero_reticles2.write(game, out), {})
            self.assertEqual(json.loads((out / zero_reticles2.MANIFEST).read_bytes()), {"version": 1, "shapes": {}})
            self.assertFalse((out / "reticles" / "shapes.json.part").exists())


if __name__ == "__main__":
    unittest.main()
