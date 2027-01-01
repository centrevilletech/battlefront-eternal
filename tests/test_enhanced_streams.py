"""Shared Enhanced Sound streams across independent preparation jobs."""

from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import io
import itertools
import json
import importlib.util
import multiprocessing
import ntpath
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_sound_health as health  # noqa: E402
AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "soundfile", "soxr", "scipy"))
if AUDIO:
    import enhance_audio as audio


def segment(root):
    raw = bytes(range(36)) * 16
    return ("spool", "0xa1", raw, 1, 1, 0, len(raw), 24000, "effects", False, str(root))


def worker(root, gate):
    encode = audio.write_opus
    def count(path, y):
        with (root / "encodes").open("a") as log:
            log.write("encode\n")
        time.sleep(0.1)
        encode(path, y)
    with mock.patch.object(audio, "write_opus", count):
        gate.wait(15)
        audio.segment_job(segment(root))


def own_record(root):
    """The record the tools load for `root`, without the move it belongs to."""
    return {name: value for name, value in health.load(root).items() if name != "adopted"}


def files_of(folder):
    """Every file below `folder` but the records' lock: {its path from there: (its bytes, its time)}."""
    return {path.relative_to(folder).as_posix(): (path.read_bytes(), path.stat().st_mtime_ns)
            for path in folder.rglob("*") if path.is_file() and path.name != health.LOCK}


def link_folder(target, link):
    if os.name == "nt":
        import _winapi
        _winapi.CreateJunction(str(target), str(link))
    else:
        link.symlink_to(target, target_is_directory=True)


def save_often(root, number, gate):
    gate.wait(30)
    for turn in range(15):
        health.remember_encodes(root, {f"streams/s/{number}-{turn}.opus": [number, turn]})
        record = health.load(root)
        assert health.save(root, {**record, "turns": record.get("turns", 0) + 1, "filler": "x" * 50000})


