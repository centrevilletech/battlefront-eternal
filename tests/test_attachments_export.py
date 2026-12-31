import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from extract import animated_prop_animation, placed_attachments, prop_animation_bank, rig_parts, upright_xfrm
from xform import IDENTITY, mat4, mul


def chunk(tag, body):
    return tag + struct.pack("<I", len(body)) + body + b"\0" * (-len(body) % 4)


def soft_model(name, records, bmap, weights=None):
    """A model of one triangle with a soft skin (SKIN type 3: two weights
    out of 255 and three BMAP slots a vertex), its vertices in the model's
    space; with `weights`, its vertex buffer carries each vertex's first two
    weights as floats, as the retail tentacle's does."""
    positions = [(0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (1.0, 0.0, 0.0)]
    if weights:
        flags = 0b10 | 0b1000 | 0b100 | 0b100000 | 0b1000000000  # POS, BONE_W, BONE_IDX, NORMAL, UV
        vertices = b"".join(struct.pack("<3f2f4B3f2f", *pos, *w, 0, 0, 0, 0, 0.0, 1.0, 0.0, 0.0, 0.0) for pos, w in zip(positions, weights))
        stride = 44
    else:
        flags = 0b10 | 0b100000 | 0b1000000000  # POS, NORMAL, UV
        vertices = b"".join(struct.pack("<3f3f2f", *pos, 0.0, 1.0, 0.0, 0.0, 0.0) for pos in positions)
        stride = 32
    segment = (chunk(b"INFO", struct.pack("<III", 4, 3, 1)) + chunk(b"TNAM", struct.pack("<I", 0) + name.encode() + b"\0")
               + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2)) + chunk(b"VBUF", struct.pack("<III", 3, stride, flags) + vertices)
               + chunk(b"SKIN", struct.pack("<II", 3, 3) + bytes(b for record in records for b in record))
               + chunk(b"BMAP", struct.pack("<I", len(bmap)) + bytes(bmap)))
    info = struct.pack("<3I12f", 0, 0, 0, *([-1.0] * 3 + [1.0] * 3 + [0.0] * 3 + [1.0] * 3))
    return chunk(b"modl", chunk(b"NAME", name.encode() + b"\0") + chunk(b"INFO", info) + chunk(b"segm", segment))


class SoftSkinParts(unittest.TestCase):
    """The sarlacc tentacle is one soft-skinned segment over nine bones.
    Split by each triangle's first bone, its pieces came metres apart at
    every bend; it keeps its three bones and weights a vertex instead."""

    def setUp(self):
        moved = [1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0, 0, 5.0, 5.0, 5.0, 1.0]
        self.skeleton = {"names": ["root", "bone_a", "bone_b"], "parents": [None, "root", "root"], "local": [moved] * 3, "model": [moved] * 3}

    def parse(self, weights=None):
        from zero_model import parse_model
        data = soft_model("tentacle", [(255, 0, 1, 0, 0), (100, 50, 0, 1, 2), (0, 200, 0, 1, 2)], [2, 1, 0], weights)
        return parse_model(data, 8, len(data), {"tentacle": self.skeleton})[1]

    def test_each_vertex_keeps_its_three_bones_and_weights(self):
        part = self.parse()[0]
        self.assertEqual(part["joints"], [1, 0, 1], "the heaviest, as before")
        self.assertEqual(part["skinJoints"], [1, 2, 2, 2, 1, 0, 2, 1, 0], "every slot through BMAP")
        self.assertEqual([round(w, 4) for w in part["skinWeights"][3:6]], [round(100 / 255, 4), round(50 / 255, 4), round(105 / 255, 4)])

    def test_the_vertex_buffer_weights_are_the_exact_ones(self):
        part = self.parse(weights=[(1.0, 0.0), (0.4, 0.2), (0.0, 0.79)])[0]
        self.assertEqual([round(w, 4) for w in part["skinWeights"][3:6]], [0.4, 0.2, 0.4], "the third is what the two leave")
        self.assertEqual([round(w, 4) for w in part["skinWeights"][6:9]], [0.0, 0.79, 0.21])

    def test_a_soft_part_stays_whole_in_the_models_space(self):
        rigged = rig_parts(self.parse(), self.skeleton)
        self.assertEqual(len(rigged), 1, "not split by bone")
        self.assertIsNone(rigged[0]["bone"])
        self.assertEqual(rigged[0]["local_positions"][1], (0.0, 1.0, 0.0), "where it is, not carried into a bone's space")
        self.assertEqual(len(rigged[0]["skinJoints"]), 9)

    def test_hard_skinned_part_spanning_bones_stays_whole_when_requested(self):
        # One triangle spanning bone_a (1) and bone_b (2), plus a rigid single-bone part.
        spanning = {
            "texture": "hide",
            "positions": [(0.0, 1.0, 0.0), (1.0, 1.0, 0.0), (0.0, 2.0, 0.0)],
            "normals": [(0.0, 0.0, 1.0)] * 3,
            "uvs": [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)],
            "indices": [0, 1, 2],
            "joints": [1, 2, 2],
            "additive": False,
            "transparent": False,
            "material": {"flags": 1},
        }
        single = {**spanning, "joints": [1, 1, 1]}
        # Default splits by each triangle's first vertex bone.
        split = rig_parts([spanning], self.skeleton)
        self.assertEqual(len(split), 1)
        self.assertEqual(split[0]["bone"], "bone_a")
        # keep_hard_skin preserves multi-bone parts whole in model space with per-vertex joints,
        # while still placing single-bone parts in their bone's space.
        kept = rig_parts([spanning, single], self.skeleton, keep_hard_skin=True)
        self.assertEqual(len(kept), 2)
        self.assertIsNone(kept[0]["bone"])
        self.assertEqual(kept[0]["joints"], [1, 2, 2])
        self.assertEqual(kept[0]["local_positions"], spanning["positions"])
        self.assertEqual(kept[1]["bone"], "bone_a")


