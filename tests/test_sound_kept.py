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
            # Sound that did change is installed, and only it.
            new = {"audio/cor1cw/bank.bin": b"new" * 5000}
            products.publish_shared(root, work, self.stage(work, new, {**self.INDEX, "maps": {"cor1": "cor1cw", "dag1": "dag1cw"}}))
            after = {rel: os.stat(root / rel).st_mtime_ns for rel in names}
            self.assertEqual({rel for rel in names if after[rel] != before[rel]}, {"audio/cor1cw/bank.bin", products.SOUND_INDEX})
            self.assertEqual((root / "audio/cor1cw/bank.bin").read_bytes(), b"new" * 5000)
            self.assertEqual(json.loads((root / products.SOUND_INDEX).read_bytes())["maps"], {"cor1": "cor1cw", "dag1": "dag1cw"})


class SharedSubLevelTests(unittest.TestCase):
    """Several maps share a sound sub-level (the 2005 space battles) and each writes its manifest with its own
    map's parts; a battle reads those parts from the mission's own record. Whichever map ended last used to
    win, so every update changed these manifests by the order its steps happened to end in."""

    SOUND = {"objects": [{"type": "Bus"}], "samples": {"0x01": [0, 1200, 22050]}, "streams": ["gcw_music"]}

    def manifest(self, map_name, **sound):
        return json.dumps({"sublevel": "spa1gcw", "map": map_name, "sides": ["all", "imp"], "mission": {"banks": [map_name]},
                           "classes": {}, "world": {"emitters": [map_name]}, "names": {"0x10": map_name},
                           **self.SOUND, **sound}).encode()

    def publish(self, root, work, data):
        path = work / "audio/spa1gcw/sound.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return products.publish_shared(root, work, [["audio/spa1gcw/sound.json", len(data)]])

    def test_the_manifest_of_a_shared_sub_level_stays_while_its_sound_is_the_same(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "content", Path(tmp) / "work"
            target = root / "audio/spa1gcw/sound.json"
            first = self.manifest("spa1")
            self.assertEqual(self.publish(root, work, first), [["audio/spa1gcw/sound.json", len(first)]])
            time = aged(target)
            # Another map of the same sub-level, its own parts longer: the installed manifest stays, and the
            # row the step records is the installed file's, which is what the library's inventory will find.
            other = self.manifest("spa8-with-a-longer-name")
            self.assertNotEqual(len(other), len(first))
            self.assertEqual(self.publish(root, work, other), [["audio/spa1gcw/sound.json", len(first)]])
            self.assertEqual((target.read_bytes(), os.stat(target).st_mtime_ns), (first, time))
            self.assertFalse((work / "audio/spa1gcw/sound.json").exists())
            # Sound that changed (a sample more) is installed, whichever map writes it.
            changed = self.manifest("spa8", samples={"0x01": [0, 1200, 22050], "0x02": [2400, 800, 22050]})
            self.assertEqual(self.publish(root, work, changed), [["audio/spa1gcw/sound.json", len(changed)]])
            self.assertEqual(target.read_bytes(), changed)
            # A manifest that does not read is replaced.
            target.write_bytes(b'{"sublevel":')
            self.publish(root, work, first)
            self.assertEqual(target.read_bytes(), first)

    def test_only_a_sub_levels_manifest_is_compared_by_its_sound(self):
        self.assertTrue(products.SOUND_MANIFEST.fullmatch("audio/spa1gcw/sound.json"))
        for rel in ("audio/spa1gcw/spa1g_ass.json", "audio/index.json", "audio/streams/gcw_music.json", "audio/a/b/sound.json"):
            self.assertIsNone(products.SOUND_MANIFEST.fullmatch(rel), rel)
        import zero_sound
        self.assertEqual(set(zero_sound.OWN_PARTS) & set(self.SOUND), set(), "the sound's parts are no map's own")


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
