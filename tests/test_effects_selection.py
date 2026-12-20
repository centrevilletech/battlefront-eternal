"""Selected mission FX, using small synthetic world, side and sky packages."""

import json
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "tools"), str(HERE)]
from test_addon_import import chunk, ucfb
from test_extract_swbf2 import _make_entc, _make_wpnc
from test_swbf2_readers import cfg_data, cfg_scop, lvl
from zero_hash import fnv1a
import zero_fx2 as fx
import zero_mod2


def group(name, *geometry):
    return chunk(b"fx__", chunk(b"NAME", struct.pack("<I", fnv1a(name))) +
                 cfg_data("ParticleEmitter") + cfg_scop(cfg_data("Geometry"), cfg_scop(*geometry)))


def dome(name):
    sky = chunk(b"sky_", cfg_data("DomeInfo") + cfg_scop(
        cfg_data("DomeModel"), cfg_scop(cfg_data("Geometry", "clouds")),
        cfg_data("DomeModel"), cfg_scop(cfg_data("Geometry", "dome"),
            cfg_data("MovementScale", 0.25), cfg_data("Offset", 20),
            cfg_data("Effect", name, "tip", 2), cfg_data("Effect", name, "absent", 1))))
    mesh = chunk(b"modl", chunk(b"NAME", b"dome\0"))
    rig = chunk(b"skel", chunk(b"INFO", b"dome\0" + struct.pack("<H", 1))
                + chunk(b"NAME", b"Tip\0") + chunk(b"PRNT", b"\0")
                + chunk(b"XFRM", struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, 20, 30, -6000)))
    sheet = group(name, cfg_data("Type", "ANIMATED"), cfg_data("Texture", "Sheet"),
                  cfg_data("FrameSize", 32), cfg_data("TotalFrames", 16),
                  cfg_data("TimePerFrame", 0.05), cfg_data("Looping", 0))
    return sky + mesh + rig + sheet


def read(path, *names):
    return {"name": "ReadDataFile", "args": [path, *names]}


def pack(world, *others, calls=()):
    with TemporaryDirectory() as root:
        sources = [(world, fx.package_sections(world, [])[:1]), *others]
        manifest = {"script": "bay_con", "calls": calls}
        with patch.object(fx, "sources", return_value=sources):
            out = fx.write_pack(None, Path(root), "bay", manifest)
        return json.loads((out / "effects.json").read_bytes())