def hold_records(folder, held, done):
    with health.records_lock(folder) as got:
        assert got
        held.set()
        done.wait(30)


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class EnhancedStreamsTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_denied_battle_copy_retries_only_after_access_changes(self):
        import errno
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            out = public / "enhanced"
            stream, key, report = audio.segment_job(segment(out))
            bank = out / "reed"
            target = bank / report["files"]["1ch"]
            target.parent.mkdir(parents=True)
            target.write_bytes(b"short")
            (bank / "manifest.json").write_text(json.dumps({"streams": {stream: {key: report}}}))
            access = os.access
            with (mock.patch.object(audio, "PUBLIC", public), mock.patch.object(audio, "OUT", out),
                  mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory})):
                with (mock.patch("os.access", side_effect=lambda p, m: False if Path(p) == target.parent else access(p, m)),
                      mock.patch.object(audio, "place_stream", side_effect=PermissionError(errno.EACCES, "denied")) as write):
                    audio.repair_streams()
                    saved = health.load(public.parent)
                    self.assertNotIn("retryEnhanced", saved)
                    before = health.inputs(public, enhanced=True)
                    audio.repair_streams()
                    write.assert_called_once()
                self.assertNotEqual(before, health.inputs(public, enhanced=True))
                self.assertEqual(audio.repair_streams(), (0, 1))

    def test_changed_sample_alias_is_restored_without_rechecking_other_samples(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "audio/enhanced"
            battle = out / "loom"
            (battle / "samples").mkdir(parents=True)
            (out / "samples").mkdir()
            samples = {key: {"file": f"samples/{key}.flac"} for key in ("reed", "yarn")}
            path = battle / "manifest.json"
            path.write_text(json.dumps({"samples": samples, "streams": {}}))
            for key, row in samples.items():
                (out / row["file"]).write_bytes(key.encode())
                (battle / row["file"]).write_bytes(key.encode())
            alias = battle / samples["reed"]["file"]
            alias.write_bytes(b"cut")
            with (mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "is_swbf2", return_value=False),
                  mock.patch.object(audio, "chosen_sample", side_effect=lambda sid, bank, **kw: (sid, sid)),
                  mock.patch.object(audio, "sample_job", side_effect=lambda job: (job[0], samples[job[0]])) as verify):
                audio.repair_samples({sid: {"loom": sid} for sid in samples}, changed={"enhanced/loom/samples/reed.flac"})
                self.assertEqual(alias.read_bytes(), b"reed")
                verify.assert_called_once_with(("reed", "reed"))

    def test_next_preparation_removes_only_encoder_temporaries(self):
        import prepare
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            enhanced = root / "audio/enhanced"
            cache = enhanced / "streams/loom"
            cache.mkdir(parents=True)
            outside = root / "audio/streams"
            outside.mkdir()
            uuid = "ac" * 16
            removed = [cache / f".{uuid}.opus", enhanced / f".{uuid}.part"]
            kept = [cache / "published.opus", cache / ".settings.part", outside / f".{uuid}.opus"]
            for path in removed + kept:
                path.write_bytes(b"sample")
            (root / prepare.zero_family.profile("swbf1").side_dir).mkdir()
            with (mock.patch.object(prepare, "PUBLIC", root), mock.patch.object(prepare, "GAME", root),
                  mock.patch.object(prepare, "prepare_all", return_value=0),
                  mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf1"}),
                  mock.patch.object(sys, "argv", ["prepare.py", "--no-enhanced-sound"])):
                self.assertEqual(prepare.main(), 0)
            self.assertFalse(any(path.exists() for path in removed))
            self.assertTrue(all(path.read_bytes() == b"sample" for path in kept))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_2005_interleaved_loop_uses_declared_frames_and_keeps_channel_order(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
            root = Path(directory) / "audio/enhanced"
            # Two stereo substreams, two blocks per interleave. The final block is playable.
            def stereo_block(left, right):
                return struct.pack("<hBBhBB", left, 0, 0, right, 0, 0) + bytes(64)
            raw = stereo_block(100, 200) * 2 + stereo_block(300, 400) * 2
            index = {"format": 5, "channels": 2, "substreams": 2, "substreamInterleave": 144,
                     "segments": {"bed": [0, 216, 240, 24000]}}
            args = audio.segment_args("loom", "bed", index, raw, "ambience", True, root)
            with mock.patch.object(audio, "enhance", wraps=audio.enhance) as enhance:
                _, _, report = audio.segment_job(args)
            channels = audio.np.array(list(enhance.call_args.args[0]))
            self.assertEqual((channels[:, 0] * 32768).tolist(), [100, 200, 300, 400])
            self.assertEqual(channels.shape[1], 120)
            self.assertEqual(report["channels"], 4)
            self.assertEqual(report["source_loop"], [0, 120])
            self.assertEqual(report["loop_frames"], [0, 240])
            self.assertTrue(audio.complete_opus(root / report["files"]["4ch"], 240))

    def test_2005_empty_appended_voice_slot_keeps_its_identity(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
            root = Path(directory) / "audio/enhanced"
            index = {"format": 5, "channels": 1, "segments": {"slot": [0, 0, 0, 24000]}}
            args = audio.segment_args("spool", "slot", index, b"", "voice", False, root)
            _, key, report = audio.segment_job(args)
            self.assertEqual((key, report["frames"], report["files"], report["fallback"]), ("slot", 0, {}, True))
            self.assertEqual(report["reason"], "empty")

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_2005_short_music_keeps_every_layout_at_the_source_loop(self):
        # BFE_ENHANCED_SURROUND=1: the surround copies made as before.
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}), \
                mock.patch.object(audio, "SURROUND", ("5.1", "7.1")):
            root = Path(directory) / "audio/enhanced"
            index = {"format": 5, "channels": 2, "segments": {"note": [0, 72, 32, 32000]}}
            args = audio.segment_args("chime", "note", index, bytes(72), "music", True, root)
            _, _, report = audio.segment_job(args)
            self.assertEqual(report["source_loop"], [0, 32])
            self.assertEqual(report["loop_frames"], [0, 48])
            self.assertEqual(set(report["files"]), {"stereo", "5.1", "7.1"})
            for name in report["files"].values():
                self.assertTrue(audio.complete_opus(root / name, 48))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_by_default_a_music_segment_is_made_and_planned_in_stereo_only(self):
        self.assertEqual(audio.SURROUND, ())
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
            root = Path(directory) / "audio/enhanced"
            # Surround copies an earlier preparation made of it go once it is made again.
            (root / "streams" / "chime").mkdir(parents=True)
            for layout in ("5.1", "7.1"):
                (root / "streams" / "chime" / f"note.{layout}.opus").write_bytes(b"old")
            index = {"format": 5, "channels": 2, "segments": {"note": [0, 72, 32, 32000]}}
            args = audio.segment_args("chime", "note", index, bytes(72), "music", True, root)
            _, _, report = audio.segment_job(args)
            self.assertEqual(set(report["files"]), {"stereo"})
            self.assertEqual(sorted(path.name for path in (root / "streams" / "chime").glob("*.opus")), ["note.opus"])
            # The upmix is no longer planned for.
            long = {"channels": 2, "segments": {"tune": [0, 1, 129 * 48000, 48000]}}
            with mock.patch.object(audio, "SURROUND", ("5.1", "7.1")):
                upmixed = audio.segment_bytes(long, "tune", "music")
            self.assertEqual(upmixed - audio.segment_bytes(long, "tune", "music"), int(2.5 * 129 * audio.zero_memory.MB))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_music_made_before_with_its_surround_copies_is_kept_and_not_made_again(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}):
            root = Path(directory) / "audio/enhanced"
            index = {"format": 5, "channels": 2, "segments": {"note": [0, 72, 32, 32000]}}
            args = audio.segment_args("chime", "note", index, bytes(72), "music", True, root)
            with mock.patch.object(audio, "SURROUND", ("5.1", "7.1")):
                _, _, before = audio.segment_job(args)
            with mock.patch.object(audio, "encode_segment", side_effect=AssertionError("made again")):
                _, _, after = audio.segment_job(args)
            self.assertEqual(after, before)
            self.assertEqual(set(after["files"]), {"stereo", "5.1", "7.1"})
            self.assertTrue(all((root / name).exists() for name in after["files"].values()))

    def test_conflicting_sublevel_settings_share_one_treatment_per_preparation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with mock.patch.object(audio, "OUT", root / "audio/enhanced"):
                for i, first in enumerate(["music", "ambience"]):
                    session = root / str(i)
                    session.mkdir()
                    self.assertEqual(audio.shared_stream_settings(session, "thread", (first, False)), (first, False))
                    self.assertEqual(audio.shared_stream_settings(session, "thread", ("voice", True)), (first, False))
                    self.assertEqual(audio.shared_stream_settings(session, "needle", ("voice", True)), ("voice", True))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_parallel_sublevels_encode_a_contended_segment_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "audio/enhanced"
            root.mkdir(parents=True)
            ctx = multiprocessing.get_context("spawn")
            gate = ctx.Event()
            jobs = [ctx.Process(target=worker, args=(root, gate)) for _ in range(2)]
            for job in jobs:
                job.start()
            gate.set()
            for job in jobs:
                job.join(30)
                if job.is_alive():
                    job.kill()
                    job.join()
                self.assertEqual(job.exitcode, 0)
            self.assertEqual((root / "encodes").read_text().splitlines(), ["encode"])

    def test_interrupted_encoder_preserves_published_stream(self):
        class Fail:
            """An encoder that writes part of its file and stops with an error."""
            def __init__(self, cmd, **kwargs):
                Path(cmd[-1]).write_bytes(b"unfinished")
                self.stdin = open(os.devnull, "wb")
            def __enter__(self):
                return self
            def __exit__(self, *_):
                self.stdin.close()
            def wait(self):
                return 1
        with tempfile.TemporaryDirectory() as directory, mock.patch("subprocess.Popen", Fail):
            dest = Path(directory) / "pulse.opus"
            for previous in (None, b"previous audio"):
                if previous is not None:
                    dest.write_bytes(previous)
                with self.assertRaises(subprocess.CalledProcessError):
                    audio.write_opus(dest, audio.np.zeros((1, 1024)))
                self.assertEqual(dest.read_bytes() if dest.exists() else None, previous)
                self.assertEqual(list(dest.parent.iterdir()), [] if previous is None else [dest])

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_repair_keeps_a_decodable_stream_and_remembers_failed_attempts(self):
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            out = public / "enhanced"
            stream, key, report = audio.segment_job(segment(out))
            master = out / report["files"]["1ch"]
            battle = out / "linen"
            alias = battle / report["files"]["1ch"]
            alias.parent.mkdir(parents=True)
            alias.hardlink_to(master)
            report["frames"] += 1
            (battle / "manifest.json").write_text(json.dumps({"streams": {stream: {key: report}}}))
            broken = out / "silk/manifest.json"
            broken.parent.mkdir()
            broken.write_text('{"streams":')
            with (mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public),
                  mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory}),
                  mock.patch.object(audio, "encode_segment", side_effect=AssertionError("healthy encode"))):
                banks = []
                self.assertEqual(audio.repair_streams(banks.append), (0, 0))
                self.assertEqual(banks, ["linen"])
                with mock.patch.object(audio, "complete_opus", side_effect=AssertionError("reread healthy audio")):
                    self.assertEqual(audio.repair_streams(), (0, 0))
                master.write_bytes(b"incomplete")
                self.assertEqual(audio.repair_streams(), (0, 0))  # Missing source bank.
                with mock.patch.object(audio, "segment_lock", side_effect=AssertionError("repeat repair")):
                    self.assertEqual(audio.repair_streams(), (0, 0))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_temporary_encode_failure_can_retry_without_a_source_change(self):
        import errno
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            out = public / "enhanced"
            args = segment(out)
            stream, key, report = audio.segment_job(args)
            indexes = public / "streams"
            indexes.mkdir(parents=True)
            (indexes / "spool.bin").write_bytes(args[2])
            (indexes / "spool.json").write_text(json.dumps({"channels": 1, "segments": {key: [0, args[6], 1024, args[7]]}}))
            file = report["files"]["1ch"]
            master = out / file
            master.write_bytes(b"short")
            with (mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public),
                  mock.patch.dict(os.environ, {"XDG_CACHE_HOME": str(public.parent / "cache")})):
                with mock.patch.object(audio, "encode_segment", side_effect=OSError(errno.ENOSPC, "disk full")) as encode:
                    self.assertEqual(audio.repair_streams(), (0, 0))
                    encode.assert_called_once()
                saved = health.load(public.parent)
                self.assertEqual(saved["streams"][file][4], "retry")
                self.assertIn("disk full", saved["streams"][file][5])
                self.assertTrue(health.retry_due(saved, public, preparing=True))
                with mock.patch("shutil.disk_usage", return_value=type("Space", (), {"free": saved["retryEnhanced"]["free"] + (2 << 20)})()):
                    self.assertTrue(health.retry_due(saved, public))
                self.assertEqual(audio.repair_streams(), (1, 0))
                self.assertNotIn("retryEnhanced", health.load(public.parent))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_truncated_shared_stream_and_copied_alias_repair_automatically(self):
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            out = public / "enhanced"
            args = segment(out)
            stream, key, report = audio.segment_job(args)
            index = public / "streams"
            index.mkdir(parents=True)
            (index / "spool.bin").write_bytes(args[2])
            (index / "spool.json").write_text(json.dumps({"channels":1, "segments":{key:[0,args[6],1024,args[7]]}}))
            file = report["files"]["1ch"]
            master = out / file
            def decode(p):
                return subprocess.check_output(["ffmpeg", "-v", "error", "-i", str(p), "-f", "s16le", "-"])
            expected = decode(master)
            # An old run can have a segment receipt before its battle manifest exists.
            master.write_bytes(master.read_bytes()[:100])
            with mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public):
                self.assertEqual(audio.repair_streams(), (1, 0))
                self.assertEqual(audio.repair_streams(), (0, 0))
            self.assertEqual(decode(master), expected)
            for sub in ("linen", "cotton"):
                dest = out / sub / file
                dest.parent.mkdir(parents=True)
                (out / sub / "manifest.json").write_text(json.dumps({"streams": {stream: {key: report}}}))
                if sub == "linen":
                    dest.hardlink_to(master)
                else:
                    dest.write_bytes(master.read_bytes()[:-9])
            master.write_bytes(master.read_bytes()[:100])
            import prepare
            with (mock.patch.object(prepare, "PUBLIC", public.parent),
                  mock.patch.dict(os.environ, {"BFE_FAMILY":"swbf1", "BFE_CONTENT_DIR":str(public.parent),
                                               "XDG_CACHE_HOME":str(public.parent / "cache")}),
                  mock.patch.object(prepare, "check_install", return_value={"ok":True, "problems":[]}),
                  mock.patch.object(sys, "argv", ["prepare.py", "--check"])):
                self.assertEqual(prepare.main(), 0)
                self.assertEqual(master.stat().st_size, 100)
                with mock.patch.object(sys, "argv", ["prepare.py", "--maintain-sound"]):
                    self.assertEqual(prepare.main(), 0)
                    with mock.patch.object(prepare, "run_tool", side_effect=AssertionError("healthy launch ran a step")):
                        self.assertEqual(prepare.main(), 0)
            for folder in (out, out/"linen", out/"cotton"):
                self.assertEqual(decode(folder / file), expected)
            with mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public):
                self.assertEqual(audio.repair_streams(), (0, 0))

    def test_a_verified_library_is_looked_over_again_without_a_call_a_file(self):
        """The second look at streams that were verified reads the folders' lists and asks the system about
        no stream file by itself: a 2005 library has a hundred thousand of them, and a call for each, three
        times over, was minutes of a player's update that found nothing to repair."""
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            out = public / "enhanced"
            stream, key, report = audio.segment_job(segment(out))
            file = report["files"]["1ch"]
            for battle in ("linen", "silk", "wool"):
                alias = out / battle / file
                alias.parent.mkdir(parents=True)
                alias.hardlink_to(out / file)
                (out / battle / "manifest.json").write_text(json.dumps({"streams": {stream: {key: report}}}))
            with (mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public),
                  mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory})):
                read = []
                complete = audio.complete_opus
                with mock.patch.object(audio, "complete_opus", side_effect=lambda path, *a, **k: read.append(path) or complete(path, *a, **k)):
                    self.assertEqual(audio.repair_streams(), (0, 0))
                self.assertEqual(len(read), 1, "the battles' links are the shared file: read once")
                verdicts = health.load(public.parent)["streams"]
                self.assertEqual(sorted(verdicts), sorted([file, *(f"{battle}/{file}" for battle in ("linen", "silk", "wool"))]))
                self.assertTrue(all(row[2:] == ["ok"] and row[:2] == health.stamp(out / name) for name, row in verdicts.items()))
                asked = []
                stamp = health.stamp
                with (mock.patch.object(health, "stamp", side_effect=lambda path: asked.append(Path(path)) or stamp(path)),
                      mock.patch.object(audio, "complete_opus", side_effect=AssertionError("read a verified stream again")),
                      mock.patch.object(audio, "place_stream", side_effect=AssertionError("placed a verified link again"))):
                    self.assertEqual(audio.repair_streams(), (0, 0))
                self.assertEqual([path for path in asked if out in path.parents], [], "no stream file asked about by itself")
                self.assertEqual(len(asked), 2, "the stream's index and data, once for all its segments' battles")
                self.assertEqual(health.load(public.parent)["streams"], verdicts)
                # A battle whose link goes missing plays the shared stream: nothing is read or put back.
                (out / "silk" / file).unlink()
                with mock.patch.object(audio, "complete_opus", side_effect=AssertionError("read a verified stream again")):
                    self.assertEqual(audio.repair_streams(), (0, 0))
                self.assertFalse((out / "silk" / file).exists())
                self.assertNotIn(f"silk/{file}", health.load(public.parent)["streams"])
                # A damaged one would be played before the shared one: it is put back.
                (out / "wool" / file).unlink()
                (out / "wool" / file).write_bytes(b"cut")
                self.assertEqual(audio.repair_streams(), (0, 1))
                self.assertTrue((out / "wool" / file).samefile(out / file))

    @contextlib.contextmanager
    def library(self, **battles):
        """A prepared sound folder: battles {name: their streams}, each stream one second of made-up sound in one
        segment. Gives (public audio folder, a function that makes a battle's Enhanced streams)."""
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "content/audio"
            out = public / "enhanced"
            (public / "streams").mkdir(parents=True)
            raw = bytes(range(36)) * 375
            for battle, streams in battles.items():
                (public / battle).mkdir()
                (public / battle / "sound.json").write_text(json.dumps({"samples": {}, "objects": [], "streams": streams}))
                for name in streams:
                    (public / "streams" / f"{name}.bin").write_bytes(raw)
                    (public / "streams" / f"{name}.json").write_text(json.dumps(
                        {"channels": 1, "segments": {"0xa1": [0, len(raw), 24000, 24000]}}))

            def make(battle):
                with audio.StreamFiles(public / "streams") as data, contextlib.redirect_stdout(io.StringIO()):
                    group = audio.Battle(battle, data, only="streams")
                    for item in group.items:
                        function, argument = group.task(item)
                        outcome = function(argument)
                        group.spent(item, outcome)
                        self.assertFalse(group.done(item, outcome))
                    group.finish()
                return group

            with (mock.patch.object(audio, "OUT", out), mock.patch.object(audio, "PUBLIC", public),
                  mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf1", "XDG_CACHE_HOME": str(Path(directory) / "cache")})):
                yield public, make

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_battles_share_a_stream_without_a_link_each_and_the_next_check_reads_none(self):
        with self.library(linen=["warp_vo", "weft"], silk=["warp_vo"]) as (public, make):
            out = public / "enhanced"
            self.assertEqual(make("linen").made["segment"], 2)
            self.assertEqual(make("silk").reused["segment"], 1)
            self.assertEqual(sorted(p.relative_to(out).as_posix() for p in out.rglob("*.opus")),
                             ["streams/warp_vo/0xa1.opus", "streams/weft/0xa1.opus"])
            for battle in ("linen", "silk"):
                self.assertFalse((out / battle / "streams").exists())
                report = json.loads((out / battle / "manifest.json").read_bytes())["streams"]["warp_vo"]["0xa1"]
                self.assertEqual(report["files"], {"1ch": "streams/warp_vo/0xa1.opus"})
            # Each stream was read back before it was published: the check that ends the preparation
            # reads neither again, and takes what was remembered into the record.
            self.assertEqual(sorted(health.remembered_encodes(public.parent)[0]),
                             ["streams/warp_vo/0xa1.opus", "streams/weft/0xa1.opus"])
            with mock.patch.object(audio, "complete_opus", side_effect=AssertionError("read a fresh encode again")):
                self.assertEqual(audio.repair_streams(), (0, 0))
                self.assertEqual(health.remembered_encodes(public.parent), ({}, []))
                self.assertEqual(audio.repair_streams(), (0, 0))
            rows = health.load(public.parent)["streams"]
            self.assertEqual(rows, {name: [*health.stamp(out / name), "ok"] for name in rows})
            self.assertEqual(len(rows), 2)
            self.assertEqual(sorted(p.relative_to(out).as_posix() for p in out.rglob("*.opus")), sorted(rows))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_a_stream_damaged_after_it_was_published_is_still_found_and_made_again(self):
        with self.library(linen=["warp_vo", "weft"]) as (public, make):
            make("linen")
            damaged = public / "enhanced/streams/weft/0xa1.opus"
            whole = damaged.read_bytes()
            damaged.write_bytes(whole[:-20] + bytes(20))
            read = []
            complete = audio.complete_opus
            with mock.patch.object(audio, "complete_opus",
                                   side_effect=lambda path, *a, **k: read.append(Path(path).name) or complete(path, *a, **k)):
                self.assertEqual(audio.repair_streams(), (1, 0))
            # The damaged one, and the new encode under its temporary name. Not the one left alone.
            self.assertEqual((len(read), read[0]), (2, "0xa1.opus"))
            self.assertRegex(read[1], r"^\.[0-9a-f]{32}\.opus$")
            self.assertTrue(audio.complete_opus(damaged, 48000))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_a_battle_made_again_drops_only_the_links_that_are_not_the_shared_stream_now(self):
        with self.library(linen=["warp_vo", "weft"]) as (public, make):
            out = public / "enhanced"
            make("linen")
            for name in ("warp_vo", "weft"):  # as a library made before has them
                audio.place_stream(out / f"streams/{name}/0xa1.opus", out / f"linen/streams/{name}/0xa1.opus")
            (out / "streams/weft/0xa1.json").unlink()
            self.assertEqual(make("linen").made["segment"], 1)
            self.assertTrue((out / "linen/streams/warp_vo/0xa1.opus").samefile(out / "streams/warp_vo/0xa1.opus"))
            self.assertFalse((out / "linen/streams/weft/0xa1.opus").exists(), "it would play the earlier encode")
            self.assertEqual(audio.repair_streams(), (0, 0))

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_an_encode_that_does_not_read_back_whole_is_never_published(self):
        fsync = os.fsync
        with tempfile.TemporaryDirectory() as directory:
            dest = Path(directory) / "pulse.opus"
            tone = audio.np.zeros((1, 4800))
            stamp = audio.write_opus(dest, tone)
            self.assertEqual(stamp, health.stamp(dest))
            before = dest.read_bytes()

            def damage(descriptor):
                """The disk keeps other bytes than the encoder wrote."""
                os.lseek(descriptor, -8, os.SEEK_END)
                os.write(descriptor, b"\xff" * 8)
                fsync(descriptor)

            with mock.patch("os.fsync", damage), mock.patch.object(audio, "replace") as rename:
                with self.assertRaises(OSError) as caught:
                    audio.write_opus(dest, tone)
                rename.assert_not_called()
            self.assertTrue(health.retryable_io(caught.exception))
            self.assertEqual(dest.read_bytes(), before)
            self.assertEqual(list(dest.parent.iterdir()), [dest])

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_a_whole_stream_that_is_too_short_is_never_published(self):
        """An encoder that stops early and closes its file leaves a stream that decodes without an error."""
        popen = subprocess.Popen
        with tempfile.TemporaryDirectory() as directory:
            dest, short = Path(directory) / "pulse.opus", Path(directory) / "short.opus"
            audio.write_opus(short, audio.np.zeros((1, 4800)))
            self.assertFalse(audio.complete_opus(short, 48000))
            self.assertTrue(audio.complete_opus(short, 48000, accept_decodable=True), "the check for a library's older files")

            class Early:
                """The encoder, given only the first 4,800 samples."""
                def __init__(self, *args, **options):
                    self.process = popen(*args, **options)
                    self.stdin = SimpleNamespace(write=lambda data: self.process.stdin.write(data[:4800 * 4]),
                                                 close=self.process.stdin.close)
                    self.wait = self.process.wait

                def __enter__(self):
                    return self

                def __exit__(self, *_):
                    self.process.__exit__(None, None, None)

            with mock.patch.object(audio.subprocess, "Popen", Early), mock.patch.object(audio, "replace") as rename:
                with self.assertRaises(OSError) as caught:
                    audio.write_opus(dest, audio.np.zeros((1, 48000)))
                rename.assert_not_called()
            self.assertTrue(health.retryable_io(caught.exception))
            self.assertEqual(list(dest.parent.iterdir()), [short])

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires ffmpeg")
    def test_a_battle_made_by_itself_keeps_the_treatment_its_streams_were_made_with(self):
        """The other battles' manifests have the gain of the shared stream there is."""
        with self.library(linen=["warp"], silk=["warp"]) as (public, make):
            record = public / "enhanced/streams/warp/0xa1.json"
            with mock.patch.object(audio, "stream_kinds", return_value={"warp": ("music", True)}):
                make("linen")
            made, stream = json.loads(record.read_bytes()), health.stamp(record.with_suffix(".opus"))
            self.assertEqual((made["kind"], made["loop"]), ("music", True))
            self.assertEqual(make("silk").made["segment"], 0)
            self.assertEqual(health.stamp(record.with_suffix(".opus")), stream)
            manifests = [json.loads((public / f"enhanced/{battle}/manifest.json").read_bytes()) for battle in ("linen", "silk")]
            self.assertEqual(manifests[0]["streams"], manifests[1]["streams"])
            # Made by an earlier version of the treatment, it is made again as the battle asks.
            with mock.patch.object(audio, "current_entry", return_value=None):
                self.assertIsNone(audio.made_stream_settings("warp"))

    def test_progress_is_said_by_length_when_asked(self):
        """Progress counts the sound made against the whole by length; sound
        made before leaves the whole; nothing is printed unless asked."""
        with tempfile.TemporaryDirectory() as directory:
            streams = Path(directory) / "streams"
            streams.mkdir()
            (streams / "mus.json").write_text(json.dumps({"segments": {"a": [0, 4, 48000, 24000], "b": [4, 4, 24000, 24000]}}))
            with mock.patch.object(audio, "PUBLIC", Path(directory)):
                self.assertEqual(audio.streams_seconds(["mus", "missing"]), 3.)
            said = io.StringIO()
            with mock.patch.dict(os.environ, {"BFE_STEP_PROGRESS": "1"}), contextlib.redirect_stdout(said):
                progress = audio.Progress(3.)
                progress.whole += 1.
                progress.add(1.)
                progress.said = 0.
                progress.add(1., before=True)
            self.assertEqual([json.loads(line[2:])["progress"] for line in said.getvalue().splitlines()], [0.25, 0.333])
            quiet = io.StringIO()
            with mock.patch.dict(os.environ, {}, clear=True), contextlib.redirect_stdout(quiet):
                audio.Progress(3.).add(1.)
            self.assertEqual(quiet.getvalue(), "")

    def test_a_step_of_several_battles_only_goes_forward(self):
        """A mod's sound is made one battle to a run: each run's part counts on from
        the last, or a reader that takes only a higher part would stand still."""
        import zero_mod_sound
        runs = []

        def run_tool(script, *args, env):
            if "--plan-streams" not in args:
                runs.append(env["BFE_STEP_PART"])
            return True

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with mock.patch.object(zero_mod_sound, "banks_to_make", return_value=["silk", "tin", "wool"]), \
                    mock.patch.object(zero_mod_sound, "seed", return_value=root):
                self.assertTrue(zero_mod_sound.make(root / "mod", root, root / "out", 1, run_tool, {}))
        said = io.StringIO()
        for part in runs:
            with mock.patch.dict(os.environ, {"BFE_STEP_PROGRESS": "1", "BFE_STEP_PART": part}), contextlib.redirect_stdout(said):
                progress = audio.Progress(2.)
                for _ in range(2):
                    progress.said = 0.
                    progress.add(1.)
        self.assertEqual([json.loads(line[2:])["progress"] for line in said.getvalue().splitlines()],
                         [0.167, 0.333, 0.5, 0.667, 0.833, 1.])


class SoundRecordTests(unittest.TestCase):
    """The record of verified sound (zero_sound_health), and how it follows a rebuilt library."""

    def test_processes_remember_their_encodes_side_by_side(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory}):
            root = Path(directory) / "content"
            with ThreadPoolExecutor(8) as pool:
                self.assertTrue(all(pool.map(lambda n: health.remember_encodes(root, {f"streams/s/{n}.opus": [n, n]}), range(40))))
            health.remember_encodes(Path(directory) / "other", {"streams/s/0.opus": [9, 9]})
            found, files = health.remembered_encodes(root)
            self.assertEqual(found, {f"streams/s/{n}.opus": [[n, n]] for n in range(40)})
            files[0].write_bytes(b"{")  # one that cannot be read costs its own streams only
            self.assertEqual(len(health.remembered_encodes(root)[0]), 39)
            health.forget_encodes(files)
            self.assertEqual(health.remembered_encodes(root), ({}, []))

    def test_the_record_s_name_is_the_one_the_client_works_out(self):
        """rust/bfe-desktop/src/sound_health.rs has the same paths and spellings in its tests."""
        for path, spelled in (
                ("F:\\Games\\Battlefront Eternal\\game-data\\swbf2\\.content", "f:\\games\\battlefront eternal\\game-data\\swbf2\\.content"),
                ("F:/GAMES/Battlefront Eternal", "f:\\games\\battlefront eternal"),
                ("\\\\?\\F:\\Games", "f:\\games"),
                ("\\\\Server\\Share\\Games", "\\\\server\\share\\games"),
                ("\\\\?\\UNC\\Server\\Share\\Games", "\\\\server\\share\\games"),
                ("C:\\Stra\u1e9ee \u212a \xc4\u03a3\u0130", "c:\\stra\u1e9ee \u212a \xc4\u03a3\u0130")):
            self.assertEqual(health.spelling(path, windows=True), spelled)
        ordinary = health.spelling("\\\\?\\F:\\Games\\Battlefront Eternal\\game-data\\swbf2\\.content", windows=True)
        self.assertEqual(ordinary, ntpath.normcase("F:\\Games\\Battlefront Eternal\\game-data\\swbf2\\.content"), "as before")
        for path, name in ((ordinary, "f540d42fca81af1352ba070c3363b1a98a513140e1380877bfb895704156faa0"),
                           (health.spelling("/home/player/Battlefront Eternal/game-data", windows=False),
                            "8c8f9b40722b31362de191937382073a0ab2f4c205ba4fe61af2ab1507b4f53d")):
            self.assertEqual(hashlib.sha256(os.fsencode(path)).hexdigest(), name)
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory}):
            root = Path(directory).resolve()
            key = hashlib.sha256(os.fsencode(health.spelling(root))).hexdigest()
            self.assertEqual(health.record_path(root), Path(directory) / "battlefront-eternal/sound" / f"{key}.json")

    @unittest.skipUnless(os.name == "nt", "a name is lowered only on Windows")
    def test_a_record_under_an_earlier_name_is_read_and_takes_the_new_one(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory}):
            plain_root, root = Path(directory) / "Plain", Path(directory) / "\xc4rger"
            for folder in (plain_root, root):
                folder.mkdir()
            self.assertEqual(health.earlier_path(plain_root), health.record_path(plain_root))
            earlier = health.earlier_path(root)
            self.assertNotEqual(earlier, health.record_path(root))
            record = {"version": health.VERSION, "streams": {"a": [1, 2, "ok"]}}
            health.write_record(earlier, record)
            self.assertEqual(health.load(root), record)
            self.assertTrue(health.save(root, {**record, "more": 1}))
            self.assertFalse(earlier.exists())
            self.assertEqual(health.load(root), {**record, "more": 1})

    NEW = {"version": health.VERSION, "streams": {"a": [1, 2, "ok"]}, "retryEnhanced": {"after": 1, "free": 2, "reason": "its own"}}
    BLANK = {"version": health.VERSION}

    @contextlib.contextmanager
    def moved(self, record, place=health.NOTES[0]):
        """A rebuilt library the client stopped after moving into place: its folder, and the path of the record made
        for it, `record` (None: only what an encoder left). The replaced library has a record and what an encoder
        left under the folder's own name."""
        with (tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, {"XDG_CACHE_HOME": directory}),
              contextlib.redirect_stdout(io.StringIO())):
            root = Path(directory) / "library"
            (root / place).parent.mkdir(parents=True)
            own = health.record_path(root)
            theirs = own.with_name("ab" * 32 + ".json")
            old = {"version": health.VERSION, "retryEnhanced": {"after": 9e12, "free": 9e18, "reason": "the replaced library's"}}
            for path, data, stream in ((own, old, "old"), (theirs, record, "new")):
                if data is not None:
                    health.write_record(path, data)
                health.write_record(path.with_name(path.stem + ".1.fresh.json"),
                                    {"version": health.VERSION, "streams": {f"streams/s/{stream}.opus": [1, 2]}})
            (root / place).write_text(json.dumps({"record": theirs.stem, "target": own.stem, "id": "cd" * 32}))
            yield root, theirs

    def test_a_record_the_client_had_no_time_to_move_is_the_library_s_and_is_moved(self):
        for record, place in itertools.product((self.NEW, None), health.NOTES):
            with self.subTest(record=record, place=place), self.moved(record, place) as (root, theirs):
                self.assertEqual(own_record(root), record or self.BLANK)
                found, files = health.remembered_encodes(root)
                self.assertEqual(found, {"streams/s/new.opus": [[1, 2]]}, "never the replaced library's")
                # A record that cannot be written leaves everything to be read the same way again.
                with mock.patch.object(health, "atomic_write", side_effect=OSError("held")):
                    self.assertFalse(health.save(root, health.load(root), files))
                self.assertEqual((own_record(root), health.remembered_encodes(root)), (record or self.BLANK, (found, files)))
                # One written before what the encoders left is taken in: that waits, and so does the note.
                saved = {**health.load(root), "manifests": {}}
                self.assertEqual(saved["adopted"], "cd" * 32)
                self.assertTrue(health.save(root, saved))
                self.assertEqual((health.load(root), health.remembered_encodes(root)), (saved, (found, files)))
                self.assertTrue((root / place).exists())
                health.remember_encodes(root, {"streams/s/newer.opus": [3, 4]})
                found, files = health.remembered_encodes(root)
                self.assertEqual(sorted(found), ["streams/s/new.opus", "streams/s/newer.opus"])
                self.assertTrue(health.save(root, saved, files))
                self.assertEqual((health.load(root), health.remembered_encodes(root)), (saved, ({}, [])))
                self.assertFalse((root / place).exists())
                self.assertEqual(list(files_of(theirs.parent)), [health.record_path(root).name])

    def test_what_was_saved_is_what_is_loaded_whatever_could_not_be_removed(self):
        """Another program can hold any of the files: the record written last is the library's all the same."""
        unlink = health.unlink
        held_parts = ("ab" * 32 + ".json", ".1.fresh.json", health.NOTE, "")
        for record, held in itertools.product((self.NEW, None), held_parts):
            with self.subTest(record=record, held=held), self.moved(record) as (root, theirs):
                def refuse(path, **options):
                    if held in Path(path).name:
                        raise PermissionError(13, "held", str(path))
                    unlink(path, **options)

                for number in range(2):
                    saved = {**health.load(root), "retryEnhanced": {"after": number, "free": 1, "reason": "newer"}}
                    with mock.patch.object(health, "unlink", refuse):
                        self.assertTrue(health.save(root, saved, health.remembered_encodes(root)[1]))
                    self.assertEqual(health.load(root), saved)
                    self.assertNotIn("streams/s/old.opus", health.remembered_encodes(root)[0])
                self.assertTrue(health.save(root, saved, health.remembered_encodes(root)[1]))
                self.assertEqual((health.load(root), health.remembered_encodes(root)), (saved, ({}, [])))
                self.assertEqual(list(files_of(theirs.parent)), [health.record_path(root).name])
                self.assertIsNone(health.handoff(root))

    def test_a_note_that_says_nothing_has_the_sound_verified_from_the_start(self):
        with self.moved(self.NEW) as (root, theirs):
            own, name, ident = health.record_path(root), theirs.stem, "cd" * 32
            note = {"record": name, "target": own.stem, "id": ident}
            staged = files_of(theirs.parent)[theirs.name]
            for text in ("{", "[]", json.dumps({**note, "record": "../../other"}), json.dumps({**note, "record": 5}),
                         json.dumps({**note, "id": "x"}), json.dumps({"record": name, "id": ident}),
                         json.dumps({**note, "target": "AB" * 32})):
                (root / health.NOTES[0]).write_text(text)
                health.write_record(own, {**self.NEW, "old": True})
                self.assertEqual(own_record(root), self.BLANK, text)
                self.assertEqual(health.remembered_encodes(root)[0], {}, text)
                self.assertTrue(health.save(root, {**health.load(root), "verified": True}))
                self.assertEqual(own_record(root), {**self.BLANK, "verified": True}, text)
                self.assertFalse((root / health.NOTES[0]).exists(), text)
                self.assertEqual(files_of(theirs.parent)[theirs.name], staged)
            # A folder that is still where it was prepared has its own record.
            (root / health.NOTES[0]).write_text(json.dumps({**note, "record": own.stem, "target": "ef" * 32}))
            self.assertIsNone(health.handoff(root))
            self.assertEqual(own_record(root), {**self.BLANK, "verified": True})

    def test_a_copy_of_a_library_does_not_use_up_the_record_its_note_names(self):
        for record, place, had_one in itertools.product((self.NEW, None), health.NOTES, (False, True)):
            with self.subTest(record=record, place=place, had_one=had_one), self.moved(record, place) as (root, theirs):
                copy = root.with_name("copy")
                shutil.copytree(root, copy)
                own, name = health.record_path(copy), f"{health.record_path(copy).stem}.1.fresh.json"
                before, tree = files_of(theirs.parent), files_of(root)
                earlier = health.load(copy)  # Of a library that was there before, or of none.
                shutil.copy2(root / place, copy / place)
                if had_one:  # Another library was at the copy's place before.
                    health.write_record(own, {**self.NEW, "other": True})
                    health.write_record(own.with_name(name), {"version": health.VERSION, "streams": {"streams/s/new.opus": [1, 2]}})
                self.assertEqual(health.remembered_encodes(copy), ({}, []))
                self.assertFalse(health.save(copy, earlier), "nothing is saved while it is in doubt")
                self.assertEqual(own_record(copy), self.BLANK, "every stream is verified")
                self.assertFalse(own.with_name(name).exists())
                self.assertFalse(health.save(copy, earlier), "nor what was read before over the new record")
                self.assertTrue(health.save(copy, {**health.load(copy), "verified": True}, health.remembered_encodes(copy)[1]))
                # From then on the copy has its own, and what its encoders leave.
                self.assertEqual(own_record(copy), {**self.BLANK, "verified": True})
                self.assertTrue(health.remember_encodes(copy, {"streams/s/mine.opus": [5, 6]}))
                found, files = health.remembered_encodes(copy)
                self.assertEqual(found, {"streams/s/mine.opus": [[5, 6]]})
                self.assertTrue(health.save(copy, health.load(copy), files))
                self.assertEqual(files_of(copy), {name: file for name, file in tree.items() if name != place})
                self.assertEqual(files_of(root), tree, "the original's note is its own")
                # The library it was copied from finds all of its own.
                now = files_of(theirs.parent)
                self.assertEqual({name: now.pop(name) for name in before}, before)
                self.assertEqual(list(now), [own.name])
                self.assertEqual(own_record(root), record or self.BLANK)
                self.assertEqual(health.remembered_encodes(root)[0], {"streams/s/new.opus": [[1, 2]]})
                self.assertTrue(health.save(root, health.load(root), health.remembered_encodes(root)[1]))
                self.assertEqual(own_record(root), record or self.BLANK)
                self.assertEqual(own_record(copy), {**self.BLANK, "verified": True})

    @unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
    def test_a_copied_stream_of_the_same_size_and_time_is_read(self):
        with self.moved(None) as (root, theirs):
            out = root / "audio/enhanced"
            stream, key, report = audio.segment_job(segment(out))
            file = report["files"]["1ch"]
            (out / "linen").mkdir()
            (out / "linen/manifest.json").write_text(json.dumps({"streams": {stream: {key: report}}}))
            health.write_record(theirs, {**self.BLANK, "streams": {file: [*health.stamp(out / file), "ok"]}})
            copy = root.with_name("copy")
            stamp, data = health.stamp(out / file), (out / file).read_bytes()
            copied = copy / "audio/enhanced" / file

            def verify(library):
                read, complete = [], audio.complete_opus
                with (mock.patch.object(audio, "OUT", library / "audio/enhanced"), mock.patch.object(audio, "PUBLIC", library / "audio"),
                      mock.patch.object(audio, "complete_opus", side_effect=lambda path, *a, **k: read.append(path) or complete(path, *a, **k))):
                    audio.repair_streams()
                return read[:1], health.load(library)["streams"][file][2]

            # Copied again and again with the same note, sound and then damaged, always of one size and time.
            for end in (data[-200:], bytes(200), data[-200:], bytes(200)):
                shutil.rmtree(copy, ignore_errors=True)
                shutil.copytree(root, copy)
                copied.write_bytes(data[:-200] + end)
                os.utime(copied, ns=(stamp[1], stamp[1]))
                self.assertEqual(health.stamp(copied), stamp)
                read, verdict = verify(copy)
                self.assertEqual((read, verdict == "ok"), ([copied], any(end)))
                if verdict == "ok":
                    self.assertEqual(verify(copy), ([], "ok"), "verified once, not at every start")
            self.assertEqual(verify(root), ([], "ok"))

    def test_an_older_verification_does_not_write_over_a_newer_library_s_record(self):
        for finished in (False, True):
            with self.subTest(finished=finished), self.moved(self.NEW) as (root, theirs):
                old = {**health.load(root), "older": True}
                taken = health.remembered_encodes(root)[1]
                # The library is replaced once more while the older one is verified.
                newer = theirs.with_name("ef" * 32 + ".json")
                health.write_record(newer, {**self.NEW, "newer": True})
                note = json.dumps({"record": newer.stem, "target": health.record_path(root).stem, "id": "12" * 32})
                (root / health.NOTES[0]).write_text(note)
                if finished:
                    self.assertTrue(health.save(root, health.load(root)))
                    self.assertIsNone(health.handoff(root))
                before = files_of(theirs.parent)
                self.assertFalse(health.save(root, old, taken))
                self.assertEqual(files_of(theirs.parent), before)
                self.assertEqual(own_record(root), {**self.NEW, "newer": True})
                self.assertEqual((root / health.NOTES[0]).exists(), not finished)
                # Nor does finishing the older move remove the newer one's note.
                health.settle(root, health.Handoff(theirs.with_name("no-such.json"), "cd" * 32))
                self.assertEqual((root / health.NOTES[0]).exists(), not finished)
                self.assertEqual(own_record(root), {**self.NEW, "newer": True})

    def test_a_record_that_cannot_be_read_is_not_taken_for_none(self):
        reading = Path.read_bytes
        for cannot in (PermissionError(13, "held"), OSError(5, "input/output error"), None):
            with self.subTest(cannot=cannot), self.moved(self.NEW) as (root, theirs):
                path = health.record_path(root)
                health.save(root, {**health.load(root), "newer": True}, health.remembered_encodes(root)[1])
                self.assertIsNone(health.handoff(root), "settled: only the record says whose it is")
                left = path.with_name(path.stem + ".2.fresh.json")
                health.write_record(left, {"version": health.VERSION, "streams": {"streams/s/new.opus": [3, 4]}})
                older = {**self.BLANK, "older": True}  # Of a library before the moves had ids.

                def read(file):
                    if file == path and cannot:
                        raise cannot
                    return reading(file)

                if cannot is None:
                    path.write_bytes(b'{"version": 2, "adop')
                before = files_of(theirs.parent)
                with mock.patch.object(Path, "read_bytes", read):
                    self.assertFalse(health.save(root, older, [left]))
                    if cannot:
                        found = health.load(root)
                        self.assertEqual({**found, "adopted": None}, {**self.BLANK, "adopted": None})
                        self.assertFalse(health.save(root, found, [left]))
                self.assertEqual(files_of(theirs.parent), before)
                if cannot:
                    self.assertFalse(health.save(root, found, [left]), "nor when it reads again")
                    self.assertFalse(health.save(root, older, [left]))
                    self.assertEqual(own_record(root), {**self.NEW, "newer": True})
                else:  # It never will be read again: the next to look starts over, and the older one is still refused.
                    with mock.patch.object(health, "_hold", return_value=False):
                        self.assertEqual(own_record(root), self.BLANK)
                    self.assertEqual(files_of(theirs.parent), before)
                    self.assertEqual(own_record(root), self.BLANK)
                    self.assertFalse(health.save(root, older))
                    self.assertTrue(health.save(root, health.load(root)))

    def test_a_move_is_not_finished_over_a_record_that_cannot_be_read(self):
        """The note says which move it is, and still the record there is not written over: it can be this library's
        already, with more in it than the one it was made from."""
        reading = Path.read_bytes
        for own, cannot in itertools.product((True, False), (PermissionError(13, "held"), OSError(5, "input/output error"))):
            with self.subTest(own=own, cannot=cannot), self.moved(self.NEW) as (root, theirs):
                loaded = {**health.load(root), "newer": True}
                self.assertTrue(health.save(root, loaded) if own else True)  # What the encoders left waits, and so does the note.
                self.assertIsNotNone(health.handoff(root))
                unreadable, taken = health.record_path(root) if own else theirs, health.remembered_encodes(root)[1]
                if own:
                    health.write_record(theirs, self.NEW)  # Could not be removed.

                def read(file):
                    if file == unreadable:
                        raise cannot
                    return reading(file)

                before, tree = files_of(theirs.parent), files_of(root)
                with mock.patch.object(Path, "read_bytes", read):
                    found = health.load(root)
                    self.assertNotIn("streams", found)
                    for record in (found, loaded):
                        self.assertFalse(health.save(root, record, taken))
                self.assertFalse(health.save(root, found, taken), "nor when it reads again")
                self.assertEqual((files_of(theirs.parent), files_of(root)), (before, tree))
                self.assertEqual(own_record(root), {**self.NEW, "newer": True} if own else self.NEW)
                self.assertTrue(health.save(root, health.load(root), taken))
                self.assertIsNone(health.handoff(root))

    def test_a_damaged_record_does_not_cost_the_library_its_own_note(self):
        for own, text in itertools.product((True, False), (b"{", b"", b"[]", bytes(4))):
            with self.subTest(own=own, text=text), self.moved(self.NEW) as (root, theirs):
                loaded, tree = health.load(root), files_of(root)
                (health.record_path(root) if own else theirs).write_bytes(text)
                before = files_of(theirs.parent)
                self.assertFalse(health.save(root, loaded))
                self.assertEqual(files_of(theirs.parent), before)
                self.assertEqual(own_record(root), self.BLANK)
                self.assertEqual(files_of(root), tree)
                found, taken = health.remembered_encodes(root)
                self.assertEqual(found, {"streams/s/new.opus": [[1, 2]]})
                self.assertTrue(health.save(root, {**health.load(root), "verified": True}, taken))
                self.assertEqual(own_record(root), {**self.BLANK, "verified": True})
                self.assertEqual(list(files_of(theirs.parent)), [health.record_path(root).name])
                self.assertIsNone(health.handoff(root))

    def test_a_note_that_reads_only_the_second_time_is_kept(self):
        reading = Path.read_bytes
        for failures in range(1, 4):
            with self.subTest(failures=failures), self.moved(self.NEW) as (root, theirs):
                before, tree, left = files_of(theirs.parent), files_of(root), [PermissionError(13, "held")] * failures

                def read(file):
                    if file.name == health.NOTE and left:
                        raise left.pop()
                    return reading(file)

                for expected in [self.BLANK] * failures + [self.NEW]:
                    with mock.patch.object(Path, "read_bytes", read):
                        found = own_record(root)
                    self.assertEqual(found, expected)
                    self.assertEqual((files_of(theirs.parent), files_of(root)), (before, tree))
                self.assertEqual(left, [])

    def test_starting_over_keeps_the_note_of_a_library_moved_here_meanwhile(self):
        with self.moved(self.NEW) as (root, theirs):
            note = next(root / place for place in health.NOTES if (root / place).exists())
            own, writing = note.read_bytes(), health.write_record
            note.write_bytes(json.dumps({**json.loads(own), "target": "0" * 64}).encode())
            self.assertEqual(health.handoff(root), health.FOREIGN)

            def write(path, record):
                note.write_bytes(own)
                return writing(path, record)

            with mock.patch.object(health, "write_record", write):
                self.assertEqual(own_record(root), self.BLANK)
            self.assertEqual(note.read_bytes(), own)
            self.assertEqual(own_record(root), self.NEW)

    def test_a_note_that_cannot_be_read_now_is_kept(self):
        reading = Path.read_bytes
        with self.moved(self.NEW) as (root, theirs):
            before, tree = files_of(theirs.parent), files_of(root)

            def read(file):
                if file.name == health.NOTE:
                    raise PermissionError(13, "held")
                return reading(file)

            with mock.patch.object(Path, "read_bytes", read):
                found = health.load(root)
                self.assertNotIn("streams", found)
                self.assertFalse(health.save(root, found))
            self.assertEqual((files_of(theirs.parent), files_of(root)), (before, tree))
            self.assertEqual(own_record(root), self.NEW)

    def test_temporaries_behind_a_link_are_not_this_folder_s(self):
        part, bank_part = f".{'ab' * 16}.part", f".bfe-bank-{'a' * 8}.part"
        with tempfile.TemporaryDirectory() as directory:
            for number, linked in enumerate(("audio", "audio/enhanced", "audio/enhanced/streams", "audio/linen")):
                root, outside = Path(directory) / f"library {number}", Path(directory) / f"other drive {number}"
                for folder in ("audio/enhanced/streams/era", "audio/linen"):
                    (root / folder).mkdir(parents=True)
                for file in (f"audio/enhanced/{part}", f"audio/enhanced/streams/era/{part}", f"audio/linen/{bank_part}"):
                    (root / file).write_text("x")
                every = files_of(root)
                (root / linked).rename(outside)
                link_folder(outside, root / linked)
                before = files_of(outside)
                self.assertTrue(before)
                self.assertEqual(files_of(root / linked), before, "the link does lead there")
                health.clean_temporaries(root / "audio/enhanced")
                health.clean_original_temporaries(root / "audio")
                self.assertEqual(files_of(outside), before, linked)
                left = [name for name in every if not name.startswith(linked + "/") and (root / name).exists()]
                self.assertEqual(left, [], "the folder's own go")
                # Without the link all of them are its own.
                os.unlink(root / linked) if (root / linked).is_symlink() else os.rmdir(root / linked)
                outside.rename(root / linked)
                health.clean_temporaries(root / "audio/enhanced")
                health.clean_original_temporaries(root / "audio")
                self.assertEqual(files_of(root), {}, linked)

    def test_processes_change_one_record_in_turn(self):
        with self.moved(self.NEW) as (root, theirs):
            gate = multiprocessing.get_context("spawn").Barrier(3)
            workers = [multiprocessing.get_context("spawn").Process(target=save_often, args=(root, number, gate)) for number in range(2)]
            for process in workers:
                process.start()
            save_often(root, 2, gate)
            for process in workers:
                process.join(60)
                self.assertEqual(process.exitcode, 0)
            found, files = health.remembered_encodes(root)
            self.assertEqual(len(found), 46, "every encode of all three, and the one left before")
            self.assertTrue(health.save(root, health.load(root), files))
            self.assertEqual(len(own_record(root)["filler"]), 50000)
            self.assertEqual(list(files_of(theirs.parent)), [health.record_path(root).name], "nothing half written is left")
            self.assertIsNone(health.handoff(root))

    def test_nothing_is_changed_while_another_program_has_the_records(self):
        with self.moved(self.NEW) as (root, theirs):
            context = multiprocessing.get_context("spawn")
            held, done = context.Event(), context.Event()
            process = context.Process(target=hold_records, args=(theirs.parent, held, done))
            process.start()
            self.assertTrue(held.wait(30))
            before, record = files_of(theirs.parent), {**self.NEW, "adopted": "cd" * 32}
            with mock.patch.object(health, "LOCK_WAIT", .1):
                self.assertFalse(health.save(root, record))
                self.assertFalse(health.remember_encodes(root, {"streams/s/1.opus": [1, 1]}))
                self.assertFalse(health.can_record(root))
                self.assertEqual(health.load(root), record, "reading it does no harm")
            self.assertEqual(files_of(theirs.parent), before)
            done.set()
            process.join(30)
            self.assertTrue(health.save(root, record))

    def test_a_note_behind_a_link_is_not_this_folder_s(self):
        """A player can have moved the sound to another drive and left a link (a junction) in its place."""
        for linked, place in (("audio", health.NOTES[0]), ("audio/enhanced", health.NOTES[0]), (".locks", health.NOTES[1])):
            for there in (True, False):
                with self.subTest(linked=linked, there=there), self.moved(self.NEW, place) as (root, theirs):
                    outside = root.with_name("other drive")
                    (root / linked).rename(outside)
                    link_folder(outside, root / linked)
                    self.assertTrue((root / place).is_file(), "the link does lead there")
                    if not there:
                        (root / place).unlink()
                    (outside / "kept").write_text("x")
                    before, staged = files_of(outside), files_of(theirs.parent)[theirs.name]
                    self.assertIsNone(health.own_file(root, place))
                    records = files_of(theirs.parent)
                    for turn in range(2):
                        if there:  # What it says is not gone by, but the folder's own record could be an older library's.
                            self.assertEqual(own_record(root), self.BLANK)
                            self.assertEqual(health.remembered_encodes(root), ({}, []))
                            self.assertFalse(health.save(root, health.load(root)))
                            self.assertFalse(health.save(root, self.BLANK), "nor one of before the moves had ids")
                            self.assertEqual(files_of(theirs.parent), records)
                        else:
                            self.assertIsNone(health.handoff(root))
                            self.assertTrue(health.save(root, {**health.load(root), "turn": turn}, health.remembered_encodes(root)[1]))
                            self.assertEqual(own_record(root)["turn"], turn)
                        health.settle(root, health.Handoff(theirs.with_name("no-such.json"), "cd" * 32))
                        records = files_of(theirs.parent)
                    self.assertEqual(files_of(outside), before)
                    self.assertEqual(files_of(theirs.parent)[theirs.name], staged)

    @unittest.skipIf(os.name == "nt", "a link to a file takes a privilege on Windows")
    def test_a_note_that_is_a_link_is_not_this_folder_s(self):
        with self.moved(self.NEW) as (root, _):
            outside = root.with_name("outside.json")
            (root / health.NOTES[0]).rename(outside)
            (root / health.NOTES[0]).symlink_to(outside)
            before = outside.read_bytes()
            self.assertEqual(own_record(root), self.BLANK)
            self.assertFalse(health.save(root, health.load(root)))
            health.settle(root, health.Handoff(root / "no-such.json", "cd" * 32))
            self.assertEqual(outside.read_bytes(), before)
            self.assertTrue((root / health.NOTES[0]).is_symlink())

    def test_the_note_is_no_change_to_the_sound(self):
        with self.moved(self.NEW) as (root, _):
            with_note = health.inputs(root / "audio", enhanced=True)
            (root / health.NOTES[0]).unlink()
            self.assertEqual(health.inputs(root / "audio", enhanced=True), with_note)


if __name__ == "__main__":
    unittest.main()
