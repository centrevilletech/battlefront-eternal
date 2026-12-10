"""Post effects from a mod's Shader Patch settings (tools/zero_post_effects.py):
the YAML the settings are written in, which effects config the patch would
use, the patch's defaults for settings a config leaves out, the bloom and
scene blur rules and the colour grading table. Every file is made here, with
invented values."""
import base64
import json
import math
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_post_effects as fx  # noqa: E402

USER = """# invented settings
Shader Patch Enabled: yes
Display:
  V-Sync: no
Graphics:
  Enable Alternative Post Processing: Yes
  Enable Scene Blur: yes
  Enable User Effects Config: {named}
  User Effects Config: Looks\\Warm Look.SPFX   # a comment after a value
  Enable Auto User Effects Config: {auto}
Effects:
  Bloom: {bloom}
  Vignette: yes
  SSAO: on
  SSAO Quality: High
"""

CONFIG = """Control:
  HDRRendering: false
ColorGrading:
  ColorFilter: [1, 1, 1]
  Saturation: 1
  Tonemapper: "None"
  HighlightOffset: -0.25
Bloom:
  Enable: true
  Mode: {mode}
  BlendFactor: 0.4
  Threshold: 0.8
  Tint:
    - 2
    - 1
    - 0.5
  InnerScale: 2
  InnerMidScale: 3
  MidScale: 4
Vignette:
  Start: 0.3
SSAO:
  Enable: yes
  Radius: 9
  Blur Amount: 3
ContrastAdaptiveSharpening:
  Enable: true
  Sharpness: 0.5
"""


def write_mod(root, named="yes", auto="yes", bloom="yes", mode="Blended", config=None):
    (root / "looks").mkdir(parents=True, exist_ok=True)
    (root / "shader patch.yml").write_text(USER.format(named=named, auto=auto, bloom=bloom), encoding="utf-8")
    (root / "looks" / "warm look.spfx").write_text(config if config is not None else CONFIG.format(mode=mode),
                                                   encoding="utf-8")
    return root / "shader patch.yml"


class YamlTests(unittest.TestCase):
    def test_reads_block_maps_sequences_flow_lists_quotes_and_comments(self):
        doc = fx.parse_yaml('# top\na:\n  b: "x # not a comment"\n  c: [1, 2 ,3]\n  d:\n    - 4\n    - \'5\'\n'
                            'e: 6 # trailing\nf:\n')
        self.assertEqual(doc, {"a": {"b": "x # not a comment", "c": ["1", "2", "3"], "d": ["4", "5"]},
                               "e": "6", "f": None})

    def test_a_document_that_is_not_a_mapping_reads_as_empty(self):
        self.assertEqual(fx.parse_yaml("- 1\n- 2\n"), {})
        self.assertEqual(fx.parse_yaml("a: 1\n   b: 2\n"), {})

    def test_conversions_take_the_fallback_when_a_value_does_not_convert(self):
        self.assertTrue(fx.as_bool("ON", False))
        self.assertFalse(fx.as_bool("No", True))
        self.assertTrue(fx.as_bool("nO", True))  # not a spelling the patch's reader takes
        self.assertEqual(fx.as_float("1e400", 2.0), 2.0)
        self.assertEqual(fx.as_float(["1"], 2.0), 2.0)
        self.assertEqual(fx.as_vec3(["1", "2"], (0, 0, 0)), [0, 0, 0])


class ConfigTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)

    def tearDown(self):
        self.dir.cleanup()

    def test_the_named_config_is_found_without_regard_to_case_or_slash(self):
        settings = fx.post_effects(write_mod(self.root))
        self.assertEqual(settings["from"], "Looks\\Warm Look.SPFX")
        self.assertFalse(settings["gameBloom"])
        self.assertEqual(settings["sharpen"], {"sharpness": 0.5})
        self.assertEqual(settings["vignette"], {"start": 0.3, "end": 1.0})
        self.assertEqual(settings["ssao"]["quality"], 2)
        self.assertEqual(settings["ssao"]["radius"], 2.0)  # the patch's upper limit
        self.assertEqual(settings["ssao"]["blurPasses"], 3)
        self.assertTrue(settings["ssao"]["global"])

    def test_a_named_config_that_cannot_be_opened_draws_every_effect_at_its_default(self):
        path = write_mod(self.root)
        (self.root / "looks" / "warm look.spfx").unlink()
        settings = fx.post_effects(path)
        self.assertEqual(settings["bloom"]["blend"], 0.05)
        self.assertEqual(settings["bloom"]["scale"], [1.0, 1.0, 1.0])
        self.assertIsNone(settings["bloom"]["threshold"])
        self.assertIsNone(settings["ssao"])
        self.assertIsNone(settings["sharpen"])
        self.assertEqual(settings["vignette"], {"start": 0.25, "end": 1.0})

    def test_the_auto_config_is_used_only_when_no_config_is_named(self):
        path = write_mod(self.root, named="no")
        self.assertIsNone(fx.post_effects(path))
        (self.root / "shader patch.spfx").write_text("Vignette:\n  Enable: false\n", encoding="utf-8")
        settings = fx.post_effects(path)
        self.assertEqual(settings["from"], "shader patch.spfx")
        self.assertIsNone(settings["vignette"])
        self.assertIsNone(fx.post_effects(write_mod(self.root, named="no", auto="no")))

    def test_a_preset_alone_is_its_own_config_at_the_patchs_default_settings(self):
        write_mod(self.root)
        preset = self.root / "looks" / "warm look.spfx"
        settings = fx.write_post_effects(preset, self.root / "prepared", "Invented Preset")
        self.assertEqual((settings["from"], settings["mod"]), ("warm look.spfx", "Invented Preset"))
        self.assertEqual(settings["sharpen"], {"sharpness": 0.5})
        self.assertEqual(settings["ssao"]["quality"], 1)  # the patch's default quality, Medium
        self.assertFalse(settings["sceneBlur"])  # its bloom is blended
        self.assertEqual(fx.sources(preset), [preset])
        self.assertEqual(fx.post_effects(write_mod(self.root))["mod"], "")

    def test_the_patch_turned_off_draws_nothing_of_its_own(self):
        path = write_mod(self.root)
        path.write_text(path.read_text(encoding="utf-8").replace("Enabled: yes", "Enabled: no"), encoding="utf-8")
        self.assertIsNone(fx.post_effects(path))

    def test_bloom_modes_and_scene_blur(self):
        blended = fx.post_effects(write_mod(self.root, mode="Blended"))
        self.assertEqual(blended["bloom"]["blend"], 0.4)
        self.assertIsNone(blended["bloom"]["threshold"])
        self.assertEqual(blended["bloom"]["scale"], [1.5, 0.75, 0.375])  # tint x the default intensity 0.75
        self.assertFalse(blended["sceneBlur"])
        threshold = fx.post_effects(write_mod(self.root, mode="Threshold"))
        self.assertEqual(threshold["bloom"]["threshold"], 0.8)
        self.assertEqual(threshold["bloom"]["blend"], 0.05)  # read in the blended mode only
        self.assertTrue(threshold["sceneBlur"])
        missing = fx.post_effects(write_mod(self.root, config=CONFIG.format(mode="x").replace("  Mode: x\n", "")))
        self.assertEqual(missing["bloom"]["threshold"], 0.8)
        unknown = fx.post_effects(write_mod(self.root, mode="Soft"))
        self.assertIsNone(unknown["bloom"]["threshold"])
        switched_off = fx.post_effects(write_mod(self.root, bloom="no"))
        self.assertIsNone(switched_off["bloom"])
        self.assertFalse(switched_off["sceneBlur"])  # the mode, not the switch, rules the blur

    def test_bloom_levels_divide_in_turn_by_the_value_already_set(self):
        levels = fx.post_effects(write_mod(self.root))["bloom"]["levels"]
        # Scales 2, 3, 4, 1, 1: 2, 3/2, 4/(3/2), 1/(4/(3/2)), 1/(1/(4/(3/2))).
        self.assertEqual([round(level[0], 6) for level in levels], [2.0, 1.5, round(8 / 3, 6), 0.375, round(8 / 3, 6)])

    def test_written_file_holds_only_finite_numbers(self):
        path = write_mod(self.root, config="Bloom:\n  InnerScale: 0\nColorGrading:\n  Tonemapper: None\n")
        out = self.root / "prepared"
        settings = fx.write_post_effects(path, out)
        text = (out / fx.FILE).read_text(encoding="utf-8")
        self.assertNotIn("Infinity", text)
        self.assertNotIn("NaN", text)
        self.assertEqual(json.loads(text)["bloom"], settings["bloom"])


class GradingTests(unittest.TestCase):
    def grading(self, **values):
        g = fx.read_grading({})
        g.update(values)
        return g

    def test_neutral_settings_bake_the_encoding_of_each_index(self):
        size = 8
        lut = fx.bake_lut(self.grading(Tonemapper="none"), size)
        self.assertEqual(len(lut), size ** 3 * 4)
        axis = [fx._unorm(fx._linear_to_srgb(fx._logc_to_linear(i / (size - 1)))) for i in range(size)]
        self.assertEqual(axis[0], 0)  # the first index stands for a colour below black
        # Index 0 mixed with others goes through the hue step bent, as in the patch: left out here.
        for b in range(1, size):
            for g in range(1, size):
                for r in range(1, size):
                    at = ((b * size + g) * size + r) * 4
                    for got, want in zip(lut[at:at + 4], (axis[r], axis[g], axis[b], 255)):
                        self.assertLessEqual(abs(got - want), 1)

    def test_no_saturation_bakes_grey(self):
        lut = fx.bake_lut(self.grading(Tonemapper="none", Saturation=0.0), 4)
        for at in range(0, len(lut), 4):
            self.assertLessEqual(max(lut[at:at + 3]) - min(lut[at:at + 3]), 1)

    def test_gain_bends_the_midtones_to_keep_middle_grey(self):
        lift, inv_gamma, gain = fx.grading_steps(self.grading(HighlightOffset=-0.25))
        self.assertEqual(lift, [0.0, 0.0, 0.0])
        self.assertEqual(gain, [0.75, 0.75, 0.75])
        self.assertAlmostEqual(inv_gamma[0], 0.75)

    def test_filmic_curve_reaches_white_at_its_white_point(self):
        g = self.grading()
        curve = fx.filmic_curve(g)
        self.assertAlmostEqual(fx._filmic(1.0 / curve["inv_w"], curve), 1.0, places=6)
        self.assertEqual(fx._filmic(0.0, curve), 0.0)

    def test_the_file_carries_the_table(self):
        with tempfile.TemporaryDirectory() as folder:
            settings = fx.post_effects(write_mod(Path(folder)))
        lut = base64.b64decode(settings["grading"]["lut"])
        self.assertEqual(len(lut), fx.LUT_SIZE ** 3 * 4)
        self.assertTrue(math.isclose(settings["grading"]["exposure"], 1.0))


if __name__ == "__main__":
    unittest.main()
