"""Sound that is prepared again as it was keeps its time, and a verified library is looked over cheaply.

An update of the maps prepares every map again, and each writes its era's sound: the same bytes. When
those files were replaced all the same, the Enhanced sound made from them (a hundred thousand files of a
2005 library) looked out of date and was verified from nothing: "Verifying Enhanced Sound" took five
minutes of a player's update on Windows and repaired nothing.
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_outputs2 as products  # noqa: E402
import zero_paths  # noqa: E402
import zero_sound  # noqa: E402
import zero_sound_health as health  # noqa: E402

LONG_AGO = 1_600_000_000_000_000_000


def aged(path):
    """The file's time set far back, as a file written by an earlier preparation has it."""
    os.utime(path, ns=(LONG_AGO, LONG_AGO))
    return os.stat(path).st_mtime_ns


class SameBytesTests(unittest.TestCase):
    def test_bytes_are_compared_not_sizes_or_times(self):
        with tempfile.TemporaryDirectory() as tmp:
            one, other = Path(tmp) / "one.bin", Path(tmp) / "other.bin"
            data = bytes(range(256)) * 9000  # more than one piece of the comparison
            one.write_bytes(data)
            other.write_bytes(data)
            aged(one)
            self.assertTrue(zero_paths.same_bytes(one, other))
            self.assertTrue(zero_paths.holds(one, data))
            other.write_bytes(data[:-1] + b"\x00")
            self.assertFalse(zero_paths.same_bytes(one, other))
            self.assertFalse(zero_paths.holds(one, data[:-1] + b"\x00"))
            self.assertFalse(zero_paths.holds(one, data[:-1]))
            self.assertFalse(zero_paths.same_bytes(one, Path(tmp) / "absent.bin"))
            self.assertFalse(zero_paths.holds(Path(tmp) / "absent.bin", b""))

    def test_a_bank_and_a_manifest_written_again_as_they_are_keep_their_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            bank, manifest = Path(tmp) / "bank.bin", Path(tmp) / "sound.json"
            record = {"sublevel": "cor1cw", "samples": {"0x01": [0, 1200, 22050]}}
            zero_sound.write_bank(bank, b"\x01\x02" * 4000)
            zero_sound.write_manifest(manifest, record)
            times = aged(bank), aged(manifest)
            zero_sound.write_bank(bank, b"\x01\x02" * 4000)
            zero_sound.write_manifest(manifest, dict(record))
            self.assertEqual((os.stat(bank).st_mtime_ns, os.stat(manifest).st_mtime_ns), times)
            # Other sound is written, and no temporary file is left beside either.
            zero_sound.write_bank(bank, b"\x03\x04" * 4000)
            zero_sound.write_manifest(manifest, {**record, "sublevel": "cor1gcw"})
            self.assertNotEqual(os.stat(bank).st_mtime_ns, times[0])
            self.assertNotEqual(os.stat(manifest).st_mtime_ns, times[1])
            self.assertEqual(bank.read_bytes(), b"\x03\x04" * 4000)
            self.assertEqual(json.loads(manifest.read_bytes())["sublevel"], "cor1gcw")
            self.assertEqual(sorted(p.name for p in Path(tmp).iterdir()), ["bank.bin", "sound.json"])


