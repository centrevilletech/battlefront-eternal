"""Synthetic tests for SWBF2 script-only asteroid fill importing (tools/extract_swbf2.py).

Verifies live model gathering, material/texture export, narrow map class export
(including genuinely available ChildAsteroid chains), permitted map/source scope,
and absence of static geometry/collision baking or alias guessing. Nothing retail.
"""

import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))

from test_addon_import import chunk, ucfb, write  # noqa: E402
from test_extract_swbf2 import _make_entc, _make_inst, _make_modl_swbf2, _make_regn, _make_tex  # noqa: E402
from test_language import text as locl_archive  # noqa: E402
from test_scripts2 import body as lua_body, script as lua_script  # noqa: E402
from test_swbf2_readers import lvl  # noqa: E402
import zero_model  # noqa: E402


def _make_bumped_modl_swbf2(name, tex_name, bump_name, verts=None, attachment=None):
    verts = verts or [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (0.0, 4.0, 0.0)]
    info72 = struct.pack("<4i6f6f2i", 1, 1, 1, 0, 0, 0, 0, 4, 4, 0, 0, 0, 0, 4, 4, 0, 0, 1)
    mtrl = struct.pack("<6I", zero_model.SWBF2_BUMPMAP | zero_model.SWBF2_NORMAL, 0xFFFFFFFF, 0xFFFFFFFF, 0, 0, 0) + b"\x00"
    flags = zero_model.POS | zero_model.NORMAL | zero_model.TANGENTS | zero_model.UV
    vbuf_body = bytearray(struct.pack("<III", len(verts), 56, flags))
    for x, y, z in verts:
        vbuf_body.extend(struct.pack("<6f", x, y, z, 0.0, 1.0, 0.0))
        vbuf_body.extend(struct.pack("<6f", 1.0, 0.0, 0.0, 0.0, 0.0, 1.0))
        vbuf_body.extend(struct.pack("<2f", 0.5, 0.5))
    ibuf_body = struct.pack("<I3H", 3, 0, 1, 2)
    segm = chunk(
        b"segm",
        chunk(b"INFO", struct.pack("<III", zero_model.TRI_LIST, len(verts), 1))
        + chunk(b"MTRL", mtrl)
        + chunk(b"RTYP", b"Bump\x00")
        + (chunk(b"BNAM", attachment.encode() + b"\x00") if attachment else b"")
        + chunk(b"TNAM", struct.pack("<I", 0) + tex_name.encode() + b"\x00")
        + chunk(b"TNAM", struct.pack("<I", 1) + bump_name.encode() + b"\x00")
        + chunk(b"VBUF", bytes(vbuf_body))
        + chunk(b"IBUF", ibuf_body),
    )
    return chunk(b"modl", chunk(b"NAME", name.encode() + b"\x00") + chunk(b"INFO", info72) + segm)


def _make_coll(name, verts=None, faces=None):
    verts = verts or [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (0.0, 4.0, 0.0)]
    faces = faces or [(0, 1, 2)]
    info = struct.pack("<4I6f", len(verts), len(faces), 1, 0, 0, 0, 0, 4, 4, 0)
    posi = b"".join(struct.pack("<3f", *v) for v in verts)
    leaves = b"".join(
        chunk(b"LEAF", struct.pack(f"<B6B{len(f)}H", len(f), 0, 0, 0, 255, 255, 255, *f))
        for f in faces
    )
    return chunk(
        b"coll",
        chunk(b"NAME", name.encode() + b"\x00")
        + chunk(b"INFO", info)
        + chunk(b"POSI", posi)
        + chunk(b"TREE", leaves),
    )


def _make_skel(name, bones):
    """bones: list of (bone_name, parent_name, (tx, ty, tz))."""
    names_raw = b"".join(b.encode() + b"\x00" for b, _, _ in bones)
    parents_raw = b"".join(p.encode() + b"\x00" for _, p, _ in bones)
    xfrms = b"".join(
        struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, tx, ty, tz)
        for _, _, (tx, ty, tz) in bones
    )
    return chunk(
        b"skel",
        chunk(b"INFO", name.encode() + b"\x00" + struct.pack("<H", len(bones)))
        + chunk(b"NAME", names_raw)
        + chunk(b"PRNT", parents_raw)
        + chunk(b"XFRM", xfrms),
    )


