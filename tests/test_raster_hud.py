import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from upscale_hud import convert, enlarge


class RasterHudTests(unittest.TestCase):
    def test_webp_retains_even_rgb_under_zero_alpha(self):
        with tempfile.TemporaryDirectory() as folder:
            common = Path(folder)
            pixels = Image.new("RGBA", (3, 1))
            pixels.putdata([(17, 43, 95, 0), (251, 5, 21, 127), (0, 4, 8, 255)])
            pixels.save(common / "hud.png")
            (common / "common.json").write_text(json.dumps({"textures": {"hud": "hud.png"}}))
            # Isolate the encoder: premultiplication in enlarge discards hidden RGB by design.
            with mock.patch("upscale_hud.enlarge", return_value=pixels):
                entry = convert(common)["textures"]["hud.png"]
            with Image.open(common / "raster-hud" / entry["file"]) as decoded:
                self.assertEqual(decoded.convert("RGBA").tobytes(), pixels.tobytes())

    def test_transparent_rgb_does_not_fringe(self):
        image = Image.new("RGBA", (8, 8), (255, 0, 0, 0))
        for y in range(2, 6):
            for x in range(2, 6):
                image.putpixel((x, y), (255, 255, 255, 128))
        result = enlarge(image, 4)
        pixels = list(result.get_flattened_data() if hasattr(result, "get_flattened_data") else result.getdata())
        self.assertTrue(any(0 < p[3] < 128 for p in pixels))
        self.assertTrue(all(max(p[:3]) - min(p[:3]) <= 1 for p in pixels if p[3]))

    def test_lossless_art_and_source_preservation(self):
        with tempfile.TemporaryDirectory() as folder:
            common = Path(folder)
            image = Image.new("RGBA", (8, 8), (72, 132, 201, 127))
            image.save(common / "hud.png")
            original = (common / "hud.png").read_bytes()
            metadata = {"textures": {"hud1": "hud.png", "wall": "missing.png"}, "fonts": {}}
            (common / "common.json").write_text(json.dumps(metadata))
            manifest = convert(common)
            self.assertEqual((common / "hud.png").read_bytes(), original)
            self.assertEqual(json.loads((common / "common.json").read_text()), metadata)
            entry = manifest["textures"]["hud.png"]
            with Image.open(common / "raster-hud" / entry["file"]) as result:
                self.assertEqual(result.size, (32, 32))
                self.assertEqual(result.convert("RGBA").tobytes(), enlarge(image, 4).tobytes())
            self.assertEqual(len(manifest["textures"]), 1)

    def test_listed_art_is_enlarged_beside_the_name_rule(self):
        with tempfile.TemporaryDirectory() as folder:
            common = Path(folder)
            for name in ("hud1", "border_3_pieces", "com_icon_controlzone", "wall", "gamefont_tiny_tex0"):
                Image.new("RGBA", (4, 2), (10, 20, 30, 40)).save(common / f"{name}.png")
            metadata = {
                "textures": {name: f"{name}.png" for name in ("hud1", "border_3_pieces", "com_icon_controlzone", "wall", "gamefont_tiny_tex0")},
                "fonts": {"gamefont_tiny": {"pages": ["gamefont_tiny_tex0"]}},
                "rasterHud": ["border_3_pieces", "com_icon_controlzone", "absent"],
            }
            (common / "common.json").write_text(json.dumps(metadata))
            manifest = convert(common)
            self.assertEqual(sorted(manifest["textures"]),
                             ["border_3_pieces.png", "com_icon_controlzone.png", "gamefont_tiny_tex0.png", "hud1.png"])
            entry = manifest["textures"]["border_3_pieces.png"]
            self.assertEqual((entry["width"], entry["height"]), (4, 2))
            with Image.open(common / "raster-hud" / entry["file"]) as result:
                self.assertEqual(result.size, (16, 8))

    def test_a_second_run_keeps_what_the_first_made_and_makes_a_changed_source_again(self):
        with tempfile.TemporaryDirectory() as folder:
            common = Path(folder)
            for name, color in (("hud1", (1, 2, 3, 255)), ("hud2", (9, 8, 7, 200))):
                Image.new("RGBA", (8, 4), color).save(common / f"{name}.png")
            (common / "common.json").write_text(json.dumps(
                {"textures": {"hud1": "hud1.png", "hud2": "hud2.png"}, "fonts": {}}))
            first = convert(common, jobs=2)
            written = (common / "raster-hud" / "manifest.json").read_bytes()
            stamps = {p.name: p.stat().st_mtime_ns for p in (common / "raster-hud").glob("*.webp")}
            self.assertEqual(convert(common, jobs=2), first)
            self.assertEqual((common / "raster-hud" / "manifest.json").read_bytes(), written)
            self.assertEqual({p.name: p.stat().st_mtime_ns for p in (common / "raster-hud").glob("*.webp")}, stamps)
            Image.new("RGBA", (8, 4), (50, 60, 70, 255)).save(common / "hud2.png")
            again = convert(common, jobs=2)
            self.assertEqual(again["textures"]["hud1.png"], first["textures"]["hud1.png"])
            self.assertNotEqual(again["textures"]["hud2.png"]["file"], first["textures"]["hud2.png"]["file"])
            self.assertTrue((common / "raster-hud" / again["textures"]["hud2.png"]["file"]).is_file())
            self.assertEqual(list((common / "raster-hud").glob(".*.tmp")), [])


if __name__ == "__main__":
    unittest.main()