class PublishedSoundTests(unittest.TestCase):
    FILES = {"audio/cor1cw/bank.bin": b"pcm" * 5000,
             "audio/cor1cw/sound.json": b'{"sublevel": "cor1cw"}',
             "audio/streams/cw_music.bin": bytes(range(256)) * 6000,
             "audio/streams/cw_music.json": b'{"name": "cw_music", "segments": {}}'}
    INDEX = {"missions": {"cor1c_con": "cor1cw"}, "maps": {"cor1": "cor1cw"}}

    def stage(self, work, changed=None, index=None):
        """What a map's step leaves in its work folder: its era's sound and its part of the index."""
        rows = []
        for rel, data in {**self.FILES, **(changed or {})}.items():
            path = work / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            rows.append([rel, len(data)])
        text = json.dumps(index or self.INDEX).encode()
        (work / products.SOUND_INDEX).write_bytes(text)
        rows.append([products.SOUND_INDEX, len(text)])
        return rows

    def test_sound_a_step_wrote_again_as_it_was_stays_with_its_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "content", Path(tmp) / "work"
            names = [*self.FILES, products.SOUND_INDEX]
            products.publish_shared(root, work, self.stage(work))
            before = {rel: aged(root / rel) for rel in names}
            remembered = health.inputs(root / "audio", enhanced=True)
            # The same map prepared again (an update of the maps): nothing of the sound is new.
            installed = products.publish_shared(root, work, self.stage(work))
            self.assertEqual({rel: os.stat(root / rel).st_mtime_ns for rel in names}, before)
            self.assertEqual(sorted(row[0] for row in installed), sorted(names))
            self.assertEqual([p for p in work.rglob("*") if p.is_file() and p.name != "index.json"], [],
                             "the step's own copies are gone from its work folder")
            # So what the Enhanced sound's verification remembers of its inputs is still what is there,
            # and the verification has nothing to do.
            self.assertEqual(health.inputs(root / "audio", enhanced=True), remembered)
            self.assertFalse(list((root / ".locks").glob("retired-*")))
            # Sound that did change is installed, and only it.
            old_index = (root / products.SOUND_INDEX).read_bytes()
            new = {"audio/cor1cw/bank.bin": b"new" * 5000}
            products.publish_shared(root, work, self.stage(work, new, {**self.INDEX, "maps": {"cor1": "cor1cw", "dag1": "dag1cw"}}))
            after = {rel: os.stat(root / rel).st_mtime_ns for rel in names}
            self.assertEqual({rel for rel in names if after[rel] != before[rel]}, {"audio/cor1cw/bank.bin", products.SOUND_INDEX})
            self.assertEqual((root / "audio/cor1cw/bank.bin").read_bytes(), b"new" * 5000)
            self.assertEqual(json.loads((root / products.SOUND_INDEX).read_bytes())["maps"], {"cor1": "cor1cw", "dag1": "dag1cw"})
            self.assertCountEqual([p.read_bytes() for p in (root / ".locks").rglob("*.bak")],
                                  [self.FILES["audio/cor1cw/bank.bin"], old_index])

    def test_only_the_original_index_is_backed_up_as_maps_add_their_entries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "content", Path(tmp) / "work"
            index = root / products.SOUND_INDEX
            index.parent.mkdir(parents=True)
            index.write_bytes(b"unrecorded")
            writers = products.MapFiles(Path(tmp), {})
            for key in ("loom", "spool", "weave"):
                rows = self.stage(work, index={"maps": {key: key + "cw"}})
                products.publish_shared(root, work, rows, map_key="map:" + key, writers=writers)
            self.assertEqual(sorted(json.loads(index.read_bytes())["maps"]), ["loom", "spool", "weave"])
            self.assertEqual([p.read_bytes() for p in (root / ".locks").rglob("*.bak")], [b"unrecorded"])


