"""Alternate 2005 voice banks from the installed game's sound folder."""
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from zero_hash import fnv1a
import zero_outputs2
import zero_sound
import zero_sound2


def chunk(tag, data):
    return struct.pack("<II", fnv1a(tag), len(data)) + data + bytes(-len(data) % 4)


def stream(name, lines):
    def word(key, *values):
        tag = 0x1D48FEEF if key == "Frames" else zero_sound.H[key]
        return struct.pack("<I", tag) + b"".join(struct.pack("<I", v) for v in values)

    info = word("Name", fnv1a(name)) + word("Format", 5) + word("NumChannels", 1) + word("SegmentInfo")
    payload = b""
    for ident, size, rate in lines:
        info += (word("Sample") + word("Id", ident) + word("Size", size) + word("Frequency", rate)
                 + word("Frames", size // 36 * 64) + word("SampleEnd"))
        payload += bytes([ident]) * size
    return chunk("Stream", chunk("Info", info) + chunk("Data", payload))


def archive(path, *records):
    data = chunk("StreamList", b"".join(records))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"ucfb" + struct.pack("<I", len(data)) + data)


class InstalledVoices(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.game = self.root / "game"
        self.audio = self.root / "content/audio"
        self.streams = self.audio / "streams"
        self.streams.mkdir(parents=True)
        self.de = self.audio / "voices/de"
        self.sound = self.game / "Sound"
        self.source = self.sound / "DE/GLOBAL.LVL"
        self.base = stream("reed_vo_slow", [(1, 36, 22050), (2, 36, 22050), (3, 36, 22050)])
        self.local = stream("reed_vo_slow", [(2, 72, 16000), (3, 36, 22000), (1, 0, 1411200)])
        music = stream("reed_music", [(7, 36, 22050)])
        archive(self.sound / "global.lvl", self.base, music)
        archive(self.source, self.local, music, stream("unmatched_vo_slow", [(5, 36, 22050)]))
        for name in ("reed_vo_slow", "reed_music", "unmatched_vo_slow"):
            (self.streams / f"{name}.json").write_bytes(b"{}")
            (self.streams / f"{name}.bin").write_bytes(b"original")

    def prepare(self):
        zero_sound2.prepare_voices(self.game, self.audio)

    def test_alternate_uses_its_own_offsets_and_leaves_unsupplied_lines_to_the_original(self):
        before = zero_outputs2.inventory(self.audio.parent)
        self.prepare()
        self.assertEqual(json.loads((self.de / "ready.json").read_bytes())["streams"], ["reed_vo_slow"])
        index = json.loads((self.de / "reed_vo_slow.json").read_bytes())
        self.assertEqual(index["format"], 5)
        self.assertEqual(index["segments"], {"0x00000002": [0, 72, 128, 16000], "0x00000003": [72, 36, 64, 22000]})
        self.assertEqual((self.de / "reed_vo_slow.bin").read_bytes(), bytes([2]) * 72 + bytes([3]) * 36)
        self.assertEqual((self.streams / "reed_vo_slow.bin").read_bytes(), b"original")
        self.assertFalse((self.de / "reed_music.json").exists())
        self.assertFalse((self.audio / "voices/fr").exists())
        self.assertEqual(zero_outputs2.inventory(self.audio.parent), before)
        work = self.root / "map-step"
        stale = work / "audio/voices/de/ready.json"
        stale.parent.mkdir(parents=True)
        stale.write_bytes(b"{}")
        zero_outputs2.install_unlisted(self.audio.parent, work)
        self.assertEqual(json.loads((self.de / "ready.json").read_bytes())["streams"], ["reed_vo_slow"])

    def test_each_archive_is_read_once_and_unchanged_banks_are_skipped(self):
        archive(self.sound / "fr/global.lvl", self.local)
        with patch.object(zero_sound, "archive_contents", wraps=zero_sound.archive_contents) as scan:
            self.prepare()
            self.prepare()
            self.assertEqual(scan.call_count, 3)
        (self.de / "reed_vo_slow.bin").write_bytes(b"cut")
        self.prepare()
        self.assertEqual((self.de / "reed_vo_slow.bin").stat().st_size, 108)
        self.source.unlink()
        self.prepare()
        self.assertFalse((self.de / "ready.json").exists())
        self.assertFalse((self.de / "reed_vo_slow.bin").exists())
        self.assertTrue((self.audio / "voices/fr/ready.json").exists())

    def test_only_a_matching_archive_can_supply_a_voice(self):
        archive(self.sound / "gal.lvl", stream("unmatched_vo_slow", [(4, 36, 11025)]))
        self.prepare()
        self.assertFalse((self.de / "unmatched_vo_slow.bin").exists())
        archive(self.sound / "DE/gal.lvl", stream("unmatched_vo_slow", [(4, 36, 16000)]))
        self.prepare()
        self.assertEqual((self.de / "unmatched_vo_slow.bin").read_bytes(), bytes([4]) * 36)

    def test_a_truncated_or_interrupted_language_is_not_advertised(self):
        self.prepare()
        self.source.write_bytes(self.source.read_bytes()[:-16])
        self.prepare()
        self.assertFalse((self.de / "ready.json").exists())
        archive(self.source, self.local)
        with patch.object(zero_sound, "write_stream", side_effect=OSError("disk full")):
            self.prepare()
        self.assertFalse((self.de / "ready.json").exists())
        self.prepare()
        self.assertTrue((self.de / "ready.json").is_file())

    def test_mod_runs_and_missing_local_archives_do_not_publish_language_labels(self):
        with patch.dict(os.environ, BFE_MOD_REPLACES="replacements.json"):
            self.prepare()
        self.assertFalse(self.de.exists())
        self.source.unlink()
        self.prepare()
        self.assertFalse(self.de.exists())
