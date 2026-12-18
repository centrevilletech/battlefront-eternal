import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from test_interface_2005_export import archive, chunk, config, data, fake_install, name_chunk, scope, texture
import zero_battle_ui2 as ui
import zero_hud2
from ktx2 import decode_png


class BattleInterfaceTests(unittest.TestCase):
    def test_extra_weapon_diffuses_are_bounded_projection_inputs_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = fake_install(tmp)
            out = Path(tmp) / "prepared"
            (root / "common.lvl").write_bytes(archive(texture("linen")))
            mesh_info = data("Model3D", "player1weapon2mesh") + scope(data("MeshInfo", "test_pack"))
            view = config(b"hud_", name_chunk("1playerhud"), mesh_info)
            transforms = config(b"hud_", name_chunk("hudtransforms"))
            segments = b"".join(chunk(b"segm", chunk(b"TNAM", bytes(4) + name + b"\0"))
                                for name in (b"linen", b"second paint", b"third_paint"))
            mesh = chunk(b"modl", chunk(b"NAME", b"test_pack\0") + segments)
            (root / "ingame.lvl").write_bytes(archive(view[8:], transforms[8:], mesh,
                                                       texture("second paint", 8, 4), texture("third_paint"),
                                                       texture("unused")))
            with patch.object(ui, "_project_icon", return_value=(None, None)) as project:
                catalog = ui.write_battle_interface(root, out)
            project.assert_called_once()
            diffuse = project.call_args.args[2]
            self.assertEqual(diffuse("second paint")[:2], (8, 4))
            self.assertEqual(diffuse("third_paint")[:2], (4, 4))
            self.assertIsNone(diffuse("unused"))
            self.assertEqual(catalog["meshes"]["test_pack"], "linen")
            self.assertEqual(set(catalog["textures"]), {"linen"})
            self.assertEqual([p.name for p in (out / ui.HUD).rglob("*.png")], ["linen.png"])
            with patch.object(ui, "MAX_TOTAL_PIXELS", 16 + 32 + 16 - 1):
                with self.assertRaisesRegex(ui.ConfigError, "admission limit"):
                    ui.write_battle_interface(root, out)

    def test_publish_locales_and_art_before_the_catalog(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = fake_install(tmp)
            out = Path(tmp) / "prepared"
            (root / "common.lvl").write_bytes(archive(texture("linen")))
            viewport = config(b"hud_", name_chunk("1playerhud"), data("Bitmap", "badge")
                              + scope(data("Bitmap", "linen")))
            transforms = config(b"hud_", name_chunk("hudtransforms"))
            mesh = chunk(b"modl", chunk(b"NAME", b"hud_coral\0") + chunk(b"segm",
                         chunk(b"TNAM", bytes(5)) + chunk(b"TNAM", bytes(4) + b"linen\0")))
            (root / "ingame.lvl").write_bytes(archive(viewport[8:], transforms[8:], mesh))
            zero_hud2.write_hud_files(root, out)
            self.assertTrue((out / ui.HUD / "1playerhud.json").is_file())
            catalog = json.loads((out / ui.HUD / "presentation.json").read_text())
            for section in ("trees", "textures", "languages", "meshes"):
                for entry in catalog[section].values():
                    self.assertNotIn("\\", entry)
            folder = out / ui.HUD
            self.assertEqual(catalog["meshes"]["hud_coral"], "linen")
            self.assertEqual(set(catalog["languages"]), {"english", "spanish"})
            self.assertTrue((folder / catalog["textures"]["linen"]).read_bytes().startswith(b"\x89PNG"))
            self.assertEqual(json.loads((folder / catalog["trees"]["1playerhud"]).read_text())["file"], "1playerhud")
            published = (folder / "presentation.json").read_bytes()
            (root / "ingame.lvl").write_bytes(archive(chunk(b"tex_", b"invalid")))
            with self.assertRaises(ui.ConfigError):
                ui.write_battle_interface(root, out)
            self.assertEqual((folder / "presentation.json").read_bytes(), published)

class IconProjectionTests(unittest.TestCase):
    def test_equipment_coverage_preserves_colour_and_one_texel_margin(self):
        # Three samples across, two deep, plus the rasterizer's border.
        samples = bytearray(5 * 4 * 4)
        red = bytes((240, 0, 0, 255))
        blue = bytes((0, 0, 210, 128))
        for y in (1, 2):
            start = (5 * y + 1) * 4
            samples[start:start + 12] = red + blue + red
        w, h, pixels = ui.zero_hud_icon._resolve_equipment(5, 4, samples)
        self.assertEqual((w, h), (4, 3))
        self.assertEqual(pixels[3::4], bytes(5) + bytes((192, 128)) + bytes(5))
        # Weight diffuse colour by coverage, including the odd final column.
        self.assertEqual(pixels[20:28], bytes((160, 0, 70, 192, 240, 0, 0, 128)))
        self.assertEqual(pixels[28:32], bytes((240, 0, 0, 0)))

    def test_flat_equipment_preserves_alpha_and_leaves_other_hud_models_alone(self):
        part = dict(positions=[(0, 0, 0), (1, 0, 0), (0, 1, 0)],
                    uvs=[(.5, .5)] * 3, indices=[0, 1, 2], texture="paint",
                    colors=[(1, 1, 1, .5)] * 3)

        def diffuse(_):
            return 1, 1, bytes((72, 96, 108, 200))

        weapons = {"hud_grenade": None}
        picture, bounds = ui._project_icon("hud_grenade", [part], diffuse, weapons, ui.MAX_TOTAL_PIXELS)
        self.assertEqual(bounds, [0, 0, 1, 1])
        self.assertGreater(picture[0], 128)
        self.assertEqual(max(picture[2][3::4]), 100)
        self.assertTrue(any(0 < a < 100 for a in picture[2][3::4]))
        original = ui.zero_hud_icon.raster([part], diffuse)
        self.assertEqual(ui._project_icon("hud_backdrop", [part], diffuse, weapons, ui.MAX_TOTAL_PIXELS),
                         (original, bounds))
        self.assertEqual(ui._project_icon("hud_grenade", [], diffuse, weapons, ui.MAX_TOTAL_PIXELS), (None, None))

    def test_weapon_leaves_room_for_later_non_equipment_models_in_a_large_mod(self):
        from test_extract_swbf2 import _make_modl_swbf2
        with tempfile.TemporaryDirectory() as tmp:
            root = fake_install(tmp)
            out = Path(tmp) / "prepared"
            (root / "common.lvl").write_bytes(archive(texture("linen")))
            mesh_info = data("Model3D", "player1weapon2mesh") + scope(data("MeshInfo", "hud_grenade"))
            view = config(b"hud_", name_chunk("1playerhud"), mesh_info)
            transforms = config(b"hud_", name_chunk("hudtransforms"))
            (root / "ingame.lvl").write_bytes(archive(view[8:], transforms[8:],
                                                       _make_modl_swbf2("hud_grenade", "linen"),
                                                       _make_modl_swbf2("hud_backdrop", "linen")))
            # Enough for the grenade alone at 192, or both at native size.
            with patch.object(ui, "MAX_TOTAL_PIXELS", 40_000):
                catalog = ui.write_battle_interface(root, out)
            for key in ("mesh.hud_grenade", "mesh.hud_backdrop"):
                path = out / ui.HUD / catalog["textures"][key]
                self.assertEqual(decode_png(path.read_bytes())[:2], (128, 128))

    def test_triangle_keeps_its_silhouette_and_texture(self):
        part = dict(positions=[(0, 1, 1), (0, 4, 1), (0, 1, 3)],
                    uvs=[(0.3, 0.2)] * 3, indices=[0, 1, 2], texture="felt")
        w, h, pixels = ui.zero_hud_icon.raster([part], lambda _: (1, 1, b"\x60\x11\xee\xff"), 26)
        self.assertGreater(w, h)
        self.assertEqual(pixels[:4], bytes(4))
        self.assertIn(b"\x60\x11\xee\xff", pixels)
        self.assertLess(sum(a > 0 for a in pixels[3::4]), w * h // 2)

    def test_icon_extent_follows_the_axes_the_icon_shows(self):
        flat = dict(positions=[(-2, 1, 0.5), (3, -1, 0.5), (0, 2, 0.5)])
        self.assertEqual(ui.zero_hud_icon.extent([flat]), [-2, -1, 3, 2])
        lying = dict(positions=[(1, 0, -4), (5, 0.1, 2), (2, 0, 0)])
        self.assertEqual(ui.zero_hud_icon.extent([lying]), [1, -4, 5, 2])
        barrel = dict(positions=[(0, 0, 0), (0, 0, 4), (0, 1, 0)])
        left, bottom, right, top = ui.zero_hud_icon.extent([barrel], (0.0, 90.0, 0.0))
        self.assertAlmostEqual(right - left, 4)
        self.assertAlmostEqual(top - bottom, 1)

    def test_bitmap_and_mesh_icons_share_the_catalog_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = fake_install(tmp)
            out = Path(tmp) / "result"
            (root / "common.lvl").write_bytes(archive(texture("linen")))
            view = config(b"hud_", name_chunk("1playerhud"))
            transforms = config(b"hud_", name_chunk("hudtransforms"))
            mesh = chunk(b"modl", chunk(b"NAME", b"hud_chalk\0") + chunk(b"segm",
                         chunk(b"TNAM", bytes(4) + b"linen\0")))
            (root / "ingame.lvl").write_bytes(archive(view[8:], transforms[8:], mesh))
            with patch.object(ui, "MAX_TEXTURES", 1, create=True), patch.object(
                    ui.zero_hud_icon, "raster", return_value=(1, 1, bytes(4))):
                with self.assertRaises(ui.ConfigError):
                    ui.write_battle_interface(root, out)
            self.assertFalse((out / ui.HUD / "presentation.json").exists())

    def test_oriented_projection_rotates_3d_weapon_to_horizontal_opaque_silhouette(self):
        # Gun barrel along Z (len 4), height along Y (len 1), thin in X: rotating +90 deg around Y
        # lays the barrel horizontally along X with opaque alpha=255 even when diffuse alpha is 0.
        part = dict(positions=[(0, 0, 0), (0, 0, 4), (0, 1, 0)],
                    uvs=[(0.5, 0.5)] * 3, indices=[0, 1, 2], texture="steel")
        w, h, pixels = ui.zero_hud_icon.raster_oriented(
            [part], lambda _: (1, 1, b"\x80\x80\x80\x00"), (0.0, 90.0, 0.0), 40
        )
        self.assertGreater(w, h)
        self.assertIn(255, set(pixels[3::4]))

    def test_side_weapon_mesh_info_is_rasterized_into_presentation_catalog(self):
        from test_extract_swbf2 import _make_modl_swbf2
        with tempfile.TemporaryDirectory() as tmp:
            root = fake_install(tmp)
            out = Path(tmp) / "prepared"
            (root / "common.lvl").write_bytes(archive(texture("linen")))
            mesh_info = (data("Model3D", "player1weapon1mesh")
                         + scope(data("MeshInfo", "imp_weap_inf_rifle")
                                 + scope(data("rotation", 0.0, 90.0, 0.0))))
            viewport = config(b"hud_", name_chunk("1playerhud"), mesh_info)
            transforms = config(b"hud_", name_chunk("hudtransforms"))
            (root / "ingame.lvl").write_bytes(archive(viewport[8:], transforms[8:]))
            side_dir = root / "side"
            side_dir.mkdir()
            rifle = _make_modl_swbf2("imp_weap_inf_rifle", "linen", [(0, 0, 0), (0, 0, 4), (0, 1, 0)])
            (side_dir / "local_army.lvl").write_bytes(archive(rifle))
            catalog = ui.write_battle_interface(root, out)
            self.assertEqual(catalog["meshes"]["imp_weap_inf_rifle"], "mesh.imp_weap_inf_rifle")
            left, bottom, right, top = catalog["bounds"]["mesh.imp_weap_inf_rifle"]
            self.assertAlmostEqual(right - left, 4)
            self.assertAlmostEqual(top - bottom, 1)
            path = out / ui.HUD / catalog["textures"]["mesh.imp_weap_inf_rifle"]
            w, h, pixels = decode_png(path.read_bytes())
            self.assertGreaterEqual(w, 384)
            self.assertLessEqual(w, 512)
            self.assertAlmostEqual((w - 2) / (h - 2), 4, delta=.05)
            self.assertIn(255, pixels[3::4])
            self.assertTrue(any(0 < a < 255 for a in pixels[3::4]))
