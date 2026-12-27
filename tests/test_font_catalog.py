"""Synthetic regression tests for bitmap font extraction and texture decoding
(tools/zero_font.py, tools/zero_texture.py, tools/zero_mod_options.py)."""

import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_font  # noqa: E402
import zero_mod_options  # noqa: E402
import zero_texture  # noqa: E402


def chunk(tag, body):
    return tag + struct.pack("<I", len(body)) + body + b"\0" * (-len(body) % 4)


def archive(*nodes):
    inner = b"".join(nodes)
    return b"ucfb" + struct.pack("<I", len(inner)) + inner


def subarchive(tag_hash, *nodes):
    inner = struct.pack("<II", tag_hash, sum(len(n) for n in nodes)) + b"".join(nodes)
    return chunk(b"lvl_", inner)


def tex_format(fmt, width, height, body):
    info = struct.pack("<IHHHHI", fmt, width, height, 1, 1, 1)
    lvl0 = chunk(b"LVL_", chunk(b"INFO", struct.pack("<II", 0, len(body))) + chunk(b"BODY", body))
    return chunk(b"FMT_", chunk(b"INFO", info) + chunk(b"FACE", lvl0))


def tex_chunk(name, fmt, width, height, body):
    return chunk(b"tex_", chunk(b"NAME", name.encode("latin1") + b"\0") + tex_format(fmt, width, height, body))


def font_chunk(name, tex_chunks, glyph_rows, line_height=21, baseline=17):
    fbod = b"".join(
        struct.pack("<HBBBBBB4f", code, page, adv, x0, x1, y0, y1, u0, u1, v0, v1)
        for code, page, adv, x0, x1, y0, y1, u0, v0, u1, v1 in glyph_rows
    )
    return chunk(
        b"font",
        chunk(b"NAME", name.encode("latin1") + b"\0")
        + chunk(b"HEAD", struct.pack("<HBBB", len(glyph_rows), len(tex_chunks), line_height, baseline))
        + chunk(b"FTEX", b"".join(tex_chunks))
        + chunk(b"FBOD", fbod),
    )


class FontTextureDecodeTests(unittest.TestCase):
    def test_a8_and_a4l4_decode_identically_in_python_and_numpy(self):
        a8_raw = bytes([0, 64, 255])
        a8_py = zero_texture.decode_raw(zero_texture.A8, a8_raw, 2, 2)
        expected_a8 = bytearray([
            255, 255, 255, 0,
            255, 255, 255, 64,
            255, 255, 255, 255,
            0, 0, 0, 0,
        ])
        self.assertEqual(a8_py, expected_a8)
        self.assertEqual(zero_texture.decode_pixels(zero_texture.A8, a8_raw, 2, 2), expected_a8)

        a4l4_raw = bytes([0xF8, 0x3F])
        a4l4_py = zero_texture.decode_raw(zero_texture.A4L4, a4l4_raw, 2, 1)
        expected_a4l4 = bytearray([
            8 * 17, 8 * 17, 8 * 17, 15 * 17,
            15 * 17, 15 * 17, 15 * 17, 3 * 17,
        ])
        self.assertEqual(a4l4_py, expected_a4l4)
        self.assertEqual(zero_texture.decode_pixels(zero_texture.A4L4, a4l4_raw, 2, 1), expected_a4l4)

    def test_stock_decodable_priority_is_unchanged(self):
        self.assertEqual(zero_texture.FONT_DECODABLE[:len(zero_texture.DECODABLE)], zero_texture.DECODABLE)
        self.assertIn(zero_texture.A8L8, zero_texture.FONT_DECODABLE)
        self.assertIn(zero_texture.L8, zero_texture.FONT_DECODABLE)
        self.assertIn(zero_texture.A8, zero_texture.FONT_DECODABLE)
        self.assertIn(zero_texture.A4L4, zero_texture.FONT_DECODABLE)