def _extract_map(game, out, map_id, archive, *, manifests=None, env_extra=None):
    import extract as extract_mod
    import extract_swbf2

    extract_swbf2.MAPPED.clear()
    extract_swbf2.CLASSES.clear()
    env = {"BFE_FAMILY": "swbf2", **(env_extra or {})}
    with mock.patch.dict(os.environ, env):
        with mock.patch.object(extract_swbf2, "GAME", game), \
             mock.patch.object(extract_swbf2, "PUBLIC", out), \
             mock.patch.object(extract_mod, "GAME", game), \
             mock.patch.object(extract_mod, "PUBLIC", out), \
             mock.patch.object(extract_mod, "map_archive", return_value=archive):
            extract_swbf2.extract_map_swbf2(map_id, [], manifests=manifests or [])


class Swbf2AsteroidImportTests(unittest.TestCase):
    def test_manifest_request_parser_extracts_region_and_path_classes(self):
        from extract_swbf2 import _asteroid_fill_classes, _manifest_asteroid_requests

        manifests = [
            None,
            {"calls": [
                {"name": "FillAsteroidRegion", "args": ["reg1", "Ast_One.odf", 30, 1, 0, 0, -1, 0, 0]},
                {"function": "FillAsteroidPath", "args": ["path1", 60, "  AST_TWO ", 25, 2, 1, 1, 0, -1, -1]},
                {"name": "FillAsteroidRegion", "args": ["reg2", "ast_one", 10]},
                {"name": "FillAsteroidRegion", "args": ["too_short"]},
                {"name": "FillAsteroidPath", "args": ["short_path", 10]},
                {"name": "FillAsteroidRegion", "args": ["bad_type", 42, 10]},
                {"name": "SetMemoryPoolSize", "args": ["Asteroid", 80]},
            ]},
        ]
        self.assertEqual(_manifest_asteroid_requests(manifests), ["ast_one", "ast_two"])
        catalog = {
            "ast_one": {"base": "asteroid", "props": [("GeometryName", "mesh_one")]},
            "ast_two": {"base": "prop", "props": [("GeometryName", "mesh_two")]},
        }
        self.assertEqual(_asteroid_fill_classes(manifests, catalog), ["ast_one"])

    def test_script_only_region_and_path_asteroids_export_models_textures_classes_without_placing(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            hull_cls = _make_entc("spa_hull", "prop", [("GeometryName", "spa_hull")])
            sys_cls = _make_entc("spa_sys", "armedbuilding", [("GeometryName", "spa_sys")])
            reg_ast = _make_entc("ast_region", "asteroid", [
                ("GeometryName", "Ast_Region_Mesh"),
                ("MinSpeed", "1.0"),
                ("MaxSpeed", "3.0"),
                ("MinOmega", "0.0"),
                ("MaxOmega", "0.5"),
                ("MaxHealth", "12000.0"),
            ])
            path_ast = _make_entc("ast_path", "asteroid", [
                ("GeometryName", "ast_path_mesh"),
                ("MinSpeed", "0.0"),
                ("MaxSpeed", "1.0"),
                ("MaxHealth", "7000.0"),
            ])
            unused_ast = _make_entc("ast_unused", "asteroid", [
                ("GeometryName", "ast_unused_mesh"),
                ("MaxHealth", "50.0"),
            ])
            base_wrld = chunk(
                b"wrld",
                chunk(b"NAME", b"spa1\x00")
                + _make_inst("spa_hull", "hull_1", (0.0, 0.0, 0.0))
                + _make_inst("spa_sys", "sys_1", (10.0, 0.0, 0.0))
                + _make_regn("box", "ast_box", (0.0, 0.0, 0.0), (50.0, 50.0, 50.0)),
            )
            map_path = game / "spa/spa1.lvl"
            write(map_path, ucfb(
                _make_tex("hull_tex"),
                _make_tex("sys_tex"),
                _make_tex("ast_reg_tex"),
                _make_tex("ast_reg_bump"),
                _make_tex("ast_path_tex"),
                _make_tex("ast_unused_tex"),
                _make_modl_swbf2("spa_hull", "hull_tex"),
                _make_modl_swbf2("spa_sys", "sys_tex"),
                _make_skel("ast_region_mesh", [("root", "", (0.0, 0.0, 0.0)), ("hp_1", "root", (3.0, 0.0, 0.0))]),
                _make_bumped_modl_swbf2(
                    "ast_region_mesh",
                    "ast_reg_tex",
                    "ast_reg_bump",
                    verts=[(0.0, 0.0, 0.0), (200.0, 0.0, 0.0), (0.0, 200.0, 0.0)],
                    attachment="root",
                ),
                _make_coll("ast_region_mesh"),
                _make_modl_swbf2("ast_path_mesh", "ast_path_tex"),
                _make_modl_swbf2("ast_unused_mesh", "ast_unused_tex"),
                hull_cls,
                sys_cls,
                reg_ast,
                path_ast,
                unused_ast,
                base_wrld,
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["ast_box", "AST_REGION", 25, 2, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidPath", "args": ["ast_path_1", 60, "Ast_Path", 20, 1, 1, 1, 0, -1, -1]},
                ]
            }
            _extract_map(game, out, "spa1", map_path, manifests=[manifest])

            mdir = out / "maps/spa1"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            # Narrow class export: only placed classes + script-requested asteroid classes.
            self.assertIn("ast_region", mj["classes"])
            self.assertIn("ast_path", mj["classes"])
            self.assertNotIn("ast_unused", mj["classes"])
            self.assertEqual(mj["classes"]["ast_region"]["base"], "asteroid")
            self.assertEqual(dict(mj["classes"]["ast_region"]["properties"])["MaxHealth"], "12000.0")
            self.assertEqual(dict(mj["classes"]["ast_path"]["properties"])["GeometryName"], "ast_path_mesh")

            # Live prop geometry, materials, skeletons, and textures exported.
            self.assertIn("ast_region_mesh", pj["models"])
            self.assertIn("ast_path_mesh", pj["models"])
            self.assertNotIn("ast_unused_mesh", pj["models"])
            reg_part, = pj["models"]["ast_region_mesh"]
            self.assertEqual(reg_part["texture"], "ast_reg_tex")
            self.assertEqual(reg_part["bump"], "ast_reg_bump")
            self.assertIn("tangent", reg_part["vertexStreams"])
            self.assertEqual([b["name"] for b in pj["skeletons"]["ast_region_mesh"]], ["root", "hp_1"])
            self.assertIn("ast_region_mesh", pj["collision"])
            self.assertEqual(pj["collision"]["ast_path_mesh"]["triangleCount"], 1)
            self.assertEqual(pj["collision"]["ast_region_mesh"]["triangleCount"], 1)

            tex_keys = {k.lower() for k in mj["textures"]}
            self.assertTrue({"ast_reg_tex", "ast_reg_bump", "ast_path_tex"} <= tex_keys)
            self.assertNotIn("ast_unused_tex", tex_keys)
            for key in ("ast_reg_tex", "ast_reg_bump", "ast_path_tex"):
                self.assertTrue((mdir / mj["textures"][key]).is_file())

            # Zero static placement or world baking, and unplaced mesh vertices do not expand world bounds.
            self.assertEqual([o["class"] for o in pj["instances"]], ["spa_sys"])
            self.assertEqual([o["class"] for o in mj["placedObjects"]], ["spa_sys"])
            self.assertEqual([o["class"] for o in mj["instances"]], ["spa_hull", "spa_sys"])
            self.assertEqual([m["texture"] for m in mj["meshes"]], ["hull_tex"])
            self.assertEqual((mdir / "collision_index.bin").stat().st_size, 0)
            self.assertEqual(mj["bounds"]["max"], [50.0, 50.0, 50.0])

    def test_child_asteroids_resolve_recursively_skip_missing_and_ignore_non_asteroids(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            parent_ast = _make_entc("ast_large", "asteroid", [
                ("GeometryName", "ast_large_m"),
                ("ChildAsteroid", "ast_med hp_1"),
                ("ChildAsteroid", "ast_missing_child hp_2"),
                ("ChildAsteroid", "not_asteroid_child hp_3"),
            ])
            child_ast = _make_entc("ast_med", "asteroid", [
                ("GeometryName", "ast_med_m"),
                ("ChildAsteroid", "ast_small hp_1"),
                ("ChildAsteroid", "ast_large hp_2"),  # Cycle back to parent.
            ])
            grandchild_ast = _make_entc("ast_small", "asteroid", [
                ("GeometryName", "ast_small_m"),
            ])
            prop_child = _make_entc("not_asteroid_child", "prop", [
                ("GeometryName", "prop_child_m"),
            ])
            base_wrld = chunk(b"wrld", chunk(b"NAME", b"spa7\x00"))
            map_path = game / "spa/spa7.lvl"
            write(map_path, ucfb(
                _make_tex("t_large"),
                _make_tex("t_med"),
                _make_tex("t_small"),
                _make_tex("t_prop"),
                _make_modl_swbf2("ast_large_m", "t_large"),
                _make_modl_swbf2("ast_med_m", "t_med"),
                _make_modl_swbf2("ast_small_m", "t_small"),
                _make_modl_swbf2("prop_child_m", "t_prop"),
                parent_ast,
                child_ast,
                grandchild_ast,
                prop_child,
                base_wrld,
            ))

            manifest = {
                "calls": [{"name": "FillAsteroidRegion", "args": ["r1", "ast_large", 40, 3, 1, 1, 0, -1, -1]}]
            }
            _extract_map(game, out, "spa7", map_path, manifests=[manifest])

            mdir = out / "maps/spa7"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(sorted(mj["classes"]), ["ast_large", "ast_med", "ast_small"])
            self.assertEqual(sorted(pj["models"]), ["ast_large_m", "ast_med_m", "ast_small_m"])
            self.assertNotIn("ast_missing_child", mj["classes"])
            self.assertNotIn("not_asteroid_child", mj["classes"])
            self.assertNotIn("prop_child_m", pj["models"])
            self.assertNotIn("t_prop", {k.lower() for k in mj["textures"]})
            self.assertTrue({"t_large", "t_med", "t_small"} <= {k.lower() for k in mj["textures"]})
            # Original authored ChildAsteroid properties remain verbatim on parent class.
            child_props = [v for k, v in mj["classes"]["ast_large"]["properties"] if k == "ChildAsteroid"]
            self.assertEqual(child_props, ["ast_med hp_1", "ast_missing_child hp_2", "not_asteroid_child hp_3"])

    def test_missing_script_classes_are_never_aliased_or_synthesized(self):
        """Mirrors spa1g_1flag: script requests ast_01/ast_02 while archive only holds ast_03."""
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            ast_03 = _make_entc("spa1_prop_asteroid_03", "asteroid", [
                ("GeometryName", "spa1_prop_asteroidLG_03"),
            ])
            map_path = game / "spa/spa1.lvl"
            write(map_path, ucfb(
                _make_tex("ast03_tex"),
                _make_modl_swbf2("spa1_prop_asteroidlg_03", "ast03_tex"),
                ast_03,
                chunk(b"wrld", chunk(b"NAME", b"spa1\x00")),
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["asteroid_region1", "spa1_prop_asteroid_02", 30, 1, 0, 0, -1, 0, 0]},
                    {"name": "FillAsteroidPath", "args": ["asteroid_path1", 10, "spa1_prop_asteroid_01", 75, 1, 0, 0, -1, 0, 0]},
                ]
            }
            _extract_map(game, out, "spa1", map_path, manifests=[manifest])

            mdir = out / "maps/spa1"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(mj["classes"], {})
            self.assertEqual(pj["models"], {})
            self.assertEqual(pj["instances"], [])
            self.assertNotIn("ast03_tex", {k.lower() for k in mj["textures"]})
            self.assertNotIn("missingClasses", mj)

    def test_missing_geometry_name_does_not_alias_unrelated_model_of_class_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            broken_geom = _make_entc("ast_broken", "asteroid", [("GeometryName", "absent_mesh")])
            non_ast = _make_entc("prop_not_ast", "prop", [("GeometryName", "prop_mesh")])
            map_path = game / "spa/spa4.lvl"
            write(map_path, ucfb(
                _make_tex("decoy_tex"),
                _make_tex("prop_tex"),
                _make_modl_swbf2("ast_broken", "decoy_tex"),
                _make_modl_swbf2("prop_mesh", "prop_tex"),
                broken_geom,
                non_ast,
                chunk(b"wrld", chunk(b"NAME", b"spa4\x00")),
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["r1", "ast_broken", 10, 1, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["r1", "prop_not_ast", 10, 1, 1, 1, 0, -1, -1]},
                ]
            }
            _extract_map(game, out, "spa4", map_path, manifests=[manifest])

            mdir = out / "maps/spa4"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(list(mj["classes"]), ["ast_broken"])
            self.assertEqual(pj["models"], {})
            self.assertNotIn("decoy_tex", {k.lower() for k in mj["textures"]})
            self.assertNotIn("prop_tex", {k.lower() for k in mj["textures"]})

    def test_inherited_asteroid_and_extra_world_stay_within_permitted_scope(self):
        """Mirrors spa14: primary world + extra world supply asteroid classes, while
        unloaded BFE_MOD_PARENTS classes remain out of scope."""
        import zero_addon

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            own = Path(tmp) / "mods/pack/356/data/_LVL_PC"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())
            write(own / "mission.lvl", ucfb(lua_script("spa14g_ass", lua_body("loom"))))

            primary = game / "spa/spa9.lvl"
            write(primary, ucfb(
                _make_tex("debris_tex"),
                _make_modl_swbf2("debris_mesh", "debris_tex"),
                _make_entc("spa_prop_debris1", "asteroid", [("GeometryName", "debris_mesh"), ("MaxHealth", "30000.0")]),
                chunk(b"wrld", chunk(b"NAME", b"spa9\x00")),
                lvl("spa9_ass", chunk(b"wrld", chunk(b"NAME", b"spa9_ass\x00"))),
            ))
            extra = own / "356/spa7.lvl"
            write(extra, ucfb(
                _make_tex("jagged_tex"),
                _make_tex("frag_tex"),
                _make_modl_swbf2("jagged_mesh", "jagged_tex"),
                _make_modl_swbf2("frag_mesh", "frag_tex"),
                _make_entc("ast_base", "asteroid", [
                    ("GeometryName", "jagged_mesh"),
                    ("ChildAsteroid", "ast_frag hp_1"),
                ]),
                _make_entc("ast_derived", "ast_base", [("MaxHealth", "12000.0")]),
                _make_entc("ast_frag", "asteroid", [("GeometryName", "frag_mesh")]),
                chunk(b"wrld", chunk(b"NAME", b"spa7\x00")),
            ))
            unloaded_parent = Path(tmp) / "parent.lvl"
            write(unloaded_parent, ucfb(
                _make_tex("forbidden_tex"),
                _make_modl_swbf2("forbidden_mesh", "forbidden_tex"),
                _make_entc("ast_out_of_scope", "asteroid", [("GeometryName", "forbidden_mesh")]),
            ))
            plan = {
                "spa14": {
                    "worlds": [
                        {"read": "spa/spa9.lvl", "path": str(primary), "key": None},
                        {"read": "dc:356/spa7.lvl", "path": str(extra), "key": "world.356.spa7"},
                    ],
                    "sky": None,
                    "mission": str(own / "mission.lvl"),
                }
            }
            plan_path = Path(tmp) / "worlds.json"
            write(plan_path, json.dumps(plan).encode())

            manifest = {
                "script": "spa14g_ass",
                "calls": [
                    {"name": "ReadDataFile", "args": ["SPA\\spa9.lvl", "spa9_ass"]},
                    {"name": "ReadDataFile", "args": ["dc:356\\spa7.lvl"]},
                    {"name": "FillAsteroidRegion", "args": ["Ast_02", "ast_derived", 32, 3, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["wreckField", "spa_prop_debris1", 80, 3, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["wreckField", "ast_out_of_scope", 10, 3, 1, 1, 0, -1, -1]},
                ],
            }
            try:
                _extract_map(
                    game,
                    out,
                    "spa14",
                    primary,
                    manifests=[manifest],
                    env_extra={
                        zero_addon.MOD_WORLDS: str(plan_path),
                        "BFE_MOD_PARENTS": str(unloaded_parent),
                    },
                )
            finally:
                zero_addon._MOD_WORLDS.clear()

            mdir = out / "maps/spa14"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(sorted(mj["classes"]), ["ast_derived", "ast_frag", "spa_prop_debris1"])
            self.assertEqual(mj["classes"]["ast_derived"]["base"], "asteroid")
            self.assertEqual(mj["classes"]["ast_derived"]["parents"], ["ast_base"])
            self.assertEqual(dict(mj["classes"]["ast_derived"]["properties"])["GeometryName"], "jagged_mesh")
            self.assertEqual(sorted(pj["models"]), ["debris_mesh", "frag_mesh", "jagged_mesh"])
            self.assertNotIn("ast_out_of_scope", mj["classes"])
            self.assertNotIn("forbidden_mesh", pj["models"])
            self.assertNotIn("forbidden_tex", {k.lower() for k in mj["textures"]})
            self.assertTrue({"debris_tex", "jagged_tex", "frag_tex"} <= {k.lower() for k in mj["textures"]})


if __name__ == "__main__":
    unittest.main()