class PlacedAttachments(unittest.TestCase):
    def setUp(self):
        self.raw = [1, 0, 0, 0, 1, 0, 0, 0, 1, 10, 20, 30]
        self.records = [{"class": "bed", "xfrm": self.raw}]
        self.classes = {
            "bed": {"base": "prop", "props": [
                ("GeometryName", "bedframe"),
                ("AttachOdf", "jabba"), ("AttachToHardPoint", "hp_jabba"),
                ("AttachOdf", "crown"), ("AttachToHardPoint", "hp_top"),
                ("AttachOdf", "lamp"), ("AttachToHardPoint", "hp_top"),
                ("AttachOdf", "ghost"), ("AttachToHardPoint", "hp_top"),
            ]},
            "jabba": {"base": "animatedprop", "props": [("GeometryName", "jabba_body")]},
            "crown": {"base": "leafpatch", "props": []},
            "lamp": {"base": "light", "props": []},
            "ghost": {"base": "animatedprop", "props": [("GeometryName", "no_such_model")]},
        }
        jabba_local = list(IDENTITY)
        jabba_local[12:15] = [1, 2, 3]
        self.skeletons = {"bedframe": {"names": ["hp_jabba", "hp_top"], "model": [jabba_local, list(IDENTITY)]}}
        self.models = {"jabba_body": [{"texture": "jabba"}]}

    def test_geometry_attachment_becomes_an_instance_at_the_hardpoint(self):
        found = placed_attachments(self.records, self.classes, self.skeletons, self.models)
        self.assertEqual([kind for kind, _ in found], ["jabba"],
                         "foliage, lights and model-less attachments stay out")
        matrix = mat4(found[0][1])
        self.assertEqual(matrix[12:15], [11, 22, 33])

    def test_attached_prop_stands_upright_at_a_tipped_hardpoint(self):
        # hp_rancor's basis: Y mostly forward. Uprighting keeps the spot
        # and the facing (forward +X here), with Y straight up.
        m = [0.0, 0.924, -0.383, 0.0, 0.0, 0.383, 0.924, 0.0, 1.0, 0.0, 0.0, 0.0, -41.27, -17.8, -0.57, 1.0]
        raw = upright_xfrm(m)
        self.assertEqual(raw[3:6], [0.0, 1.0, 0.0])
        self.assertEqual(raw[6:9], [1.0, 0.0, 0.0])
        self.assertEqual(raw[9:12], [-41.27, -17.8, -0.57])
        # A yaw-only hardpoint (Jabba's bed) passes through unchanged.
        yaw = mat4([0, 0, -1, 0, 1, 0, 1, 0, 0, 5, 6, 7])
        self.assertEqual(upright_xfrm(yaw), [0, 0, -1, 0, 1, 0, 1, 0, 0, 5, 6, 7])

    def test_door_prefers_its_named_animation_bank_with_model_as_fallback(self):
        own = chunk(b"ucfb", chunk(b"zaa_", chunk(b"NAME", b"door_b\0")))
        shared = chunk(b"ucfb", chunk(b"zaa_", chunk(b"NAME", b"Door\0")))
        self.assertEqual(prop_animation_bank([own, shared], "door_b", "door"), (shared, ["Door"]))
        self.assertEqual(prop_animation_bank([own], "door_b", "door"), (own, ["door_b"]))
        self.assertEqual(prop_animation_bank([own], "other"), (None, []))

    def test_animated_prop_animation_parsing(self):
        jabba = {"base": "animatedprop", "props": [("Animation", "idle"), ("Animation", "grab"), ("AnimationTrigger", "grab hp_hotspot 3.0")]}
        trigger = {"action": "grab", "node": "hp_hotspot", "radius": 3.0}
        self.assertEqual(animated_prop_animation(jabba),
                         {"idle": "idle", "clips": ["idle", "grab"], "trigger": trigger, "triggers": [trigger]})
        trap = {"base": "animatedprop", "props": [("Animation", "idle"), ("AnimationTrigger", "open hp_trapradius 1.0 trap_open"), ("OpenSound", "trap_door_open")]}
        parsed = animated_prop_animation(trap)
        self.assertEqual(parsed["trigger"], {"action": "open", "node": "hp_trapradius", "radius": 1.0, "sound": "trap_open"})
        self.assertEqual(parsed["openSound"], "trap_door_open")
        door = {"base": "door", "props": [("Animation", "open"), ("AnimationTrigger", "hp_doorradius 2.0"), ("CloseSound", "door_close")]}
        self.assertEqual(animated_prop_animation(door)["trigger"], {"action": "open", "node": "hp_doorradius", "radius": 2.0})
        self.assertIsNone(animated_prop_animation({"base": "animatedprop", "props": []}))

    def test_the_sarlacc_tentacle_keeps_every_trigger_and_grab(self):
        """tat1_bldg_sarlacctentacle as Tatooine: Dune Sea's archive has it:
        four clips, three hotspots, three grabs (AttachTrigger, hash
        72306628), its swallow's sound and the camera flag."""
        tentacle = {"base": "animatedprop", "props": [
            ("AnimationName", "tat1_bldg_sarlacctentacle"), ("Animation", "idle"), ("Animation", "grab"), ("Animation", "grab1"), ("Animation", "grab2"),
            ("AnimationTrigger", "grab hp_hotspot 5.0"), ("AnimationTrigger", "grab1 hp_hotspot1 5.0"), ("AnimationTrigger", "grab2 hp_hotspot2 5.0"),
            ("AttachTrigger", "hp_active 1.5 grab human_rifle_thrown_flail 2.5 hp_camera die"),
            ("AttachTrigger", "hp_active 1.75 grab1 human_rifle_thrown_flail 2.5 hp_camera die"),
            ("AttachTrigger", "hp_active 2.0 grab2 human_rifle_thrown_flail 2.5 hp_camera die"),
            ("KillSoldierSound", "sarlacc_belch"), ("6d8fe606", "1"), ("0550a3b2", "1")]}
        parsed = animated_prop_animation(tentacle)
        self.assertEqual(parsed["clips"], ["idle", "grab", "grab1", "grab2"])
        self.assertEqual([(t["action"], t["node"], t["radius"]) for t in parsed["triggers"]],
                         [("grab", "hp_hotspot", 5.0), ("grab1", "hp_hotspot1", 5.0), ("grab2", "hp_hotspot2", 5.0)])
        self.assertEqual(parsed["attach"], [
            {"node": "hp_active", "radius": radius, "action": action, "clip": "human_rifle_thrown_flail", "window": 2.5}
            for radius, action in ((1.5, "grab"), (1.75, "grab1"), (2.0, "grab2"))])
        self.assertEqual(parsed["killSound"], "sarlacc_belch")
        self.assertTrue(parsed["deathCamera"])
        self.assertNotIn("fromStart", parsed)
        forklift = {"base": "animatedprop", "props": [("Animation", "basepose"), ("Animation", "activate"),
                    ("AnimationTrigger", "activate hp_activate 0.5"), ("6b014234", "1"), ("IdleDelay", "10.0")]}
        parsed = animated_prop_animation(forklift)
        self.assertEqual((parsed["idleDelay"], parsed["fromStart"]), (10.0, True))

    def test_missing_hardpoint_or_skeleton_is_skipped(self):
        self.skeletons = {"bedframe": {"names": ["hp_top"], "model": [list(IDENTITY)]}}
        self.assertEqual(placed_attachments(self.records, self.classes, self.skeletons, self.models), [])
        self.assertEqual(placed_attachments(self.records, self.classes, {}, self.models), [])

    def test_swbf2_placed_attachments_expands_geometry_and_skips_lights_and_foliage(self):
        from extract_swbf2 import _placed_attachments
        classes = {
            "bed": {"base": "prop", "props": [
                ("GeometryName", "bedframe"),
                ("AttachOdf", "jabba"), ("AttachToHardPoint", "hp_jabba"),
                ("AttachOdf", "torch"), ("AttachToHardPoint", "hp_light"),
                ("AttachOdf", "fern.odf"), ("AttachToHardPoint", "hp_fern"),
            ]},
            "jabba": {"base": "animatedprop", "props": [("GeometryName", "jabba_msh")]},
            "torch": {"base": "light", "props": [("GeometryName", "torch_msh")]},
            "fern": {"base": "grasspatch", "props": [("GeometryName", "fern_msh")]},
        }
        hp = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1.5, 2.5, -3.0, 1]
        skeletons = {"bedframe": {"names": ["hp_jabba", "hp_light", "hp_fern"], "model": [hp, hp, hp]}}
        models = {"jabba_msh": [{"part": 1}], "torch_msh": [{"part": 1}], "fern_msh": [{"part": 1}]}
        out = _placed_attachments(self.records, classes, skeletons, models)
        self.assertEqual(len(out), 1)
        self.assertEqual(out[0]["class"], "jabba")
        self.assertEqual(out[0]["xfrm"][9:12], [11.5, 22.5, 27.0])

    def test_swbf2_creature_that_seizes_is_a_live_object_with_clips_from_another_archive(self):
        import extract_swbf2
        from unittest import mock
        from zero_hash import crc
        hp = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1.5, 2.5, -3.0, 1]
        beast = [("GeometryName", "beast_msh"), ("AnimationName", "Beast_Bank"), ("Animation", "idle"), ("Animation", "grab"),
                 ("AnimationTrigger", "grab hp_hotspot 5.0"), ("attachtrigger", "hp_active 1.5 grab thrown_flail 2.5 hp_hotspot die")]
        classes = {
            "bed": {"base": "prop", "props": [("GeometryName", "bedframe"), ("AttachOdf", "beast"), ("AttachToHardPoint", "hp_beast"),
                                              ("AttachOdf", "idler"), ("AttachToHardPoint", "hp_beast")]},
            "beast": {"base": "animatedprop", "props": beast},
            "idler": {"base": "animatedprop", "props": beast[:4]},
        }
        skeletons = {"bedframe": {"names": ["hp_beast"], "model": [hp]}, "beast_msh": {"names": ["root", "hp_active"], "model": [hp, hp]}}
        bank = chunk(b"ucfb", chunk(b"zaa_", chunk(b"NAME", b"beast_bank\0") + chunk(b"BIN_", b"bank")))
        parsed = ([(crc("idle"), 0, 2, "i"), (crc("grab"), 0, 1, "g"), (crc("other"), 0, 1, "o")], b"")

        # The bank keys the first bone twice; the last record is the one that moves.
        def tracks(_bones, frames, _curves, _index):
            return [(0, [0.0] * 7 * frames), (0, [1.0] * 7 * frames)]

        def live(archives):
            creatures = extract_swbf2._Creatures(classes, skeletons, {"beast_msh": [{}]}, archives)
            placed = [{"name": "post", "class": "bed"}]
            with mock.patch.object(extract_swbf2.zero_anim, "parse_bank", return_value=parsed), \
                    mock.patch.object(extract_swbf2.zero_anim, "decode_clip", tracks):
                creatures.add(self.records, placed)
            return creatures, placed[1:]

        creatures, placed = live([chunk(b"ucfb", b""), bank])
        self.assertEqual([(p["class"], p["base"], p["model"], p["position"]) for p in placed],
                         [("beast", "animatedprop", "beast_msh", [11.5, 22.5, 27.0])])
        self.assertEqual(placed[0]["animation"]["attach"], [
            {"node": "hp_active", "radius": 1.5, "action": "grab", "clip": "human_rifle_thrown_flail", "window": 2.5}])
        clips = creatures.animations["beast_msh"]["clips"]
        self.assertEqual({k: (c["frames"], c["offset"], c["tracks"]) for k, c in clips.items()}, {"idle": (2, 0, [0]), "grab": (1, 14, [0])})
        self.assertEqual(list(creatures.floats), [1.0] * 21)
        # Without its bank it stays the drawing that the attached pack holds.
        creatures, placed = live([chunk(b"ucfb", b"")])
        self.assertEqual((placed, list(creatures.floats)), ([], []))
        # A bank of its name that does not read (no BIN_, or a torn BIN_) leaves it
        # that drawing too, instead of stopping the map's preparation.
        torn = chunk(b"ucfb", chunk(b"zaa_", chunk(b"NAME", b"beast_bank\0") + chunk(b"BIN_", b"bank")))
        headless = chunk(b"ucfb", chunk(b"zaa_", chunk(b"NAME", b"beast_bank\0")))
        for archives in ([torn], [headless]):
            creatures = extract_swbf2._Creatures(classes, skeletons, {"beast_msh": [{}]}, archives)
            placed = [{"name": "post", "class": "bed"}]
            creatures.add(self.records, placed)
            self.assertEqual(placed[1:], [])


if __name__ == "__main__":
    unittest.main()
