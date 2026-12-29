"""tools/extract.py write_cape: what a 2004 unit wears on a bone (Dooku's and Vader's capes)."""
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import extract  # noqa: E402
from zero_hash import crc  # noqa: E402

IDENTITY = [1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0, 0, 0, 0, 0, 1.0]


def chunk(tag, body):
    return tag + struct.pack("<I", len(body)) + body + bytes(-len(body) % 4)


def bank(name, clips):
    """A bank of one-frame clips: per clip its joints, each a name, a turn (none, or half a turn about z) and a place."""
    curves = struct.pack("<8h", 0, 0, 0, 2047, 0, 0, 2047, 0)
    turns = {"none": (0, 2, 4, 6), "half": (8, 10, 12, 14)}
    mina = b"".join(struct.pack("<IIIHH", 0, 0, crc(clip), 1, len(joints)) for clip, joints in clips)
    tnja = b"".join(struct.pack("<I4I3I4f", crc(joint), *turns[turn], 0, 0, 0, *place, 0.0)
                    for _, joints in clips for joint, turn, place in joints)
    blob = bytes(20) + struct.pack("<I", len(clips))
    blob += b"".join(tag + struct.pack("<I", len(body)) + body for tag, body in ((b"MINA", mina), (b"TNJA", tnja), (b"TADA", curves)))
    return chunk(b"zaa_", chunk(b"NAME", name.encode() + b"\0") + chunk(b"BIN_", blob))


class CapeTests(unittest.TestCase):
    def setUp(self):
        reference, root = ("root", "half", (0, 5, 0)), ("root", "none", (0, 0, 0))
        body = bank("robe_anim", [
            ("idle", [reference, root, ("hem", "none", (0, -1, 0))]),
            # A joint the model leaves out turns and moves what hangs under the root.
            ("runforward", [reference, root, ("hinge", "half", (0, 3, 1)), ("hem", "none", (2, 1, 0))]),
        ]) + bank("other", [("idle", [("hem", "none", (9, 9, 9))])])
        self.data = b"ucfb" + struct.pack("<I", len(body)) + body
        self.skeletons = {"robe": {"names": ["root", "hem"], "parents": ["", "root"], "local": [IDENTITY] * 2, "model": [IDENTITY] * 2}}
        self.models = {"robe": [{
            "positions": [(0, 0, 0), (1, 0, 0), (0, 1, 0)], "normals": [(0, 0, 1)] * 3, "uvs": [(0, 0)] * 3,
            "indices": [0, 1, 2], "joints": [0, 0, 1], "texture": "robe_cloth",
            "skinJoints": [0, 1, 0, 0, 0, 0, 1, 0, 0], "skinWeights": [0.5, 0.5, 0, 1, 0, 0, 1, 0, 0],
        }]}

    def test_a_worn_model_keeps_its_weights_and_both_clips(self):
        unit = {"GeometryAddon": "Robe", "AnimationAddon": "robe_anim", "AddonAttachJoint": "bone_ribcage"}
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "addons"
            self.assertEqual(extract.write_cape(self.data, self.models, self.skeletons, unit, out), {"robe_cloth"})
            clips = json.loads((out / "robe_anims.json").read_text(encoding="utf-8"))["clips"]
            self.assertEqual(sorted(clips), ["idle", "runforward"])
            floats = (out / "robe_anims.bin").read_bytes()
            for name, hem in (("idle", (0, 0, 0, 1, 0, -1, 0)), ("runforward", (0, 0, 1, 0, -2, 2, 1))):
                self.assertEqual(clips[name]["tracks"], [0, 1])
                keys = struct.unpack_from("<14f", floats, clips[name]["offset"] * 4)
                self.assertEqual((keys[:7], keys[7:]), ((0, 0, 0, 1, 0, 0, 0), hem))
            header, streams = (out / "robe.draw").read_bytes().split(b"\n", 1)
            weights = json.loads(header)["parts"][0]["vertexStreams"]["weights"]
            self.assertEqual(struct.unpack_from("<3f", streams, weights), (0.5, 0.5, 0.0))

    def test_a_unit_without_one_writes_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "addons"
            for unit in ({}, {"GeometryAddon": "missing"}):
                self.assertEqual(extract.write_cape(self.data, self.models, self.skeletons, unit, out), set())
            self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