class CollectFontsTests(unittest.TestCase):
    def test_only_l8_font_pages_use_luminance_as_coverage(self):
        samples = bytes([0, 67, 255])
        sheet = tex_chunk("mask", zero_texture.L8, 3, 1, samples)
        ordinary = zero_texture.decode_texture(sheet, 8, len(sheet), decodable=zero_texture.SWBF2_DECODABLE)
        self.assertEqual(ordinary[1][2], bytes([0, 0, 0, 255, 67, 67, 67, 255, 255, 255, 255, 255]))
        glyph = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        _, pages = zero_font.collect_fonts(archive(font_chunk("gamefont_small", [sheet], glyph)))
        self.assertEqual(pages["mask"][2], bytes([255, 255, 255, 0, 255, 255, 255, 67, 255, 255, 255, 255]))

    def test_nested_faces_fill_only_missing_or_broken_stock_roles(self):
        glyph = (65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)
        missing = (66, 1, *glyph[2:])
        space = (32, 255, 4, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0)
        stock = tex_chunk("stock", zero_texture.A8, 1, 1, b"\xff")
        other = tex_chunk("other", zero_texture.A8, 1, 1, b"\x80")
        broken = tex_chunk("broken", zero_texture.A8, 4097, 1, b"")
        raw = archive(
            font_chunk("GameFont_Small", [stock], [glyph, space], line_height=17),
            font_chunk("gamefont_medium", [stock, broken], [glyph, missing]),
            subarchive(
                0x1234,
                font_chunk("gamefont_small", [tex_chunk("stock", zero_texture.A8, 1, 1, b"\x10")], [glyph]),
                font_chunk("GameFont_Medium", [other], [glyph]),
                font_chunk("gamefont_large", [other], [glyph]),
            ),
        )
        fonts, pages = zero_font.collect_fonts(raw)
        fonts = zero_font.normalize_hud_font_keys(fonts)
        self.assertEqual(fonts["gamefont_small"]["lineHeight"], 17)
        self.assertEqual(fonts["gamefont_small"]["pages"], ["stock"])
        self.assertEqual(fonts["gamefont_medium"]["pages"], ["other"])
        self.assertEqual(fonts["gamefont_large"]["pages"], ["other"])
        self.assertEqual(set(pages), {"stock", "other"})
        self.assertEqual(pages["stock"][2][3], 255)

    def test_lvl_first_archives_keep_direct_package_precedence(self):
        glyphs = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        sheet = tex_chunk("ink", zero_texture.A8, 1, 1, b"\xff")

        def face(height):
            return font_chunk("gamefont_tiny", [sheet], glyphs, line_height=height)

        raw = archive(subarchive(123, face(11), subarchive(456, face(33))), face(22))
        fonts, _ = zero_font.collect_fonts(raw)
        self.assertEqual(fonts["gamefont_tiny"]["lineHeight"], 11)

    def test_truncated_stock_page_falls_back_to_another_format_or_package(self):
        glyphs = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        damaged = tex_format(zero_texture.A4R4G4B4, 2, 1, b"\xff")
        mask = tex_format(zero_texture.A8, 2, 1, b"\xff\x33")
        short = chunk(b"tex_", chunk(b"NAME", b"bad\0") + damaged)
        repaired = chunk(b"tex_", chunk(b"NAME", b"good\0") + damaged + mask)
        raw = archive(
            font_chunk("gamefont_tiny", [short], glyphs),
            font_chunk("gamefont_small", [repaired], glyphs),
            subarchive(123, font_chunk("gamefont_tiny", [repaired], glyphs)),
        )
        fonts, pages = zero_font.collect_fonts(raw)
        self.assertEqual(fonts["gamefont_tiny"]["pages"], ["good"])
        self.assertEqual(fonts["gamefont_small"]["pages"], ["good"])
        self.assertEqual(pages["good"][2][3::4], b"\xff\x33")

    def test_equal_stock_faces_prefer_canonical_role_spelling(self):
        glyphs = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        sheet = tex_chunk("ink", zero_texture.A8, 1, 1, b"\xff")
        lower = font_chunk("gamefont_small", [sheet], glyphs, line_height=17)
        mixed = font_chunk("GameFont_Small", [sheet], glyphs, line_height=20)
        broken = font_chunk("gamefont_small", [], glyphs)
        for first, second, expected in [(lower, mixed, 17), (mixed, lower, 17), (mixed, broken, 20)]:
            fonts, _ = zero_font.collect_fonts(archive(first, second))
            normalized = zero_font.normalize_hud_font_keys(fonts)
            self.assertEqual(normalized["gamefont_small"]["lineHeight"], expected)

    def test_case_and_sanitized_page_names_share_only_identical_sheets(self):
        glyphs = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        raw = archive(*(
            font_chunk(role, [tex_chunk(name, zero_texture.A8, 1, 1, bytes([alpha]))], glyphs)
            for role, name, alpha in [
                ("gamefont_tiny", "Page_A", 255),
                ("gamefont_small", "page_a", 255),
                ("gamefont_large", "page.a", 12),
            ]
        ))
        fonts, pages = zero_font.collect_fonts(raw)
        self.assertEqual(fonts["gamefont_small"]["pages"], ["Page_A"])
        self.assertEqual(len({zero_texture.safe_name(key).lower() for key in pages}), 2)
        self.assertEqual(pages[fonts["gamefont_large"]["pages"][0]][2][3], 12)

    def test_collect_fonts_decodes_a8l8_a8_and_nested_lvl_subarchives(self):
        locl_stub = chunk(b"Locl", chunk(b"NAME", b"german\0") + chunk(b"BODY", b""))
        a8l8_tex = tex_chunk("gamefont_small_tex0", zero_texture.A8L8, 2, 1, bytes([255, 200, 255, 0]))
        a8_tex = tex_chunk("gamefont_medium_tex0", zero_texture.A8, 2, 1, bytes([255, 128]))
        glyph = [(65, 0, 9, 0, 7, 2, 15, 0.0, 0.0, 1.0, 1.0)]
        raw = archive(
            locl_stub,
            subarchive(
                0x12345678,
                font_chunk("GameFont_Small", [a8l8_tex], glyph),
                font_chunk("gamefont_medium", [a8_tex], glyph),
            ),
        )
        fonts, pages = zero_font.collect_fonts(raw)
        self.assertIn("GameFont_Small", fonts)
        self.assertIn("gamefont_medium", fonts)
        self.assertEqual(fonts["GameFont_Small"]["pages"], ["gamefont_small_tex0"])
        self.assertEqual(fonts["gamefont_medium"]["pages"], ["gamefont_medium_tex0"])
        self.assertEqual(pages["gamefont_small_tex0"][2], bytearray([255, 255, 255, 200, 255, 255, 255, 0]))
        self.assertEqual(pages["gamefont_medium_tex0"][2], bytearray([255, 255, 255, 255, 255, 255, 255, 128]))

        normalized = zero_font.normalize_hud_font_keys(fonts)
        self.assertIn("gamefont_small", normalized)
        self.assertIn("gamefont_medium", normalized)

    def test_collect_fonts_keeps_page_indices_aligned_and_disambiguates_collisions(self):
        bad_tex = tex_chunk("unsupported_p0", 999, 2, 1, bytes([0] * 4))
        good_tex = tex_chunk("shared_page", zero_texture.A8, 2, 1, bytes([255, 0]))
        other_tex = tex_chunk("shared_page", zero_texture.A8, 2, 1, bytes([0, 255]))
        raw = archive(
            font_chunk("gamefont_tiny", [bad_tex, good_tex], [(65, 1, 7, 0, 5, 2, 12, 0.0, 0.0, 1.0, 1.0)]),
            font_chunk("gamefont_large", [other_tex], [(65, 0, 13, 0, 10, 2, 20, 0.0, 0.0, 1.0, 1.0)]),
            # Empty duplicate must not clobber the decoded font.
            font_chunk("gamefont_large", [], []),
        )
        fonts, pages = zero_font.collect_fonts(raw)
        self.assertEqual(fonts["gamefont_tiny"]["pages"], ["", "shared_page"])
        large_page = fonts["gamefont_large"]["pages"][0]
        self.assertNotEqual(large_page, "shared_page")
        self.assertEqual(pages["shared_page"][2][3], 255)
        self.assertEqual(pages[large_page][2][7], 255)

    def test_incomplete_hud_fonts_allows_blank_sentinel_and_reports_missing_visible_pages(self):
        fonts = {
            "gamefont_tiny": {
                "pages": ["p0"],
                "glyphs": [
                    [65, 0, 7, 0, 5, 2, 12, 0.0, 0.0, 1.0, 1.0],
                    [32, 255, 4, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0],
                ],
            },
            "gamefont_small": {"pages": ["p0"], "glyphs": [[65, 0, 8, 0, 6, 2, 14, 0.0, 0.0, 1.0, 1.0]]},
            "gamefont_medium": {"pages": ["p0"], "glyphs": [[65, 0, 10, 0, 8, 2, 16, 0.0, 0.0, 1.0, 1.0]]},
            "gamefont_large": {"pages": ["p0", ""], "glyphs": [[65, 0, 12, 0, 10, 2, 20, 0.0, 0.0, 1.0, 1.0]]},
        }
        self.assertEqual(zero_font.incomplete_hud_fonts(fonts, {"p0": "textures/p0.png"}), [])
        fonts["gamefont_large"]["glyphs"].append([228, 1, 12, 0, 10, 2, 20, 0.0, 0.0, 1.0, 1.0])
        problems = zero_font.incomplete_hud_fonts(fonts, {"p0": "textures/p0.png"})
        self.assertEqual(len(problems), 1)
        self.assertIn("gamefont_large", problems[0])

    def test_companion_hud_fonts_accept_a8_pages_and_blank_space_sentinels(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fonts_dir = root / "Fonts"
            fonts_dir.mkdir()
            chunks_list = []
            for role in ("tiny", "small_rema", "medium_rema", "large_rema"):
                tex = tex_chunk(f"{role}_p0", zero_texture.A8, 2, 2, bytes([255, 255, 0, 0]))
                rows = [
                    (65, 0, 10, 0, 8, 2, 16, 0.0, 0.0, 1.0, 1.0),
                    (32, 255, 4, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0),
                ]
                chunks_list.append(font_chunk(f"gamefont_{role}", [tex], rows))
            (fonts_dir / "arialblack_default.lvl").write_bytes(archive(*chunks_list))
            zero_mod_options.write_hud_fonts(root, root / "out")
            tier_json = root / "out/common/hud/fonts/default.json"
            self.assertTrue(tier_json.is_file())
            payload = json.loads(tier_json.read_text(encoding="utf-8"))
            self.assertEqual(
                sorted(payload["fonts"].keys()),
                ["gamefont_large", "gamefont_medium", "gamefont_small", "gamefont_tiny"],
            )


if __name__ == "__main__":
    unittest.main()