class MissionEffects(unittest.TestCase):
    def test_selected_space_layer_owns_the_rig_group_and_sheet(self):
        world = ucfb(group("flare", cfg_data("Texture", "wrong")))
        sky = ucfb(lvl("wrong", dome("wrong")), lvl("ring", dome("flare")))
        sections = fx.package_sections(sky, ["ring"])
        original = fx.resources

        def inventory(sources):
            defs, models, rigs, images = original(sources)
            size = 128 if sources[0][0] is sky else 64
            images["sheet"] = (size, size, bytes(size * size * 4))
            return defs, models, rigs, images

        with patch.object(fx, "resources", inventory):
            data = pack(world, (sky, sections), calls=[read("spa/spa_sky.lvl", "ring")])
        row, = data["instances"]
        self.assertEqual(row["matrix"][12:15], [20, 30, -6000])
        self.assertEqual(row["sky"], {"name": "flare", "source": "bay/spa_sky.lvl;ring",
                                      "layer": 1, "model": "dome", "follow": [0.25, 20]})
        self.assertEqual((row["hardpoint"], row["repeat"]), ("tip", 2))
        self.assertEqual(data["missing"]["hardpoints"], [["dome", "flare", "absent"]])
        emitter, = data["effects"][row["effect"]]
        sprite = emitter["geometry"]
        self.assertEqual(sprite["skyFollow"], [0.25, 20])
        self.assertEqual((sprite["frameColumns"], sprite["frameRows"], sprite["totalFrames"]), (4, 4, 16))
        self.assertFalse(sprite["looping"])
        self.assertEqual(sprite["texture"], "sky/sheet")
        self.assertTrue(data["textures"]["sky/sheet"].startswith("sky/textures/"))

    def test_engine_renames_require_the_same_vehicle_offset_and_unique_identity_root(self):
        for (name, model, old), new in fx.ENGINE_ROOTS.items():
            with self.subTest(name=name):
                props = [("GeometryName", model + ".MSH"), ("ContrailEffect", "trail"),
                         ("ContrailAttachPoint", old.upper() + " "), ("ContrailAttachOffset", "2 3 4")]
                identity = fx.IDENTITY
                rig = {"names": [new], "parents": [""], "model": [identity]}
                result, missing = fx.mounting_points({name: props}, {model: rig})
                self.assertFalse(missing)
                row, = result[name]["mounts"]
                self.assertEqual((row["joint"], row["matrix"][12:15]), (new, [2, 3, 4]))
                shifted = identity.copy()
                shifted[12] = 42
                exact = {"names": [new, old], "parents": ["", new], "model": [identity, shifted]}
                result, _ = fx.mounting_points({name: props}, {model: exact})
                self.assertEqual(result[name]["mounts"][0]["matrix"][12], 44)
                for bad, roots in [({name: props[:-1]}, rig), ({"different": props}, rig),
                                   ({name: props}, {**rig, "model": [shifted]}),
                                   ({name: props}, {**exact, "names": [new, "extra"], "parents": ["", ""]})]:
                    result, missing = fx.mounting_points(bad, {model: roots})
                    self.assertFalse(result)
                    self.assertTrue(missing)

    def test_unmatched_damage_joints_keep_each_offset_and_source_without_renumbering(self):
        props = [("DamageStartPercent", "55"), ("DamageEffect", "smoke"), ("DamageAttachPoint", "hp_damage_1")]
        source = {"archive": 2, "package": "0abc0abc"}
        rig = {"names": ["hp_damage_3"], "model": [fx.IDENTITY], "source": source}
        props = props + [("DamageAttachOffset", "1 0 0")] + props + [("DamageAttachOffset", "-1 0 0")]
        records = []
        result, missing = fx.mounting_points({"ship": props}, {"ship": rig}, unresolved=records)
        self.assertEqual((result, len(missing)), ({}, 1))
        self.assertEqual([row["offset"] for row in records], ["1 0 0", "-1 0 0"])
        self.assertEqual(records[0]["candidates"], ["hp_damage_3"])
        self.assertEqual(records[0]["source"], source)

    def test_a_world_dome_takes_priority_over_the_external_sky(self):
        external = ucfb(lvl("ring", dome("other")))
        data = pack(ucfb(dome("smoke")), (external, fx.package_sections(external, ["ring"])),
                    calls=[read("spa/spa_sky.lvl", "ring")])
        row, = data["instances"]
        self.assertEqual(row["sky"]["source"], "bay/bay.lvl")
        self.assertEqual(row["sky"]["name"], "smoke")

    def test_rectangular_nested_sheets_and_explicit_loop(self):
        child = [("Type", ["animated"], []), ("FrameSize", [32.], []), ("Looping", [1.], []),
                 ("TotalFrames", [6.], []), ("Texture", ["Sheet"], [])]
        nested = [("ParticleEmitter", [], [("Geometry", [], child)])]
        tree = [("ParticleEmitter", [], [("Geometry", [], [("Type", ["emitter"], []), *nested])])]
        particles = fx.emitters(tree)
        fx.particle_settings(tree, particles, {"sheet": (128, 64, None)})
        g = particles[0]["geometry"]["emitters"][0]["geometry"]
        self.assertEqual((g["frameColumns"], g["frameRows"], g["totalFrames"], g["looping"]), (4, 2, 6, True))
        with self.assertRaisesRegex(ValueError, "FrameSize"):
            fx.particle_settings(tree, particles, {"sheet": (127, 64, None)})

    def test_package_children_seed_the_whole_weapon_walk_but_an_exact_class_wins(self):
        side = ucfb(lvl("team", _make_entc("pilot", "soldier", [("WeaponName1", "gun")]),
                         _make_entc("pilot_default", "soldier", [("JetEffect", "wrong")]),
                         _make_wpnc("gun", "cannon", [("OrdnanceName", "shot")]),
                         _make_wpnc("shot", "bolt", [("ImpactEffect", "hit")]).replace(b"wpnc", b"ordc"),
                         group("hit"), group("wrong")),
                    lvl("solo", _make_entc("solo", "soldier", []),
                        _make_entc("unrelated", "soldier", [("JetEffect", "wrong")])))
        world = ucfb(_make_entc("team", "soldier", [("JetEffect", "wrong")]))
        data = pack(world, (side, fx.package_sections(side, ["team", "solo"])),
                    calls=[read("side/local.lvl", "team", "solo")])
        self.assertEqual(list(data["effects"]), ["hit"])
        self.assertEqual(data["links"]["entc/pilot"]["WeaponName1"], ["wpnc/gun"])
        self.assertEqual(data["bindings"]["ordc/shot"]["ImpactEffect"], ["hit"])

    def test_a_side_only_replacement_refreshes_only_its_missions(self):
        rows = {"bay": [{"script": name} for name in ("red", "blue", "extra")]}
        selected = {"red": {"sides": {"west": []}}, "blue": {"sides": {"east": []}}}
        west = {"script": "red", "calls": [read("side/west.lvl", "pilot")]}
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "maps/bay"
            folder.mkdir(parents=True)
            (folder / "map.json").write_text(json.dumps({"missions": selected}))
            def record(_, name):
                self.assertEqual(name, "red")
                return west
            changed = zero_mod2.changed_effect_missions(
                root, rows, {"sides": ["west"], "common": False}, {"extra"}, record, None, [])
            self.assertEqual(changed, {"bay": [west]})
