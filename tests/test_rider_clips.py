"""tools/zero_anim.py write_rider_clips: the clips vehicle seats name for their riders."""
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_anim  # noqa: E402
from zero_hash import crc  # noqa: E402


def chunk(tag, body):
    return tag + struct.pack("<I", len(body)) + body + bytes(-len(body) % 4)


def bank(name, clips):
    """A soldier bank of one-bone, one-frame clips, each at its own height."""
    curves = struct.pack("<4h", 0, 0, 0, 2047)
    mina = b"".join(struct.pack("<IIIHH", 0, 0, crc(clip), 1, 1) for clip, _ in clips)
    tnja = b"".join(struct.pack("<I4I3I4f", crc("bone_root"), 0, 2, 4, 6, 0, 0, 0, 0.0, height, 0.0, 0.0) for _, height in clips)
    blob = bytes(20) + struct.pack("<I", len(clips))
    blob += b"".join(tag + struct.pack("<I", len(body)) + body for tag, body in ((b"MINA", mina), (b"TNJA", tnja), (b"TADA", curves)))
    return chunk(b"zaa_", chunk(b"NAME", name.encode() + b"\0") + chunk(b"BIN_", blob))


class RiderClipTests(unittest.TestCase):
    def test_a_seats_own_clip_is_kept_apart_from_the_compared_clips(self):
        body = bank("human_animation_1", [("human_drive", 1.0), ("human_drivesnowspeeder", 2.0)]) + bank("other_bank", [("human_paddle", 3.0)])
        data = b"ucfb" + struct.pack("<I", len(body)) + body
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            shared = zero_anim.write_anims(data, ["bone_root"], out)
            before = [(out / f"anims.{end}").read_bytes() for end in ("json", "bin")]
            zero_anim.write_rider_clips(data, ["bone_root"], out)
            self.assertEqual(list(shared), ["human_drive"])
            self.assertEqual([(out / f"anims.{end}").read_bytes() for end in ("json", "bin")], before)
            riders = json.loads((out / "riders.json").read_text(encoding="utf-8"))
            self.assertEqual(list(riders["clips"]), [f"{crc('human_drivesnowspeeder'):08x}"])
            self.assertEqual(struct.unpack("<7f", (out / "riders.bin").read_bytes())[5], 2.0)

    def test_no_unnamed_clip_writes_an_empty_set(self):
        body = bank("human_animation_1", [("human_drive", 1.0)])
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(zero_anim.write_rider_clips(b"ucfb" + struct.pack("<I", len(body)) + body, ["bone_root"], Path(directory)), {})


if __name__ == "__main__":
    unittest.main()
