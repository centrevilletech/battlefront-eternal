"""The 2005 preparation's textures step (tools/zero_textures2.py): invented PNGs and a stand-in encoder over whole
preparations of two made-up maps."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import ktx2
import prepare_server
import test_scripts2 as harness
from test_scripts2 import archive, body, put_file, script, ucfb
import zero_outputs2 as products
import zero_textures2 as textures


def png(shade, size=4):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes([shade, 2, 3, 255]) * size) * size
    return (ktx2.PNG_SIGNATURE + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def encoded(data):
    return ktx2.KTX2_IDENTIFIER + hashlib.sha1(data).digest()


class TexturesStepTests(harness.TwoMapPreparation):
    LOOM = "maps/loom/textures"
    WEAVE = "sides/weave/textures"

    def manifest(self, map_id, script=None):
        manifest = super().manifest(map_id, script)
        manifest["calls"].append({"name": "ReadDataFile", "args": ["SIDE\\weave.lvl", "weave_inf_soldier"]})
        return manifest

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.game = Path(directory.name)
        put_file(self.game, "mission.lvl", ucfb(script("loomc_spin", body("loom")), script("spoolc_spin", body("loom")), archive()))
        put_file(self.game, "side/weave.lvl", b"")
        self.root = self.game / "content"
        self.private_files = {"map:loom": {"textures/moss.png": png(1), "textures/odd.png": png(9, 6)},
                              "side:weave": {"textures/silk.png": png(2), "textures/wool.png": png(3)}}
        self.encodes = []
        self.encoder = True
        self.stop_after = None
        self.fail = set()

    def ktx(self, command, **_):
        source, target = Path(command[-2]), Path(command[-1])
        if self.stop_after == len(self.encodes):
            raise harness.Stop()
        self.encodes.append(source.name)
        if source.name in self.fail:
            return SimpleNamespace(returncode=1, stderr="no", stdout="")
        target.write_bytes(encoded(source.read_bytes()))
        return SimpleNamespace(returncode=0, stderr="", stdout="")

    def prepare(self, *, defer=False, keep=False, **options):
        self.encodes.clear()
        environment = {"BFE_DEFER_EXTRAS": "1" if defer else "0", "BFE_KEEP_COMPLETE": "1" if keep else "0"}
        found = (ktx2.Encoder("ktx", "v4.4.2"), None) if self.encoder else (None, "there is none")
        real = subprocess.run

        def run(command, *args, **kwargs):
            return self.ktx(command) if command[0] == "ktx" else real(command, *args, **kwargs)
        with (mock.patch.dict(os.environ, environment), mock.patch.object(ktx2, "find_encoder", return_value=found),
              mock.patch.object(ktx2.subprocess, "run", run)):
            os.environ.pop("BFE_KTX2_CACHE", None)
            return super().prepare(self.game, self.root, **options)[0]

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def names(self, folder):
        path = self.root / folder
        return sorted(p.name for p in path.iterdir()) if path.is_dir() else []

    def check_whole(self):
        """The library is complete, each copy is of its PNG as it is now, and the receipt lists all of it."""
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertEqual((receipt["failed"], receipt["skipped"]), ([], []))
        self.assertNotIn(textures.STEP, receipt["plan"], "older builds refuse a planned step they do not know")
        self.assertEqual({k: sorted(v) for k, v in receipt["outputs"].items() if v}, products.inventory(self.root))
        for path in self.root.rglob("*.ktx2"):
            self.assertEqual(path.read_bytes(), encoded(path.with_suffix(".png").read_bytes()))
        self.assertTrue(prepare_server.current(self.root))
        self.assertEqual([p.name for p in (self.root / ".locks").iterdir() if p.name.startswith("products-")], [])

    def test_a_whole_run_encodes_after_the_core_and_lists_the_copies_with_the_step_that_wrote_the_pngs(self):
        self.prepare()
        self.check_whole()
        self.assertCountEqual(self.encodes, ["moss.png", "silk.png", "wool.png"])
        self.assertEqual(self.names(self.LOOM), ["ktx2.json", "moss.ktx2", "moss.png", "odd.png"])
        receipt = self.receipt()
        self.assertIn(textures.STEP, receipt["done"])
        self.assertEqual(receipt["outputs"][textures.STEP], [])
        self.assertIn(f"{self.WEAVE}/silk.ktx2", [row[0] for row in receipt["outputs"]["side:weave"]])
        self.assertIn(f"{self.LOOM}/ktx2.json", [row[0] for row in receipt["outputs"]["map:loom"]])
        self.assertEqual((self.prepare(), self.encodes), ([], []), "nothing is left to do")

    def test_play_now_leaves_the_copies_and_the_menus_run_adds_them_with_no_core_step(self):
        self.prepare(defer=True)
        self.assertEqual(self.encodes, [])
        self.check_whole()  # Playable from the PNGs.
        self.assertEqual(self.names(self.WEAVE), ["silk.png", "wool.png"])
        plan = self.receipt()["plan"]
        self.assertEqual(self.prepare(keep=True), ["pieces:weave"])
        self.assertCountEqual(self.encodes, ["moss.png", "silk.png", "wool.png"])
        self.check_whole()
        self.assertEqual([key for key in self.receipt()["plan"] if not key.startswith("audio:")],
                         [key for key in plan if not key.startswith("audio:")])

    def test_a_stopped_step_goes_on_where_it_was(self):
        self.prepare(defer=True)
        self.stop_after = 1
        # The folders go in order: the first is whole and installed before the second starts.
        self.prepare(keep=True, stop=("textures", None))
        saved = self.receipt()
        self.assertTrue(saved["complete"], "the game still opens")
        whole = [folder for folder in (self.LOOM, self.WEAVE) if "ktx2.json" in self.names(folder)]
        self.assertEqual(len(whole), 1)
        listed = {row[0] for rows in saved["outputs"].values() for row in rows}
        self.assertNotIn(f"{whole[0]}/ktx2.json", listed, "the case this is about: installed, not yet listed")
        self.assertTrue(prepare_server.current(self.root))
        prepare_server.check_standalone(self.root, {"swbf2": self.game})
        self.stop_after = None
        self.assertEqual(self.prepare(keep=True), [])
        self.assertNotIn("moss.png" if whole[0] == self.LOOM else "silk.png", self.encodes)
        self.check_whole()

    def test_a_library_whose_core_encoded_its_own_textures_is_kept_as_it_is(self):
        for encoder in (True, False):
            with self.subTest(encoder=encoder):
                self.root = self.game / f"earlier-{encoder}"
                self.encoder = True
                self.prepare()
                # As earlier tools recorded it: the copies in the core steps' lists and no textures step.
                saved = self.receipt()
                saved["done"].remove(textures.STEP)
                del saved["outputs"][textures.STEP]
                (self.root / ".prepare-swbf2.json").write_text(json.dumps(saved))
                before = {p: p.stat().st_mtime_ns for p in self.root.rglob("*") if p.is_file() and p.parent.name == "textures"}
                self.encoder = encoder
                self.assertEqual((self.prepare(), self.encodes), ([], []))
                self.check_whole()
                self.assertEqual({p: p.stat().st_mtime_ns for p in before}, before)

    def test_without_an_encoder_the_library_is_complete_and_gains_the_copies_when_there_is_one(self):
        self.encoder = False
        self.prepare()
        self.assertEqual(self.plans[0][textures.STEP], "unavailable")
        self.check_whole()
        self.assertEqual(self.names(self.LOOM), ["moss.png", "odd.png"])
        self.encoder = True
        self.assertEqual(self.prepare(), [])
        self.assertIn("moss.ktx2", self.names(self.LOOM))
        self.check_whole()

    def test_a_texture_the_encoder_refuses_stays_a_png_and_is_tried_again(self):
        self.fail = {"silk.png"}
        self.prepare()
        self.check_whole()
        self.assertEqual(self.names(self.WEAVE), ["ktx2.json", "silk.png", "wool.ktx2", "wool.png"])
        self.fail = set()
        self.assertEqual(self.prepare(), [])
        self.assertEqual(self.encodes, ["silk.png"])
        self.check_whole()

    def test_a_core_step_that_runs_again_keeps_the_copies_of_unchanged_textures_only(self):
        self.prepare()
        for key, name in (("map:loom", self.LOOM), ("side:weave", self.WEAVE)):
            saved = self.receipt()
            saved["done"].remove(key)
            (self.root / ".prepare-swbf2.json").write_text(json.dumps(saved))
        self.private_files["side:weave"] = {"textures/silk.png": png(7), "textures/wool.png": png(3)}
        # Between the core and the textures step the game must never draw an old copy of a new texture.
        self.assertIn("side:weave", self.prepare(defer=True))
        self.assertEqual(self.names(self.WEAVE), ["silk.png", "wool.png"])
        self.assertEqual(self.names(self.LOOM), ["ktx2.json", "moss.ktx2", "moss.png", "odd.png"])
        self.check_whole()
        self.assertEqual([p.name for p in (self.root / ".locks").rglob("*.bak")], ["silk.png.bak"], "copies are made again, not kept")
        self.prepare()
        self.assertCountEqual(self.encodes, ["silk.png", "wool.png"])
        self.check_whole()

    def test_copies_a_stop_or_damage_left_unusable_go_before_the_core_is_judged(self):
        def orphan(folder): put_file(folder, "silk.ktx2", b"half installed"); (folder / "ktx2.json").unlink()
        def cut(folder): (folder / "silk.ktx2").write_bytes(b"cut")
        def gone(folder): (folder / "silk.ktx2").unlink()
        def garbled(folder): (folder / "ktx2.json").write_text("[")
        def elsewhere(folder):
            record = json.loads((folder / "ktx2.json").read_bytes())
            record["files"]["silk.png"].update(ktx2="../units.ktx2", bytes=None)
            (folder / "ktx2.json").write_text(json.dumps(record))
        for damage in (orphan, cut, gone, garbled, elsewhere):
            for encoder in (True, False):
                with self.subTest(damage=damage.__name__, encoder=encoder):
                    self.root = self.game / f"{damage.__name__}-{encoder}"
                    self.encoder = True
                    self.prepare()
                    damage(self.root / self.WEAVE)
                    self.encoder = encoder
                    self.assertEqual(self.prepare(), [], "no core step for a copy")
                    names = self.names(self.WEAVE)
                    if encoder:
                        self.assertIn("silk.ktx2", names)
                    else:
                        # The game loads a folder's PNGs only when no list sends it elsewhere.
                        self.assertNotIn("ktx2.json", names)
                    self.check_whole()

    def test_a_file_that_is_no_copy_of_a_texture_still_runs_its_step_again(self):
        self.prepare()
        put_file(self.root, f"{self.WEAVE}/own.ktx2", b"mine")
        self.assertIn("side:weave", self.prepare(expect=1))
        self.assertEqual((self.root / self.WEAVE / "own.ktx2").read_bytes(), b"mine")


if __name__ == "__main__":
    unittest.main()
