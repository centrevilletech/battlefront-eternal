import json
import sys
import tempfile
import unittest
from array import array
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_music2  # noqa: E402
import zero_shell  # noqa: E402
from zero_hash import fnv1a  # noqa: E402
from zero_sound import hexname  # noqa: E402


class MenuMusic2005(unittest.TestCase):
    def test_a_copy_without_the_sound_archive_gets_empty_lists(self):
        with tempfile.TemporaryDirectory() as root:
            game = Path(root) / "game" / "GameData" / "data" / "_lvl_pc"
            game.mkdir(parents=True)
            out = Path(root) / "out"
            self.assertEqual(zero_music2.write(game, out), {"music": [], "whooshes": []})
            self.assertEqual(json.loads((out / zero_music2.MANIFEST).read_bytes()), {"music": [], "whooshes": []})

    def test_the_tracks_are_listed_under_the_folder_they_are_written_to(self):
        stream = {"head": {"Name": fnv1a("shell_music")}, "items": [{"id": 7, "frames": 44100, "rate": 44100}]}
        objects = [{"type": "SoundStreamProperties", "Name": hexname(fnv1a("shell_soundtrack")),
                    "Stream": hexname(fnv1a("shell_music")), "SegmentList": [[hexname(7), 1.0]]}]
        with (tempfile.TemporaryDirectory() as out, mock.patch.object(zero_shell, "stream_substreams"),
              mock.patch.object(zero_shell, "decode_segment", return_value=[array("h", [0]), array("h", [0])]),
              mock.patch.object(zero_shell, "encode_audio") as encode):
            rows = zero_shell.write_music(Path(out), b"", {"streams": [stream]}, objects, "/music")
            self.assertEqual([(r["file"], r["properties"]) for r in rows],
                             [("/music/shell_soundtrack_1.opus", ["shell_soundtrack"])])
            self.assertEqual(encode.call_args.args[0], Path(out) / "shell_soundtrack_1.opus")


if __name__ == "__main__":
    unittest.main()
