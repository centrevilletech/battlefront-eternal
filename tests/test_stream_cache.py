"""The 2005 maps read each original sound stream from its archive once a run (tools/zero_stream_cache.py): invented
streams, real files and links."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_outputs2 as products
import zero_paths
import zero_sound
import zero_stream_cache as streams


def entry_of(cache, archive, name):
    return cache / streams.entry_name(streams.identity(archive), name)


class StreamCacheTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.cache = self.root / "content/.locks/streams-x/source-streams"
        self.archive = self.root / "weave.lvl"
        self.archive.write_bytes(b"woven music")
        self.reads = []

    def write(self, data=b"woven music", source=None):
        def write(folder):
            self.reads.append(folder)
            (folder / "warp.bin").write_bytes(data)
            (folder / "warp.json").write_text('{"segments":{"reed":[0,4,2,8000]}}')
            return 1, streams.identity(source or self.archive)
        return write

    def swap(self, data, *, aside=None):
        """Put another file at the archive's path, the one there kept at aside; returns the new one's identity."""
        if aside:
            os.replace(self.archive, aside)
        part = self.root / "part"
        part.write_bytes(data)
        os.replace(part, self.archive)
        return streams.identity(self.archive)

    def place(self, map_id, write=None, source=None):
        out = self.root / "content/.locks" / f"products-{map_id}" / "audio/streams"
        out.mkdir(parents=True, exist_ok=True)
        self.assertEqual(streams.place(self.cache, source or self.archive, "warp", out, write or self.write()),
                         (1, streams.identity(source or self.archive)))
        return out / "warp.bin"

    def test_each_map_gets_the_one_copy_and_its_own_index(self):
        first, second = self.place("loom"), self.place("spool")
        self.assertEqual(len(self.reads), 1)
        self.assertTrue(first.samefile(second))
        self.assertEqual(second.read_bytes(), b"woven music")
        self.assertEqual(json.loads(second.with_suffix(".json").read_bytes())["segments"], {"reed": [0, 4, 2, 8000]})
        # Put again where it already is, one of its own links, and nothing is left beside it.
        self.place("spool")
        self.assertEqual(sorted(p.name for p in second.parent.iterdir()), ["warp.bin", "warp.json"])
        # Removing one map's folder leaves the others' streams.
        first.unlink()
        self.assertEqual(second.read_bytes(), b"woven music")

    def test_maps_side_by_side_read_a_stream_once(self):
        with ThreadPoolExecutor(8) as pool:
            placed = list(pool.map(self.place, [f"map{n}" for n in range(8)]))
        self.assertEqual(len(self.reads), 1)
        self.assertEqual({path.read_bytes() for path in placed}, {b"woven music"})

    def test_another_archive_with_a_stream_of_the_same_name_is_another_entry(self):
        other = self.root / "addon.lvl"
        other.write_bytes(b"other music")
        self.place("loom")
        self.assertEqual(self.place("spool", self.write(b"other music", other), other).read_bytes(), b"other music")
        self.assertEqual(self.place("weave").read_bytes(), b"woven music")
        # The same path with new contents too.
        self.archive.write_bytes(b"woven music, longer")
        self.assertEqual(self.place("reed", self.write(b"longer")).read_bytes(), b"longer")
        self.assertEqual(len(self.reads), 3)

    def test_a_cut_damaged_or_unfinished_entry_is_made_again(self):
        def cut(entry): (entry / "warp.bin").write_bytes(b"cut")
        def edited(entry):
            (entry / "warp.bin").write_bytes(b"xxxxx xxxxx")
            os.utime(entry / "warp.bin", ns=(1, 1))
        def gone(entry): (entry / "warp.json").unlink()
        def stopped(entry): streams.record_path(entry).unlink()
        def unreadable(entry): streams.record_path(entry).write_text("{")
        for number, damage in enumerate((cut, edited, gone, stopped, unreadable)):
            with self.subTest(damage=damage.__name__):
                self.place("loom")
                reads = len(self.reads)
                damage(entry_of(self.cache, self.archive, "warp"))
                self.assertEqual(self.place(f"map{number}").read_bytes(), b"woven music")
                self.assertEqual(len(self.reads), reads + 1)

    def test_a_writer_that_stops_leaves_no_finished_entry(self):
        def stopping(folder):
            (folder / "warp.bin").write_bytes(b"wov")
            raise InterruptedError()
        with self.assertRaises(InterruptedError):
            self.place("loom", stopping)
        self.assertEqual(self.place("loom").read_bytes(), b"woven music")

    def test_a_stream_may_have_any_name(self):
        names = ("ready", "READY", "ready.json", "lock")
        for number, name in enumerate(names):
            def write(folder):
                self.reads.append(name)
                (folder / f"{name}.bin").write_bytes(name.encode())
                (folder / f"{name}.json").write_text(json.dumps({"name": name}))
                return 1, streams.identity(self.archive)
            for map_id in ("loom", "spool"):
                out = self.root / f"{number}-{map_id}"
                out.mkdir()
                self.assertEqual(streams.place(self.cache, self.archive, name, out, write)[0], 1)
                self.assertEqual((out / f"{name}.bin").read_bytes(), name.encode())
                self.assertEqual(json.loads((out / f"{name}.json").read_bytes()), {"name": name})
        self.assertEqual(self.reads, list(names), "each is read once")

    def test_an_archive_that_changes_while_it_is_read_finishes_no_entry(self):
        def changing(folder):
            made = self.write()(folder)
            self.archive.write_bytes(b"another weave" * len(self.reads))
            return made
        before = entry_of(self.cache, self.archive, "warp")
        with self.assertRaisesRegex(OSError, "changed while"):
            self.place("loom", changing)
        self.assertEqual(len(self.reads), streams.ATTEMPTS)
        self.assertFalse(streams.record_path(before).exists())
        self.assertEqual(list(self.cache.glob("*.ready")), [])
        self.assertEqual(self.place("loom", self.write(b"another")).read_bytes(), b"another")

    def test_an_archive_replaced_while_a_map_waits_for_its_entry_is_the_one_it_gets(self):
        self.place("loom")
        lock = streams.file_lock
        waits = []

        @contextmanager
        def waiting(path):
            with lock(path):
                if not waits:
                    self.swap(b"other music")
                waits.append(path)
                yield
        with mock.patch.object(streams, "file_lock", waiting):
            self.assertEqual(self.place("spool", self.write(b"other music")).read_bytes(), b"other music")
        self.assertEqual((len(waits), len(self.reads)), (2, 2))

    def test_bytes_read_while_another_archive_was_there_are_not_kept(self):
        kept = self.root / "kept"

        def write(folder):
            if self.reads:
                return self.write()(folder)
            # Replaced before the read and put back after it: the same archive before and after.
            self.swap(b"other music", aside=kept)
            made = self.write(b"other music")(folder)
            os.replace(kept, self.archive)
            return made
        self.assertEqual(self.place("loom", write).read_bytes(), b"woven music")
        self.assertEqual(len(self.reads), 2)

    def test_a_stream_is_remembered_with_the_archive_it_was_read_from(self):
        stream = {"head": {"Name": zero_sound.fnv1a("warp")}, "data": (0, 5), "items": []}
        out, kept = self.root / "a", self.root / "kept"

        def replaced(*_):
            self.swap(b"other music", aside=kept)
            raise OSError("disk")
        with (mock.patch.dict(os.environ, BFE_STREAM_CACHE=str(self.cache)), mock.patch("zero_family.is_swbf2", return_value=True),
              mock.patch.dict(zero_sound.STREAM_FILES, clear=True), mock.patch.dict(zero_sound.WRITTEN_STREAMS, clear=True),
              mock.patch.object(zero_sound, "archive_contents", return_value={"streams": [stream]}),
              mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: path.read_bytes()),
              mock.patch.object(zero_sound, "sound_file", return_value=self.archive)):
            before = streams.identity(self.archive)
            with mock.patch.object(streams, "place", replaced):
                zero_sound.write_streams([("weave", "warp")], out)
            self.assertEqual((out / "warp.bin").read_bytes(), b"other")
            self.assertEqual(zero_sound.WRITTEN_STREAMS[(out, "warp")][0], streams.identity(self.archive))
            os.replace(kept, self.archive)
            self.assertEqual(streams.identity(self.archive), before)
            zero_sound.write_streams([("weave", "warp")], out)
            self.assertEqual((out / "warp.bin").read_bytes(), b"woven")

    def test_an_archive_replaced_between_two_streams_is_read_anew(self):
        contents = {b"woven": 1, b"spun!": 2}

        def replace(data, age):
            part = self.root / "part"
            part.write_bytes(data)
            os.utime(part, ns=(age, age))
            os.replace(part, self.archive)

        def held(data):
            self.assertIn(data, contents)
            return {"streams": [{"head": {"Name": zero_sound.fnv1a(name)}, "data": (0, 5), "items": []} for name in ("warp", "weft")]}
        out = self.root / "a"
        for cache in ("", str(self.cache)):
            with (self.subTest(cache=cache), mock.patch.dict(os.environ, BFE_STREAM_CACHE=cache),
                  mock.patch("zero_family.is_swbf2", return_value=True), mock.patch.dict(zero_sound.STREAM_FILES, clear=True),
                  mock.patch.dict(zero_sound.WRITTEN_STREAMS, clear=True), mock.patch.object(zero_sound, "archive_contents", held),
                  mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: path.read_bytes()) as reads,
                  mock.patch.object(zero_sound, "sound_file", return_value=self.archive)):
                replace(b"woven", 10 ** 18)
                zero_sound.write_streams([("weave", "warp")], out)
                self.assertEqual((out / "warp.bin").read_bytes(), b"woven")
                # The same path and size, another file.
                replace(b"spun!", 2 * 10 ** 18)
                zero_sound.write_streams([("weave", "warp"), ("weave", "weft")], out)
                self.assertEqual([(out / f"{name}.bin").read_bytes() for name in ("warp", "weft")], [b"spun!"] * 2)
                self.assertEqual(reads.call_count, 2, "once for each archive")

    def test_an_archive_replaced_under_the_extractor_leaves_no_stream(self):
        stream = {"head": {"Name": zero_sound.fnv1a("warp")}, "data": (0, 5), "items": []}
        out = self.root / "a"

        def write_stream(data, stream, folder, name):
            count = real(data, stream, folder, name)
            self.archive.write_bytes(self.archive.read_bytes() + b".")
            return count
        real = zero_sound.write_stream
        for cache in ("", str(self.cache)):
            with (self.subTest(cache=cache), mock.patch.dict(os.environ, BFE_STREAM_CACHE=cache),
                  mock.patch("zero_family.is_swbf2", return_value=True), mock.patch.dict(zero_sound.STREAM_FILES, clear=True),
                  mock.patch.dict(zero_sound.WRITTEN_STREAMS, clear=True), mock.patch.object(zero_sound, "write_stream", write_stream),
                  mock.patch.object(zero_sound, "archive_contents", return_value={"streams": [stream]}),
                  mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: path.read_bytes()),
                  mock.patch.object(zero_sound, "sound_file", return_value=self.archive)):
                with self.assertRaisesRegex(OSError, "changed while"):
                    zero_sound.write_streams([("weave", "warp")], out)
                self.assertEqual(list(out.iterdir()), [])
                self.assertEqual(zero_sound.WRITTEN_STREAMS, {})
        self.assertEqual(list(self.cache.glob("*.ready")), [])

    def test_a_disk_without_links_gets_copies(self):
        with mock.patch.object(streams.os, "link", side_effect=OSError("no links here")):
            self.assertFalse(streams.supports_links(self.root))
            self.assertEqual(list(self.root.iterdir()), [self.archive])
            # Even a volume that passed the initial probe can refuse a later link.
            first, second = self.place("loom"), self.place("spool")
        self.assertEqual(len(self.reads), 1)
        self.assertFalse(first.samefile(second))
        self.assertEqual(second.read_bytes(), b"woven music")
        self.assertEqual(sorted(p.name for p in second.parent.iterdir()), ["warp.bin", "warp.json"])

    def test_the_extractor_shares_streams_only_where_a_preparation_asks(self):
        stream = {"head": {"Name": zero_sound.fnv1a("warp")}, "data": (0, 5), "items": []}
        read = mock.Mock(return_value={"streams": [stream]})
        outs = [self.root / name for name in ("a", "b", "c", "d")]
        with (mock.patch("zero_family.is_swbf2", return_value=True), mock.patch.object(zero_sound, "archive_contents", read),
              mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: path.read_bytes()),
              mock.patch.object(zero_sound, "sound_file", return_value=self.archive)):
            def run(out):
                # Each map is a process of its own.
                with mock.patch.dict(zero_sound.STREAM_FILES, clear=True), mock.patch.dict(zero_sound.WRITTEN_STREAMS, clear=True):
                    self.assertEqual(zero_sound.write_streams([("weave", "warp"), ("weave", "absent")], out), {"warp": 0})
                self.assertEqual((out / "warp.bin").read_bytes(), b"woven")
            with mock.patch.dict(os.environ, BFE_STREAM_CACHE=str(self.cache)):
                run(outs[0])
                run(outs[1])
                self.assertTrue((outs[0] / "warp.bin").samefile(outs[1] / "warp.bin"))
                # A cache that cannot be written costs the sharing, never the map's sound.
                with mock.patch.object(streams, "place", side_effect=OSError("disk")):
                    run(outs[2])
            with mock.patch.dict(os.environ):
                os.environ.pop("BFE_STREAM_CACHE", None)
                run(outs[3])
            self.assertFalse((outs[3] / "warp.bin").samefile(outs[0] / "warp.bin"))

    def test_a_stream_name_that_is_a_path_is_left_out(self):
        out = self.root / "a"
        for name in ("../warp", "..\\warp", "C:warp", "a/warp"):
            stream = {"head": {"Name": zero_sound.fnv1a(name)}, "data": (0, 5), "items": []}
            for cache in ("", str(self.cache)):
                with (self.subTest(name=name, cache=cache), mock.patch.dict(os.environ, BFE_STREAM_CACHE=cache),
                      mock.patch("zero_family.is_swbf2", return_value=True), mock.patch.dict(zero_sound.STREAM_FILES, clear=True),
                      mock.patch.object(zero_sound, "archive_contents", return_value={"streams": [stream]}),
                      mock.patch.object(zero_sound, "read_archive", side_effect=lambda path: path.read_bytes()),
                      mock.patch.object(zero_sound, "sound_file", return_value=self.archive)):
                    self.assertEqual(zero_sound.write_streams([("weave", name)], out), {})
        self.assertEqual([p for p in self.root.rglob("*warp*")], [])

    def test_linked_files_are_the_same_without_being_read(self):
        first, second = self.place("loom"), self.place("spool")
        with mock.patch("builtins.open", side_effect=AssertionError("read")):
            self.assertTrue(zero_paths.same_bytes(first, second))
        copy = self.root / "copy.bin"
        copy.write_bytes(b"woven music")
        self.assertTrue(zero_paths.same_bytes(first, copy))
        copy.write_bytes(b"woven musiX")
        self.assertFalse(zero_paths.same_bytes(first, copy))
        self.assertFalse(zero_paths.same_bytes(first, self.root / "absent"))
        # A disk that gives every file one number: equal numbers alone prove nothing.
        flat = mock.Mock(st_size=11, st_ino=7, st_dev=0, st_nlink=1)
        with mock.patch.object(zero_paths.os, "stat", return_value=flat):
            self.assertFalse(zero_paths.same_bytes(first, copy))


class PublicationTests(StreamCacheTests):
    """The maps' links pass through zero_outputs2.MapFiles as their own copies did."""
    REL = "audio/streams/warp.bin"

    def publish(self, writers, map_id, **options):
        path = self.place(map_id, **options)
        path.with_suffix(".json").unlink()
        work = path.parents[2]
        return products.publish_shared(self.root / "content", work, [[self.REL, path.stat().st_size]],
                                       map_key=f"map:{map_id}", writers=writers)

    def test_an_installed_stream_is_compared_once_for_all_maps(self):
        target = self.root / "content" / self.REL
        target.parent.mkdir(parents=True)
        target.write_bytes(b"woven music")
        before = target.stat()
        writers = products.MapFiles(self.root, {})
        with mock.patch.object(products, "same_bytes", wraps=products.same_bytes) as compared:
            for map_id in ("loom", "spool", "weave"):
                self.assertEqual(self.publish(writers, map_id), [[self.REL, 11]])
        self.assertEqual(compared.call_count, 1)
        self.assertEqual((target.stat().st_ino, target.stat().st_mtime_ns), (before.st_ino, before.st_mtime_ns))
        self.assertEqual(writers.pending, {})
        # An installed file that changes meanwhile is read again.
        target.write_bytes(b"xxxxx xxxxx")
        os.utime(target, ns=(1, 1))
        self.publish(writers, "yarn")
        self.assertIn(self.REL, writers.pending)

    def test_the_greatest_map_wins_whatever_the_order(self):
        other = self.root / "addon.lvl"
        other.write_bytes(b"other music")
        for number, order in enumerate((("loom", "spool"), ("spool", "loom"))):
            with self.subTest(order=order):
                target = self.root / "content" / self.REL
                target.unlink(missing_ok=True)
                writers = products.MapFiles(self.root / str(number), {})
                for map_id in order:
                    options = {"write": self.write(b"other music", other), "source": other} if map_id == "spool" else {}
                    self.publish(writers, map_id, **options)
                writers.publish(self.root / "content")
                self.assertEqual(target.read_bytes(), b"other music")
                # Installing one never changed the run's copy of the other.
                self.assertEqual(self.place("reed").read_bytes(), b"woven music")


for name in [name for name in dir(StreamCacheTests) if name.startswith("test_")]:
    setattr(PublicationTests, name, None)

if __name__ == "__main__":
    unittest.main()
