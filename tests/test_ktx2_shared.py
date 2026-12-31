"""tools/ktx2.py: a texture the preparation already encoded is copied, not encoded again (invented PNGs, a
stand-in encoder)."""

import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
import struct
import subprocess
import sys
import threading
import unittest
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import ktx2


def png(seed, size=4):
    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))
    rows = b"".join(b"\0" + bytes([seed, 7, 9, 255]) * size for _ in range(size))
    return (ktx2.PNG_SIGNATURE + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def encoded(data):
    """A whole KTX2 of one level, by its header, that says which PNG it is of."""
    payload = hashlib.sha1(data).digest()
    return (ktx2.KTX2_IDENTIFIER + struct.pack("<9I", 0, 1, *ktx2.png_size(data), 0, 0, 1, 1, 0) + bytes(32)
            + struct.pack("<3Q", 104, len(payload), len(payload)) + payload)


class SharedCopies(unittest.TestCase):
    def run_encoder(self, folders, cache, make=encoded):
        """encode() over folders with a stand-in `ktx create` that writes a KTX2 made from its input's bytes;
        the PNG paths it was run on."""
        runs = []

        def fake_run(command, **_):
            source, target = Path(command[-2]), Path(command[-1])
            runs.append(source)
            target.write_bytes(make(source.read_bytes()))
            return subprocess.CompletedProcess(command, 0, "", "")

        encoder = ktx2.Encoder("ktx", "v4.4.2")
        environment = {"BFE_KTX2_CACHE": str(cache)} if cache else {}
        with patch.dict(os.environ, environment), patch.object(ktx2, "find_encoder", return_value=(encoder, None)), \
                patch.object(ktx2.subprocess, "run", fake_run):
            ktx2.encode(folders, jobs=2, log=lambda line: None)
        return runs

    def test_each_texture_is_encoded_once_and_the_copies_match(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            folders = []
            for pack in ("alpha", "beta", "gamma"):
                folder = root / pack / "textures"
                folder.mkdir(parents=True)
                (folder / "shared.png").write_bytes(png(1))
                (folder / f"{pack}.png").write_bytes(png(len(pack)))
                folders.append(folder)
            plain = root / "plain" / "textures"
            plain.mkdir(parents=True)
            (plain / "shared.png").write_bytes(png(1))

            runs = self.run_encoder(folders, root / ".locks" / "ktx2")
            # The shared texture once, each own texture once (alpha and gamma have the same bytes: one).
            self.assertEqual(sorted(path.name for path in runs), ["alpha.png", "beta.png", "shared.png"])
            self.assertEqual(self.run_encoder([plain], None), [plain / "shared.png"])
            expected = (plain / "shared.ktx2").read_bytes()
            for folder in folders:
                self.assertEqual((folder / "shared.ktx2").read_bytes(), expected)
                manifest = json.loads((folder / "ktx2.json").read_text())
                self.assertEqual(manifest["files"]["shared.png"]["bytes"], len(expected))
                self.assertEqual(list(folder.glob(".*.tmp")), [])
            self.assertEqual(list((root / ".locks" / "ktx2").glob(".*.tmp")), [])

    def test_a_broken_copy_is_encoded_again(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache = root / ".locks" / "ktx2"
            folder = root / "pack" / "textures"
            folder.mkdir(parents=True)
            (folder / "lone.png").write_bytes(png(3))
            encoder = ktx2.Encoder("ktx", "v4.4.2")
            cache.mkdir(parents=True)
            shared = cache / ktx2.shared_name(encoder, hashlib.sha1(png(3)).hexdigest())
            whole = encoded(png(3))
            for broken in (b"cut", ktx2.KTX2_IDENTIFIER + b"!", whole[:-1], encoded(png(3, size=8))):
                with self.subTest(size=len(broken)):
                    shared.write_bytes(broken)
                    (folder / "lone.ktx2").unlink(missing_ok=True)
                    self.assertEqual(self.run_encoder([folder], cache), [folder / "lone.png"])
                    self.assertEqual((folder / "lone.ktx2").read_bytes(), whole)
                    self.assertEqual(shared.read_bytes(), whole, "and the shared copy is put right")

    def test_an_encoder_that_writes_no_whole_file_leaves_the_png(self):
        with TemporaryDirectory() as tmp:
            cache = Path(tmp) / "cache"
            folder = Path(tmp) / "pack" / "textures"
            folder.mkdir(parents=True)
            (folder / "lone.png").write_bytes(png(3))
            for broken in (b"", ktx2.KTX2_IDENTIFIER + b"!", encoded(png(3))[:-1]):
                self.run_encoder([folder], cache, lambda data: broken)
                manifest = json.loads((folder / "ktx2.json").read_text())
                self.assertEqual((manifest["files"], list(manifest["skipped"])), ({}, ["lone.png"]))
                self.assertEqual(sorted(p.name for p in folder.iterdir()), ["ktx2.json", "lone.png"])
                self.assertEqual(list(cache.glob("*")), [])
            # And is tried again.
            self.assertEqual(self.run_encoder([folder], cache), [folder / "lone.png"])
            self.assertTrue((folder / "lone.ktx2").is_file())

    def test_a_reason_to_leave_a_texture_out_must_be_true_of_it(self):
        with TemporaryDirectory() as tmp:
            odd, even, other = (Path(tmp) / f"{name}.png" for name in ("odd", "even", "other"))
            odd.write_bytes(png(1, size=6))
            even.write_bytes(png(1, size=8))
            other.write_bytes(ktx2.PNG_SIGNATURE)
            true = {odd: "6x6: both sides", other: "not a PNG"}
            for path in (odd, even, other):
                self.assertTrue(ktx2.left_out(path, "encode failed: no memory"))
                for why in ("6x6: both sides", "8x8: both sides", "not a PNG", "6x6", "no time"):
                    self.assertEqual(ktx2.left_out(path, why), true.get(path) == why, (path.name, why))

    def test_a_settled_folder_is_not_read_again_and_a_changed_one_is(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp) / "pack" / "textures"
            folder.mkdir(parents=True)
            for seed in (1, 2):
                (folder / f"t{seed}.png").write_bytes(png(seed))
            (folder / "odd.png").write_bytes(png(5, size=3))
            self.run_encoder([folder], None)
            manifest = (folder / "ktx2.json").read_bytes()
            # Files written in one clock tick can share an mtime. The cache
            # deliberately rereads equal timestamps. Model settled inputs here.
            stamp = (folder / "ktx2.json").stat().st_mtime_ns - 2_000_000_000
            for source in folder.glob("*.png"):
                os.utime(source, ns=(stamp, stamp))
            encoder = ktx2.Encoder("ktx", "v4.4.2")
            with patch.object(Path, "read_bytes", side_effect=AssertionError("read")):
                again = ktx2.survey(folder, encoder, False)
            self.assertEqual((again.unchanged, again.jobs, sorted(again.skipped)), (2, [], ["odd.png"]))
            ktx2.finish(again, encoder, lambda line: None)
            self.assertEqual((folder / "ktx2.json").read_bytes(), manifest)
            # A PNG written after the manifest: the folder is read, and only that PNG encoded again.
            (folder / "t2.png").write_bytes(png(9))
            stamp = (folder / "ktx2.json").stat().st_mtime_ns
            os.utime(folder / "t2.png", ns=(stamp + 1, stamp + 1))
            self.assertEqual(self.run_encoder([folder], None), [folder / "t2.png"])

    def test_folders_are_surveyed_side_by_side_and_end_in_the_order_they_were_given(self):
        with TemporaryDirectory() as tmp:
            folders = [Path(tmp) / pack / "textures" for pack in ("gamma", "alpha", "beta")]
            for number, folder in enumerate(folders):
                folder.mkdir(parents=True)
                (folder / "own.png").write_bytes(png(number))
            self.run_encoder(folders, None)
            before = [(folder / "ktx2.json").read_bytes() for folder in folders]
            real, started, ended = ktx2.survey, threading.Barrier(2), []
            last = threading.Event()

            def survey(path, *options):
                if path in folders[:2]:
                    started.wait(10)
                if path == folders[0]:
                    self.assertTrue(last.wait(10), "the first folder does not hold up the others")
                found = real(path, *options)
                if path == folders[2]:
                    last.set()
                return found
            encoder = ktx2.Encoder("ktx", "v4.4.2")
            with patch.object(ktx2, "find_encoder", return_value=(encoder, None)), patch.object(ktx2, "survey", survey):
                ktx2.encode(folders, jobs=2, log=lambda line: None, finished=ended.append)
            self.assertEqual(ended, folders)
            self.assertEqual([(folder / "ktx2.json").read_bytes() for folder in folders], before)

    def test_the_core_steps_leave_their_textures_to_the_textures_step(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp) / "pack" / "textures"
            folder.mkdir(parents=True)
            (folder / "t.png").write_bytes(png(4))
            lines = []
            with patch.dict(os.environ, {"BFE_TEXTURES_LATER": "1"}), \
                    patch.object(ktx2, "encode", side_effect=AssertionError("encoded")):
                self.assertIsNone(ktx2.encode_optional([folder], log=lines.append))
            self.assertEqual(lines, ["ktx2: left for the textures step"])
            self.assertEqual(list(folder.iterdir()), [folder / "t.png"])
            # The textures step itself (ktx2.py run alone) encodes them.
            with patch.dict(os.environ, {"BFE_TEXTURES_LATER": "1"}):
                self.assertEqual(self.run_encoder([folder], None), [folder / "t.png"])

    def test_other_settings_never_share_a_copy(self):
        first, second = ktx2.Encoder("ktx", "v4.4.2"), ktx2.Encoder("ktx", "v4.5.0")
        self.assertNotEqual(ktx2.shared_name(first, "ab"), ktx2.shared_name(second, "ab"))


class StaleTemporaries(unittest.TestCase):
    def test_a_temporary_of_an_ended_run_is_stale_and_one_of_a_running_one_is_not(self):
        """On Windows os.kill(pid, 0) never said a run had ended, so an interrupted encode's temporary stayed
        forever; the check now asks the system whether the process is running, on every platform."""
        ended = subprocess.Popen([sys.executable, "-c", "pass"])
        ended.wait()
        self.assertTrue(ktx2.running(os.getpid()))
        self.assertFalse(ktx2.running(ended.pid))
        self.assertFalse(ktx2.stale(Path(f".rock.ktx2.{os.getpid()}.tmp")))
        self.assertTrue(ktx2.stale(Path(f".rock.ktx2.{ended.pid}.tmp")))
        self.assertFalse(ktx2.stale(Path("rock.ktx2")))


if __name__ == "__main__":
    unittest.main()
