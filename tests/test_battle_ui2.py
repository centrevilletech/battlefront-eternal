import json
import os
from pathlib import Path
import struct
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
    @staticmethod
    def weapon_fixture(length=3):
        from test_extract_swbf2 import _make_modl_swbf2

        def joint(y):
            return struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, y, 0)

        # The base is four units above the origin that the HUD places below
        # the row. The hinged tip is another unit up. The long axis is Z.
        rig = chunk(b"skel", chunk(b"INFO", b"Stand\0\x03\0") + chunk(b"NAME", b"root\0base\0tip\0")
                    + chunk(b"PRNT", b"\0root\0base\0") + chunk(b"XFRM", joint(0) + joint(4) + joint(1)))
        info = struct.pack("<4i6f6f2i", 1, 1, 1, 0, 0, 0, 0, 0, 1, length, 0, 4, 0, 0, 6, length, 0, 1)
        verts = struct.pack("<3I9f", 3, 12, 2, 0, 0, 0, 0, 0, length, 0, 1, 0)
        segment = (chunk(b"TNAM", bytes(4) + b"ink\0") + chunk(b"VBUF", verts)
                   + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2))
                   + chunk(b"SKIN", struct.pack("<II3B", 3, 1, 1, 1, 0))
                   + chunk(b"BMAP", struct.pack("<I2B", 2, 2, 1)))
        stand = chunk(b"modl", chunk(b"NAME", b"stand\0") + chunk(b"INFO", info) + chunk(b"segm", segment))
        pen = _make_modl_swbf2("pen", "ink")
        view = config(b"hud_", name_chunk("1playerhud"),
                      data("Model3D", "player1weapon1mesh") + scope(data("MeshInfo", "pen")),
                      data("Model3D", "player1weapon2mesh") + scope(
                          data("MeshInfo", "stand") + scope(data("rotation", 0., 90., 0.))))
        transforms = config(b"hud_", name_chunk("hudtransforms"))
        return view[8:] + transforms[8:], stand + pen + rig

    def test_weapon_bind_pose_precedes_hud_rotation_in_shared_and_map_art(self):
        hud, models = self.weapon_fixture()
        for layout in ("together", "companion", "map", "side"):
            with self.subTest(layout=layout), tempfile.TemporaryDirectory() as tmp:
                self.check_weapon_layout(tmp, layout, hud, models)

    def check_weapon_layout(self, tmp, layout, hud, models):
        from ucfb import iter_all_archives
        from zero_class_art2 import write_map_art
        from zero_texture import Image

        game = fake_install(tmp)
        (game / "common.lvl").write_bytes(archive(texture("ink")))
        source = archive(models)
        addon = Path(tmp) / "addon"
        if layout == "companion":
            (addon / "HUD").mkdir(parents=True)
            (addon / "HUD/hud_16x09.lvl").write_bytes(archive(hud))
            (game / "ingame.lvl").write_bytes(source)
        elif layout == "side":
            (game / "ingame.lvl").write_bytes(archive(hud))
            (game / "side").mkdir()
            (game / "side/local.lvl").write_bytes(source)
        else:
            (game / "ingame.lvl").write_bytes(archive(hud, models))
            if layout == "together":
                source = archive(hud, models)
            else:
                # A mod replaces only the model. It keeps its own shorter barrel.
                source = archive(self.weapon_fixture(length=2)[1])
        sources = [] if layout == "side" else [(source, list(iter_all_archives(source)))]
        out = Path(tmp) / "prepared"
        with patch.dict(os.environ, {"BFE_INTERFACE_ADDON_DIR": str(addon), "BFE_INTERFACE_HUD": ""}):
            shared = ui.write_battle_interface(game, out)
            classes = {"wpnc": {"tools": {"props": [("HUDTag", "stand"), ("HUDTag", "pen")]}}}
            with patch.object(ui, "hud_files", wraps=ui.hud_files) as read:
                write_map_art(out / "hud", classes, {"ink": Image(1, 1, rgba=bytes([255] * 4))}, game, sources)
        override = json.loads((out / "hud/catalog.json").read_bytes())
        map_length = 2 if layout == "map" else 3
        for folder, catalog, length in ((out / ui.HUD, shared, 3), (out / "hud", override, map_length)):
            with self.subTest(folder=folder):
                self.assertEqual(catalog["bounds"]["mesh.pen"], [0, 0, 2, 2])
                left, bottom, right, top = catalog["bounds"]["mesh.stand"]
                self.assertAlmostEqual(left, 0.)
                self.assertAlmostEqual(right, length)
                self.assertEqual((bottom, top), (4., 6.))
                w, h, _ = decode_png((folder / catalog["textures"]["mesh.stand"]).read_bytes())
                self.assertAlmostEqual((w - 2) / (h - 2), length / 2, delta=.02)
        self.assertEqual(read.call_count, 0 if layout == "together" else 1)

    def test_weapon_map_uses_one_installed_lookup_for_missing_or_malformed_local_huds(self):
        from ucfb import iter_all_archives
        from zero_class_art2 import named_models

        hud, models = self.weapon_fixture()
        other = models.replace(b"stand", b"spare").replace(b"Stand", b"Spare")
        sources = [(raw, list(iter_all_archives(raw))) for raw in
                   (archive(chunk(b"hud_", b"bad"), models), archive(other))]
        names = {"stand", "spare"}
        with tempfile.TemporaryDirectory() as tmp:
            game = fake_install(tmp)
            (game / "ingame.lvl").write_bytes(archive(hud))
            with patch.object(ui, "hud_files", wraps=ui.hud_files) as read:
                _, rotations = named_models(names, sources, game, names)
                self.assertEqual(rotations, {"stand": (0., 90., 0.)})
                read.assert_called_once_with(game)
            # A local placement without a rotation still wins over the installed view.
            local = config(b"hud_", name_chunk("1playerhud"),
                           data("Model3D", "player1weapon1mesh") + scope(data("MeshInfo", "stand")))
            source = archive(local[8:], models)
            with patch.object(ui, "hud_files") as read:
                _, rotations = named_models({"stand"}, [(source, list(iter_all_archives(source)))], game, names)
                self.assertEqual(rotations, {"stand": None})
                read.assert_not_called()
            with patch.object(zero_hud2, "MAX_NODES", 1):
                raw, rotations = named_models(names, sources, game, names)
                self.assertEqual(rotations, {})
                self.assertEqual(raw["stand"][0][0]["positions"][0], (0., 0., 0.))
                with self.assertRaisesRegex(ui.ConfigError, "too many archive nodes"):
                    ui.hud_files(game)

    def test_a_map_weapon_without_a_skin_still_takes_its_hud_turn(self):
        from test_extract_swbf2 import _make_modl_swbf2
        from ucfb import iter_all_archives
        from zero_class_art2 import write_map_art
        from zero_texture import Image

        # Barrels along Z, one unit high. A gadget facing back keeps its upright projection.
        shape = [(0, 0, 0), (0, 0, 4), (0, 1, 0)]
        names = ("reed", "stray", "post")
        source = archive(*(_make_modl_swbf2(name, "ink", shape) for name in names))
        view = config(b"hud_", name_chunk("1playerhud"), data("Model3D", "player1weapon1mesh") + scope(
            data("MeshInfo", "reed") + scope(data("rotation", 0., 90., 0.)) +
            data("MeshInfo", "post") + scope(data("rotation", 345., 202., 6.))))
        with tempfile.TemporaryDirectory() as tmp:
            game = fake_install(tmp)
            (game / "ingame.lvl").write_bytes(archive(view[8:]))
            classes = {"wpnc": {"tools": {"props": [("HUDTag", name) for name in names]}}}
            hud = Path(tmp) / "hud"
            write_map_art(hud, classes, {"ink": Image(1, 1, rgba=bytes([90, 90, 90, 40]))}, game,
                          [(source, list(iter_all_archives(source)))])
            catalog = json.loads((hud / "catalog.json").read_bytes())
            left, bottom, right, top = catalog["bounds"]["mesh.reed"]
            self.assertAlmostEqual(right - left, 4)
            self.assertAlmostEqual(top - bottom, 1)
            self.assertEqual(catalog["textures"]["mesh.post"], catalog["textures"]["mesh.stray"])
            self.assertEqual(catalog["facings"]["mesh.reed"],
                             {"file": catalog["textures"]["mesh.reed"], "rotation": [0., 90., 0.]})
            self.assertIsNone(catalog["facings"]["mesh.stray"]["rotation"])
            w, h, pixels = decode_png((hud / catalog["textures"]["mesh.reed"]).read_bytes())
            self.assertGreater(w, h)
            self.assertIn(255, pixels[3::4])
            self.assertEqual(catalog["bounds"]["mesh.stray"], [0, 0, 1, 4])

    def test_weapon_pose_leaves_model_space_and_unrelated_skins_alone(self):
        from ucfb import chunks

        info = struct.pack("<4i6f6f2i", 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 0, 3, 0, 1, 4, 1, 0, 1)
        mesh = chunk(b"modl", chunk(b"NAME", b"clip\0") + chunk(b"INFO", info))
        rig = chunk(b"skel", chunk(b"INFO", b"clip\0\x01\0") + chunk(b"NAME", b"pin\0")
                    + chunk(b"PRNT", b"\0") + chunk(b"XFRM", struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 3, 0)))
        invalid = [rig.replace(b"clip\0\x01\0", b"clip\0" + struct.pack("<H", n)) for n in (0, 257)]
        for y, soft, sibling in [(3, False, rig), (0, True, rig), (0, False, chunk(b"lvl_", bytes(8) + rig)),
                                 (0, False, invalid[0]), (0, False, invalid[1])]:
            source = archive(mesh, sibling)
            _, start, end = chunks(source, 8, len(source))[0]
            part = dict(positions=[(0, y, 0)], normals=[(0, 1, 0)], skin=[0], bmap=[0], softSkin=soft)
            self.assertFalse(ui.zero_hud_icon.pose_weapon(source, start, end, "clip", [part]))
            self.assertEqual(part["positions"], [(0, y, 0)])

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