class SharedSubLevelTests(unittest.TestCase):
    def test_a_cached_map_keeps_its_shared_manifest_when_a_lower_map_runs_again(self):
        rel = "audio/shared/sound.json"
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "content", Path(tmp) / "work"
            target, source = root / rel, work / rel
            target.parent.mkdir(parents=True)
            source.parent.mkdir(parents=True)
            high = b'{"map":"spool","samples":{"reed":[0,4,8000]}}'
            low = b'{"map":"loom","samples":{}}'
            target.write_bytes(high)
            before = aged(target)
            source.write_bytes(low)
            writers = products.MapFiles(Path(tmp), {"map:spool": [rel]})
            installed = products.publish_shared(root, work, [[rel, len(low)]], map_key="map:loom", writers=writers)
            self.assertEqual(installed, [[rel, len(high)]])
            self.assertEqual(list(writers.publish(root)), [])
            self.assertEqual((target.read_bytes(), target.stat().st_mtime_ns), (high, before))
            self.assertFalse(source.exists())

    def test_a_changed_manifest_from_the_winning_map_is_installed(self):
        rel = "audio/shared/sound.json"
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "content", Path(tmp) / "work"
            target, source = root / rel, work / rel
            target.parent.mkdir(parents=True)
            source.parent.mkdir(parents=True)
            target.write_bytes(b'{"map":"loom","samples":{}}')
            new = b'{"map":"spool","samples":{"reed":[0,4,8000]}}'
            source.write_bytes(new)
            writers = products.MapFiles(Path(tmp), {"map:loom": [rel]})
            products.publish_shared(root, work, [[rel, len(new)]], map_key="map:spool", writers=writers)
            self.assertTrue(writers.waits_for("map:spool"))
            self.assertEqual(list(writers.publish(root)), [[rel, len(new)]])
            self.assertEqual(target.read_bytes(), new)


class ListingTests(unittest.TestCase):
    def tree(self, root):
        files = {"enhanced/streams/cw_music/0xa1.opus": b"a" * 300, "enhanced/streams/cw_music/0xa1.json": b"{}",
                 "enhanced/cor1cw/manifest.json": b'{"streams": {}}', "enhanced/cor1cw/streams/cw_music/0xa1.opus": b"a" * 300,
                 "enhanced/samples/0x01.flac": b"f" * 40, "index.json": b"{}", "cor1cw/sound.json": b"{}",
                 "cor1cw/bank.bin": b"\x00" * 64, "streams/cw_music.bin": b"\x01" * 64, "streams/cw_music.json": b"{}"}
        for rel, data in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return files

    def test_the_folders_lists_give_what_a_call_a_file_gave(self):
        with tempfile.TemporaryDirectory() as tmp:
            audio = Path(tmp) / "audio"
            files = self.tree(audio)
            folders = []
            listed = health.listing(audio / "enhanced", folders)
            wanted = {rel[len("enhanced/"):]: health.stamp(audio / rel) for rel in files if rel.startswith("enhanced/")}
            self.assertEqual(listed, wanted)
            self.assertEqual(sorted(folders), ["", "cor1cw/", "cor1cw/streams/", "cor1cw/streams/cw_music/", "samples/",
                                               "streams/", "streams/cw_music/"])
            self.assertEqual(health.listing(audio / "absent"), {})
            # The record of the Enhanced sound's inputs names every file as it always did.
            inputs = health.inputs(audio, enhanced=True)
            self.assertEqual({name: value for name, value in inputs.items() if name.startswith("enhanced/")},
                             {rel: health.stamp(audio / rel) for rel in files if rel.startswith("enhanced/")})
            for rel in ("index.json", "cor1cw/sound.json", "cor1cw/bank.bin", "streams/cw_music.bin"):
                self.assertEqual(inputs[rel], health.stamp(audio / rel))
            self.assertEqual(inputs["@sampleTreatments"], 2)
            # A file that changes is seen; one that is only read is not.
            (audio / "enhanced/samples/0x01.flac").read_bytes()
            self.assertEqual(health.inputs(audio, enhanced=True), inputs)
            (audio / "enhanced/samples/0x01.flac").write_bytes(b"g" * 41)
            self.assertNotEqual(health.inputs(audio, enhanced=True), inputs)

    @unittest.skipUnless(hasattr(os, "symlink") and os.name == "posix", "links to folders as POSIX has them")
    def test_a_link_to_a_folder_is_not_entered(self):
        with tempfile.TemporaryDirectory() as tmp:
            audio = Path(tmp) / "audio"
            self.tree(audio)
            (audio / "enhanced/elsewhere").symlink_to(audio / "cor1cw", target_is_directory=True)
            self.assertFalse(any(name.startswith("elsewhere") for name in health.listing(audio / "enhanced")))


if __name__ == "__main__":
    unittest.main()
