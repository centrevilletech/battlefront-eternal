"""The 2005 preparation's textures step (tools/zero_textures2.py): invented PNGs and a stand-in encoder over whole
preparations of two made-up maps."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest import mock
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import ktx2
import prepare_server
import test_scripts2 as harness
from test_ktx2_shared import encoded
from test_scripts2 import archive, body, put_file, script, ucfb
import zero_outputs2 as products
import zero_textures2 as textures


def png(shade, size=4):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes([shade, 2, 3, 255]) * size) * size
    return (ktx2.PNG_SIGNATURE + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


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
        self.refused = set()
        self.shared = None

    def ktx(self, command, **_):
        source, target = Path(command[-2]), Path(command[-1])
        if self.stop_after == len(self.encodes):
            raise harness.Stop()
        self.encodes.append(source.name)
        if source.name in self.refused:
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
            os.environ["BFE_KTX2_CACHE"] = str(self.shared or "")
            return super().prepare(self.game, self.root, **options)[0]

    def receipt(self):
        return json.loads((self.root / ".prepare-swbf2.json").read_bytes())

    def names(self, folder):
        path = self.root / folder
        return sorted(p.name for p in path.iterdir()) if path.is_dir() else []

    def backups(self):
        """The files kept out of the library, by their name in it."""
        found = {}
        for path in (self.root / ".locks").glob("retired-*/**/*.bak"):
            found.setdefault("/".join(path.relative_to(self.root / ".locks").parts[1:])[:-4], []).append(path.read_bytes())
        return found

    def forget(self, *keys):
        """Have these steps run again."""
        saved = self.receipt()
        saved["done"] = [key for key in saved["done"] if key not in keys]
        (self.root / ".prepare-swbf2.json").write_text(json.dumps(saved))

    def check_whole(self, *loose):
        """The library is complete, each copy is of its PNG as it is now, and the receipt lists all of it but the
        copies that are not the encoder's (loose)."""
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        self.assertEqual((receipt["failed"], receipt["skipped"]), ([], []))
        self.assertNotIn(textures.STEP, receipt["plan"], "older builds refuse a planned step they do not know")
        self.assertEqual({k: sorted(v) for k, v in receipt["outputs"].items() if v},
                         {k: [row for row in v if row[0] not in loose] for k, v in products.inventory(self.root).items()})
        for path in self.root.rglob("*.ktx2"):
            if path.relative_to(self.root).as_posix() not in loose:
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
        self.refused = {"silk.png"}
        self.prepare()
        self.check_whole()
        self.assertEqual(self.names(self.WEAVE), ["ktx2.json", "silk.png", "wool.ktx2", "wool.png"])
        self.refused = set()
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

    def test_a_core_step_that_makes_a_left_out_texture_one_to_encode_has_it_encoded(self):
        for case, change in {"one to encode": png(9, 4), "still left out": png(8, 6), "gone": None}.items():
            with self.subTest(case):
                self.root = self.game / case
                self.private_files["map:loom"] = {"textures/moss.png": png(1), "textures/odd.png": png(9, 6)}
                self.prepare()
                self.assertIn("odd.png", json.loads((self.root / self.LOOM / "ktx2.json").read_bytes())["skipped"])
                self.private_files["map:loom"] = {"textures/moss.png": png(1), **({"textures/odd.png": change} if change else {})}
                self.forget("map:loom")
                self.prepare(defer=True)
                self.assertEqual(self.names(self.LOOM), ["moss.png", "odd.png"] if change else ["moss.png"])
                self.prepare()
                self.check_whole()
                self.assertEqual("odd.ktx2" in self.names(self.LOOM), change == png(9, 4))

    def test_a_list_or_copy_that_is_no_good_costs_no_core_step_and_is_never_lost(self):
        listed = f"{self.WEAVE}/ktx2.json"
        copy = f"{self.WEAVE}/silk.ktx2"

        def edited(**fields):
            def damage(folder):
                record = json.loads((folder / "ktx2.json").read_bytes())
                record["files"]["silk.png"].update(fields)
                (folder / "ktx2.json").write_text(json.dumps(record))
            return damage

        def left_out(skipped):
            def damage(folder):
                (folder / "ktx2.json").write_text(json.dumps({"version": 1, "files": {}, "skipped": skipped}))
            return damage

        def one_byte(folder):
            (folder / "silk.ktx2").write_bytes(b"x")
            edited(bytes=1)(folder)
        cases = {
            "a copy alone": (lambda folder: (folder / "ktx2.json").unlink(), set()),
            "a copy cut": (lambda folder: (folder / "silk.ktx2").write_bytes(b"cut"), {listed}),
            "a copy gone": (lambda folder: (folder / "silk.ktx2").unlink(), {listed}),
            "a copy of one byte": (one_byte, {listed}),
            "no list at all": (lambda folder: (folder / "ktx2.json").write_text("["), {listed}),
            "an empty list": (lambda folder: (folder / "ktx2.json").write_text("{}"), {listed}),
            "a copy elsewhere": (edited(ktx2="../units.ktx2", bytes=None), {listed}),
            "no source": (edited(sha1=None), {listed}),
            "another source": (edited(sha1="0" * 40 + "\n"), {listed}),
            "another size": (edited(width=8), {listed}),
            "a missing texture left out": (left_out({"missing.png": "6x6"}), {listed}),
            "textures left out for no reason": (left_out({"silk.png": "6x6: both sides", "wool.png": "not a PNG"}), {listed}),
            "a texture elsewhere left out": (left_out({"..\\textures\\silk.png": "encode failed: no"}), {listed}),
        }
        self.prepare()
        whole = self.root
        for name, (damage, moved) in cases.items():
            for encoder in (True, False):
                with self.subTest(name, encoder=encoder):
                    self.root = self.game / f"{name}-{encoder}"
                    shutil.copytree(whole, self.root)
                    damage(self.root / self.WEAVE)
                    before = {path: (self.root / path).read_bytes() for path in moved}
                    left = [f"{self.WEAVE}/{file}" for file in self.names(self.WEAVE) if file.endswith(".ktx2")]
                    held = (self.root / copy).read_bytes() if copy in left else None
                    self.encoder = encoder
                    self.assertEqual(self.prepare(), [], "no core step for a copy")
                    kept = self.backups()
                    self.assertEqual({path: kept[path][0] for path in moved}, before)
                    if encoder:
                        self.check_whole()
                        if held not in (None, encoded(png(2))):
                            self.assertEqual(kept[copy], [held])
                    else:
                        # The game loads a folder's PNGs when no list sends it elsewhere.
                        self.assertNotIn("ktx2.json", self.names(self.WEAVE))
                        self.check_whole(*left)
                        self.assertEqual(held, (self.root / copy).read_bytes() if held else None)

    def test_a_file_of_somebody_else_at_a_copys_place_is_never_deleted(self):
        mine = f"{self.WEAVE}/silk.ktx2"
        for case in ("no encoder", "play now", "encoded", "core again", "core again, new texture"):
            with self.subTest(case):
                self.root = self.game / case
                self.private_files["side:weave"] = {"textures/silk.png": png(2), "textures/wool.png": png(3)}
                self.encoder = case != "no encoder"
                self.prepare(defer=True)
                put_file(self.root, mine, b"mine")
                put_file(self.root, f"{self.WEAVE}/ktx2.json", b"my notes")
                self.assertFalse(prepare_server.current(self.root), "as the client reads it")
                if case.startswith("core again"):
                    self.forget("side:weave")
                    if case.endswith("texture"):
                        self.private_files["side:weave"]["textures/silk.png"] = png(7)
                # Once more after it: a file the preparation passed over has not become its own.
                for _ in range(2):
                    self.prepare(defer=case != "encoded")
                kept = self.backups()
                self.assertEqual(kept[f"{self.WEAVE}/ktx2.json"], [b"my notes"])
                if case in ("no encoder", "play now"):
                    self.assertEqual((self.root / mine).read_bytes(), b"mine")
                    self.check_whole(mine)
                else:
                    self.assertEqual(kept[mine], [b"mine"])
                    self.check_whole()

    def test_an_unlisted_list_of_other_textures_is_not_taken_for_the_encoders(self):
        self.prepare()
        folder = self.root / self.WEAVE
        copies = {name: (folder / name).read_bytes() for name in ("silk.ktx2", "wool.ktx2", "ktx2.json")}
        self.root = self.game / "other"
        self.private_files["side:weave"] = {"textures/silk.png": png(7), "textures/wool.png": png(3)}
        self.prepare(defer=True)
        for name, data in copies.items():
            put_file(self.root, f"{self.WEAVE}/{name}", data)
        self.assertFalse(prepare_server.current(self.root))
        self.prepare(keep=True)
        self.check_whole()

    def test_a_retry_of_a_listed_folder_that_stops_leaves_a_library_that_plays(self):
        published = products.publish_shared
        for stop in ("before", "between", "after"):
            with self.subTest(stop):
                self.root = self.game / stop
                self.refused = {"silk.png"}
                self.prepare()
                self.assertIn(f"{self.WEAVE}/ktx2.json", [row[0] for row in self.receipt()["outputs"]["side:weave"]])
                self.refused = set()

                def stopped(root, work, rows, **options):
                    if not any(row[0].startswith(self.WEAVE) for row in rows):
                        return published(root, work, rows, **options)
                    self.check_receipt_is_of_the_files()
                    if stop != "before":
                        published(root, work, rows[:1] if stop == "between" else rows, **options)
                    raise harness.Stop()
                with mock.patch.object(products, "publish_shared", stopped):
                    self.prepare(keep=True, stop=("textures", None))
                self.check_receipt_is_of_the_files()
                self.assertEqual(self.prepare(keep=True), [])
                self.check_whole()
                self.assertIn("silk.ktx2", self.names(self.WEAVE))
                self.assertEqual(self.backups(), {}, "the encoder's own copies are made again, not kept")

    def check_receipt_is_of_the_files(self):
        """What a stop leaves here still opens: complete, and every file it lists is there at its size."""
        receipt = self.receipt()
        self.assertTrue(receipt["complete"])
        for rows in receipt["outputs"].values():
            for path, size, *_ in rows:
                self.assertEqual((self.root / path).stat().st_size, size, path)
        self.assertTrue(prepare_server.current(self.root))

    def test_a_retry_that_fails_lists_what_it_did_not_come_to(self):
        self.refused = {"silk.png"}
        self.prepare()
        before = {**self.receipt()["outputs"], textures.STEP: None}
        with mock.patch.object(ktx2, "encode", side_effect=OSError("disk")):
            self.prepare(keep=True)
        self.assertEqual({**self.receipt()["outputs"], textures.STEP: None}, before)
        self.check_whole()

    def test_finished_folders_are_saved_while_others_are_encoded(self):
        self.prepare(defer=True)
        self.stop_after = 1
        with mock.patch.object(textures, "SAVE_EVERY", -1):
            self.prepare(keep=True, stop=("textures", None))
        listed = [row[0] for rows in self.receipt()["outputs"].values() for row in rows]
        self.assertEqual(len([path for path in listed if path.endswith("ktx2.json")]), 1)
        self.check_receipt_is_of_the_files()

    def test_a_cut_shared_copy_is_never_installed(self):
        self.shared = self.game / "shared"
        self.shared.mkdir()
        encoder = ktx2.Encoder("ktx", "v4.4.2")
        for data in (png(1), png(2)):
            (self.shared / ktx2.shared_name(encoder, hashlib.sha1(data).hexdigest())).write_bytes(ktx2.KTX2_IDENTIFIER + b"!")
        self.prepare(defer=True)
        # A stop after the first folder: what it left must prove itself without a row.
        self.stop_after = 1
        self.prepare(keep=True, stop=("textures", None))
        self.check_receipt_is_of_the_files()
        self.stop_after = None
        self.prepare(keep=True)
        self.check_whole()
        self.assertEqual(self.backups(), {})

    def test_a_save_beside_a_step_that_ends_never_lists_a_step_that_is_not_done(self):
        """The textures step saves the receipt from a thread of its own. It is given every chance to between the
        two halves of another step's end."""
        self.prepare(defer=True)
        seen = []
        real = products.Receipt.mark

        def mark(state, key):
            if key == "pieces:weave":
                saving = threading.Thread(target=state.save)
                saving.start()
                saving.join(0.5)
                receipt = self.receipt()
                seen.append(receipt["complete"])
                self.assertLessEqual(set(receipt["outputs"]) - set(receipt["plan"]) - {"*"}, set(receipt["done"]))
                self.assertTrue(prepare_server.current(self.root))
                real(state, key)
                self.addCleanup(saving.join)
            else:
                real(state, key)
        with mock.patch.object(products.Receipt, "mark", mark):
            self.prepare(keep=True)
        self.assertEqual(seen, [True])
        self.check_whole()

    def test_the_working_folder_is_linked_several_files_at_once(self):
        self.prepare(defer=True)
        outputs = products.inventory(self.root)
        real, together, linked = textures.link_or_copy, threading.Barrier(2), []

        def link(source, target):
            together.wait(10)
            real(source, target)

        def encode(folders, **_):
            linked.extend(path for folder in folders for path in sorted(folder.iterdir()))
            work = folders[0].parents[2]
            for path in linked:
                self.assertEqual(path.read_bytes(), (self.root / path.relative_to(work)).read_bytes())
            return {}

        def write(link):
            with mock.patch.object(textures, "link_or_copy", link), mock.patch.object(ktx2, "encode", encode):
                return textures.write(self.root, outputs, 2, threading.Lock(), self.fail)
        before = products.inventory(self.root)
        self.assertTrue(write(link))
        self.assertCountEqual([path.name for path in linked], ["moss.png", "odd.png", "silk.png", "wool.png"])
        # One that fails stops the step, and leaves the library and no working folder.
        with self.assertRaisesRegex(OSError, "full"):
            write(mock.Mock(side_effect=[None, OSError("full"), None, None]))
        self.assertEqual((outputs, products.inventory(self.root)), (before, before))
        self.assertEqual(list((self.root / ".locks").glob("products-*")), [])

    def test_no_second_tree_of_png_files_on_a_disk_without_links(self):
        self.prepare(defer=True)
        copied = []
        real = shutil.copyfile

        def copy(source, target, *args, **options):
            copied.append(Path(source).suffix)
            return real(source, target, *args, **options)

        with mock.patch.object(os, "link", side_effect=OSError("no links")), mock.patch.object(shutil, "copyfile", copy):
            self.prepare(keep=True)
            self.check_whole()
            self.assertCountEqual(self.encodes, ["moss.png", "silk.png", "wool.png"])
            self.assertNotIn(".png", copied)

    def test_the_encoder_is_not_looked_for_where_no_texture_is_encoded(self):
        with mock.patch.object(textures, "available", side_effect=AssertionError("looked for")):
            self.prepare(defer=True)
        self.check_whole()

    def test_a_file_that_is_no_copy_of_a_texture_still_runs_its_step_again(self):
        self.prepare()
        put_file(self.root, f"{self.WEAVE}/own.ktx2", b"mine")
        self.assertIn("side:weave", self.prepare(expect=1))
        self.assertEqual((self.root / self.WEAVE / "own.ktx2").read_bytes(), b"mine")


if __name__ == "__main__":
    unittest.main()
