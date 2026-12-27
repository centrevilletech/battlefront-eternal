import json
import sys
import tempfile
import unittest
from array import array
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_music2  # noqa: E402
import zero_mission2  # noqa: E402
import zero_shell  # noqa: E402
from zero_hash import fnv1a  # noqa: E402
from zero_sound import hexname  # noqa: E402


class MenuMusic2005(unittest.TestCase):
    def test_missing_transition_bank_or_sample_keeps_the_soundtrack(self):
        objects = [{"type": "SoundLayered", "Name": hexname(fnv1a("meta_zoom_in")),
                    "Layer": [[1, "0x00000001"]]},
                   {"Name": "0x00000001", "SampleList": [["0x00000002", 1.0]]}]
        tracks = [{"name": "main", "file": "/music/main.opus"}]
        archive = b"ucfb\0\0\0\0"
        # A missing layer in an otherwise readable archive, an absent
        # bank and truncated headers all pass through the real reader.
        for bank in (archive, None, b"", b"ucfb", archive[:-1]):
            with self.subTest(bank=bank), tempfile.TemporaryDirectory() as tmp:
                game = Path(tmp) / "source"
                out = Path(tmp) / "out"
                paths = zero_music2.zero_family.profile(zero_music2.zero_family.SWBF2).archives(game)
                paths["sound"].parent.mkdir(parents=True)
                paths["sound"].write_bytes(archive)
                if bank is not None:
                    paths["bank"].write_bytes(bank)
                with (mock.patch.object(zero_music2, "config_objects", return_value=objects),
                      mock.patch.object(zero_music2, "write_music", return_value=tracks)):
                    record = zero_music2.write(game, out)
                self.assertEqual(record, {"music": tracks, "whooshes": []})
                self.assertEqual(json.loads((out / zero_music2.MANIFEST).read_bytes()), record)

    def test_repair_retries_an_empty_or_incomplete_music_pack(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / zero_music2.MANIFEST
            manifest.parent.mkdir()
            manifest.write_text('{"music":[]}')
            rows = [[zero_music2.MANIFEST, manifest.stat().st_size]]
            game = root / "source"
            archive = zero_mission2.profile(zero_mission2.SWBF2).archives(game)["sound"]
            self.assertTrue(zero_mission2.music_cached(root, rows, game))
            archive.parent.mkdir(parents=True)
            archive.write_bytes(b"restored")
            self.assertFalse(zero_mission2.music_cached(root, rows, game))
            manifest.write_text('{"music":[{"file":"/music/main.opus"}]}')
            rows[0][1] = manifest.stat().st_size
            self.assertFalse(zero_mission2.music_cached(root, rows, game))
            rows.append(["music/main.opus", 5])
            self.assertFalse(zero_mission2.music_cached(root, rows, game))
            track = manifest.parent / "main.opus"
            track.write_bytes(b"audio")
            self.assertTrue(zero_mission2.music_cached(root, rows, game))
            track.write_bytes(b"")
            self.assertFalse(zero_mission2.music_cached(root, rows, game))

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
