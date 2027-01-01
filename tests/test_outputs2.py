"""Inventory checks use paths found in the tree and preserve unexpected files."""
import os
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_outputs2 as products


class PublicationTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "library"
        self.work = Path(temporary.name) / "work"
        self.key = "side:weave"
        self.item = "sides/weave/actors/old.bin"
        for base in self.root, self.work:
            self.put(base, "sides/weave/units.json", b"{}")
        self.put(self.root, self.item, b"actor")
        self.old = products.inventory(self.root)[self.key]

    @staticmethod
    def put(base, rel, data):
        path = base / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def publish(self, recorded):
        return products.publish(self.root, self.work, self.key, products.inventory(self.work)[self.key],
                                products.inventory(self.root).get(self.key, []), recorded)

    def test_an_earlier_size_only_product_is_kept_even_after_workspace_cleanup(self):
        # A same-length edit is indistinguishable from the original. Never throw it away.
        self.put(self.root, self.item, b"other")
        self.put(self.work, "sides/weave/textures/new.ktx2", b"new")
        expected = products.inventory(self.work)
        self.assertEqual(self.publish(self.old), expected[self.key])
        products.clear_workspaces(self.root)
        self.assertEqual(products.inventory(self.root), expected)
        backup, = (self.root / ".locks").glob("retired-*")
        self.assertEqual((backup / (self.item + ".bak")).read_bytes(), b"other")

    def test_only_an_unambiguous_matching_record_can_retire_a_file(self):
        path = self.root / self.item
        target = "sides/weave/textures/new.ktx2"
        self.put(self.work, target, b"new")
        for recorded in (None, [], [[self.item, 4]], [[self.item, True]], [[self.item, 5, "0" * 64]],
                         [[self.item, 4], [self.item, 5]], [[self.item.upper(), 5], [self.item, 5]],
                         [["sides/another/actors/old.bin", 5]], [["../old.bin", 5]]):
            with self.subTest(recorded=recorded), self.assertRaisesRegex(products.OutputConflict, "old.bin"):
                self.publish(recorded)
            self.assertEqual(path.read_bytes(), b"actor")
            self.assertFalse((self.root / target).exists())
        path.write_bytes(b"edited")
        with self.assertRaises(products.OutputConflict):
            self.publish(self.old)
        self.assertEqual(path.read_bytes(), b"edited")

    def test_reinstall_without_a_receipt_keeps_every_different_version(self):
        for data in (b"actor", b"other", b"latest", b"latest"):
            self.put(self.work, self.item, data)
            self.assertEqual(self.publish(None), products.inventory(self.root)[self.key])
            self.assertEqual((self.root / self.item).read_bytes(), data)
        self.assertCountEqual([p.read_bytes() for p in (self.root / ".locks").rglob("*.bak")], [b"actor", b"other"])

    def test_repair_keeps_changed_bytes_even_when_the_name_and_size_are_current(self):
        self.put(self.root, self.item, b"other")
        self.put(self.work, self.item, b"actor")
        self.publish(self.old)
        self.assertEqual((self.root / self.item).read_bytes(), b"actor")
        backup, = (self.root / ".locks").glob("retired-*")
        self.assertEqual((backup / (self.item + ".bak")).read_bytes(), b"other")

    def test_a_stop_between_moves_can_resume_with_the_original_inventory(self):
        self.put(self.root, "sides/weave/textures/old.ktx2", b"silk")
        previous = products.inventory(self.root)[self.key]
        move = products.replace

        def stop_after_first_move(path, target):
            move(path, target)
            raise InterruptedError()

        with mock.patch.object(products, "replace", side_effect=stop_after_first_move):
            with self.assertRaises(InterruptedError):
                self.publish(previous)
        products.clear_workspaces(self.root)
        self.publish(previous)
        self.assertEqual(products.inventory(self.root)[self.key], [["sides/weave/units.json", 2]])
        self.assertCountEqual([p.read_bytes() for p in (self.root / ".locks").rglob("*.bak")], [b"actor", b"silk"])

    def test_a_case_only_change_never_removes_the_replacement(self):
        new = "sides/weave/Actors/Old.bin"
        self.put(self.work, new, b"new actor")
        (self.root / self.item).parent.joinpath("empty").mkdir()
        self.put(self.root, "sides/weave/actors/.DS_Store", b"settings")
        expected = products.inventory(self.work)
        self.assertEqual(self.publish(self.old), expected[self.key])
        # Check the actual spelling too. On Windows both paths read the same file.
        self.assertEqual(products.inventory(self.root), expected)
        self.assertEqual((self.root / new).read_bytes(), b"new actor")
        self.assertTrue((self.root / new).parent.joinpath("empty").is_dir())
        self.assertEqual((self.root / new).parent.joinpath(".DS_Store").read_bytes(), b"settings")

    def test_a_stop_after_the_last_move_still_corrects_the_folder_spelling(self):
        self.put(self.work, "sides/weave/Actors/Old.bin", b"new actor")
        self.put(self.work, "sides/weave/units.json", b'{"new":true}')
        expected = products.inventory(self.work)
        with mock.patch.object(products, "_align_folders", side_effect=InterruptedError):
            with self.assertRaises(InterruptedError):
                self.publish(self.old)
        self.assertNotIn(self.key, products.inventory(self.root))
        self.assertEqual(self.publish(self.old), expected[self.key])
        self.assertEqual(products.inventory(self.root), expected)

    def test_a_folder_in_place_of_an_output_reports_the_folder_and_leaves_it_whole(self):
        target = "sides/weave/actors/new.bin"
        self.put(self.root, target + "/extra.txt", b"mine")
        self.put(self.work, target, b"new")
        with self.assertRaises(products.OutputConflict) as error:
            self.publish(self.old)
        self.assertEqual(error.exception.files, [target])
        self.assertEqual((self.root / (target + "/extra.txt")).read_bytes(), b"mine")
        self.assertEqual((self.root / self.item).read_bytes(), b"actor")

    def test_shared_publication_reports_every_file_or_directory_in_the_way(self):
        self.put(self.root, "audio/streams", b"mine")
        (self.root / "audio/index.json").mkdir()
        self.put(self.work, "audio/streams/weft.bin", b"new")
        self.put(self.work, "audio/index.json", b"{}")
        with self.assertRaises(products.OutputConflict) as error:
            products.publish_shared(self.root, self.work, products.inventory(self.work)["*"])
        self.assertCountEqual(error.exception.files, ["audio/streams", "audio/index.json"])
        self.assertEqual((self.root / "audio/streams").read_bytes(), b"mine")
        self.assertTrue((self.root / "audio/index.json").is_dir())

    def test_a_different_case_variant_without_a_receipt_must_alias_the_new_file(self):
        new = "sides/weave/actors/Old.bin"
        self.put(self.work, new, b"other")
        if (self.root / new).exists():
            self.publish(None)
            self.assertEqual((self.root / new).read_bytes(), b"other")
            backup, = (self.root / ".locks").glob("retired-*")
            self.assertEqual((backup / (self.item + ".bak")).read_bytes(), b"actor")
        else:
            with self.assertRaises(products.OutputConflict):
                self.publish(None)
            self.assertEqual((self.root / self.item).read_bytes(), b"actor")

    def test_a_stopped_case_change_can_resume_only_when_both_spellings_name_the_same_file(self):
        new = "sides/weave/actors/Old.bin"
        self.put(self.work, new, b"actor")
        if (self.root / new).exists():
            expected = products.inventory(self.work)
            self.publish(None)
            self.assertEqual(products.inventory(self.root), expected)
        else:
            with self.assertRaises(products.OutputConflict):
                self.publish(None)
            self.assertEqual((self.root / self.item).read_bytes(), b"actor")

    def test_a_file_changed_or_added_during_extraction_is_left_alone(self):
        target = "sides/weave/textures/new.ktx2"
        self.put(self.work, target, b"new")
        written = products.inventory(self.work)[self.key]
        for name in (self.item, target):
            with self.subTest(name=name):
                self.put(self.root, name, b"player")
                with self.assertRaises(products.OutputConflict):
                    products.publish(self.root, self.work, self.key, written, self.old, self.old)
                self.assertEqual((self.root / name).read_bytes(), b"player")
                self.assertTrue((self.work / target).is_file())
                self.put(self.root, self.item, b"actor")


class InventoryTests(unittest.TestCase):
    def test_a_2004_destination_is_refused_without_opening_its_lock(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lock = root / ".prepare.lock"
            lock.touch()
            (root / ".prepare.json").write_text(json.dumps({
                "version": prepare.STATE_VERSION, "mapImportVersion": prepare.MAP_IMPORT_VERSION,
                "muzzleVersion": prepare.SIDE_EXPORT_VERSION, "commonVersion": prepare.COMMON_VERSION,
                "complete": True, "failed": [], "skipped": [],
            }))
            original = Path.open
            def open_file(path, *args, **kwargs):
                self.assertNotEqual(path, lock)
                return original(path, *args, **kwargs)
            with (mock.patch.dict(os.environ, BFE_FAMILY="swbf2"),
                  mock.patch.object(prepare, "PUBLIC", root), mock.patch.object(Path, "open", open_file),
                  mock.patch.object(prepare, "hold_lock", side_effect=AssertionError("opened the lock"))):
                for options in ([], ["--maintain-sound"]):
                    with self.subTest(options=options), mock.patch.object(sys, "argv", ["prepare.py", *options]):
                        self.assertEqual(prepare.main(), 2)

    def test_an_owned_tree_with_an_unreadable_product_reports_a_competing_writer(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".prepare-swbf2.json").write_text('{"family":"swbf2","swbf2Version":1}')
            maps = root / "maps"
            maps.mkdir()
            lock = root / ".prepare.lock"
            iterdir = Path.iterdir
            def list_dir(path):
                if path == maps:
                    raise PermissionError("cannot read maps")
                return iterdir(path)
            with (mock.patch.dict(os.environ, BFE_FAMILY="swbf2", BFE_PREPARE_LOCK=""),
                  mock.patch.object(sys, "argv", ["prepare.py"]), mock.patch.object(prepare, "PUBLIC", root),
                  mock.patch.object(Path, "iterdir", list_dir), mock.patch.object(prepare, "emit") as emit):
                self.assertEqual(prepare.main(), 2)
                self.assertFalse(lock.exists())
                with prepare.hold_lock(lock):
                    self.assertEqual(prepare.main(), 3)
                    self.assertEqual(emit.call_args.args, ("busy",))
                self.assertEqual(prepare.main(), 2)
                self.assertIn("cannot read maps", emit.call_args.kwargs["message"])
                # A visible foreign product still vetoes the lock after another folder failed.
                side = root / "sides" / "foreign"
                side.mkdir(parents=True)
                (side / "units.json").write_text('{"family":"swbf1"}')
                with mock.patch("builtins.open", wraps=open) as opened:
                    self.assertEqual(prepare.main(), 2)
                    self.assertFalse(any(call.args[0] == lock for call in opened.call_args_list))

    def test_sound_maintenance_rechecks_the_receipt_before_cleanup(self):
        import prepare
        import zero_sound_health as health
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "audio/enhanced").mkdir(parents=True)
            receipt = root / ".prepare-swbf2.json"
            receipt.write_text('{"family":"swbf2","swbf2Version":1}')
            take_lock = prepare.hold_lock
            def change_origin(path):
                locked = take_lock(path)
                receipt.write_text('{"family":"swbf1"}')
                return locked
            with (mock.patch.dict(os.environ, BFE_FAMILY="swbf2"),
                  mock.patch.object(sys, "argv", ["prepare.py", "--maintain-sound"]),
                  mock.patch.object(prepare, "PUBLIC", root), mock.patch.object(prepare, "hold_lock", change_origin),
                  mock.patch.object(health, "can_record", side_effect=AssertionError("wrote a cache probe")),
                  mock.patch.object(health, "clean_temporaries", side_effect=AssertionError("cleaned the folder"))):
                self.assertEqual(prepare.main(), 2)
                self.assertEqual(json.loads(receipt.read_bytes()), {"family": "swbf1"})

    def test_an_unlocked_input_cannot_initialize_a_marker_only_tree(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".bfe-family.json").write_text('{"family":"swbf2","format":1}')
            with (root / ".prepare.lock").open("a+b") as client:
                stat_fd = os.fstat
                def inherited(fd):
                    return stat_fd(client.fileno() if fd == 0 else fd)
                with (mock.patch.dict(os.environ, BFE_FAMILY="swbf2", BFE_PREPARE_LOCK="stdin"),
                      mock.patch.object(os, "fstat", inherited)):
                    with self.assertRaises(ValueError):
                        products.destination_origin(root, client_handover=prepare.client_holds_initial_lock)
                    if os.name == "nt":
                        import msvcrt
                        msvcrt.locking(client.fileno(), msvcrt.LK_NBLCK, 1)
                    else:
                        import fcntl
                        fcntl.flock(client, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    self.assertEqual(products.destination_origin(root, client_handover=prepare.client_holds_initial_lock),
                                     "empty")
    def test_common_publication_installs_and_receipts_each_first_person_product(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            live, work = root / "live", root / "scratch"
            live.mkdir()
            files = {
                "common/common.json": b"{}",
                "firstperson/manifest.json": json.dumps({"version": 2, "animsData": "anims.bin",
                    "textures": {}, "rigs": {"spindle": {"file": "rigs/spindle.json"}}}).encode(),
                "firstperson/anims.bin": b"acbd",
                "firstperson/rigs/spindle.json": b"{}",
                "firstperson/rigs/spindle.bin": b"xyz",
                "firstperson/rigs/spindle_index.bin": b"ijk",
                "common/shell/load2.json": b"{}",
                "common/hud/presentation.json": b"{}",
            }
            for name, contents in files.items():
                path = work / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(contents)
            rows = products.inventory(work)["common"]
            result = products.publish(live, work, "common", rows, [], None)
            self.assertEqual(result, rows)
            self.assertEqual(products.inventory(live)["common"], rows)
            self.assertTrue(products.first_person_complete(live, result))
            (live / "firstperson/rigs/spindle.bin").write_bytes(b"zyx")
            self.assertFalse(products.matches(result, products.inventory(live)["common"]))

    def test_a_reused_stream_is_read_from_its_2005_archive(self):
        import zero_sound
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / "weave"
            archive.write_bytes(b"woven")
            (root / "pond.bin").write_bytes(b"")
            (root / "pond.json").write_text('{"segments":{}}')
            stream = {"head": {"Name": zero_sound.fnv1a("pond")}, "data": (0,5), "items": []}
            with (mock.patch("zero_family.is_swbf2", return_value=True),
                  mock.patch.object(zero_sound, "sound_file", return_value=archive),
                  mock.patch.object(zero_sound, "archive_contents", return_value={"streams": [stream]})):
                zero_sound.write_streams([("weave", "pond")], root)
            self.assertEqual((root / "pond.bin").read_bytes(), b"woven")

    def test_required_geometry_and_json_have_content_and_optional_buffers_can_be_empty(self):
        for key, row in (("common", "common/common.json"), ("side:reed", "sides/reed/units.json")):
            for rows in ([], [[row, 0]]):
                self.assertFalse(products.core_present(key, rows))
            rows = [[row, 2], ["common/optional.bin", 0]]
            if key == "common":
                rows.extend([["firstperson/manifest.json", 1], ["firstperson/anims.bin", 4]])
                # The loading screen and the battle interface: without either the step is not done.
                interface = [["common/shell/load2.json", 9], ["common/hud/presentation.json", 7]]
                for left_out in interface:
                    self.assertFalse(products.core_present(key, rows + [r for r in interface if r is not left_out]))
                rows.extend(interface)
            self.assertTrue(products.core_present(key, rows))
        self.assertFalse(products.core_present("map:loom", [["maps/loom/map.json", 20]]))
        self.assertFalse(products.core_present("map:loom", [["maps/loom/map.json", 20], ["maps/loom/geom.bin", 0]]))

    def test_enumeration_errors_and_invalid_path_components_are_not_empty_inventories(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "common").mkdir()
            scan = os.scandir
            def fail(path):
                if Path(path) == root / "common":
                    raise PermissionError("unreadable directory")
                return scan(path)
            with mock.patch("os.scandir", side_effect=fail), self.assertRaisesRegex(PermissionError, "unreadable"):
                products.inventory(root)
            for name in ("../outside", "/outside", "common//room", "common/../outside", "common/C:outside", "common/CON"):
                self.assertFalse(products.matches([[name, 10]], [[name, 10]]))
    def test_first_person_mesh_dropped_from_tree_and_receipt_needs_repair(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mesh = root / "firstperson/rigs"
            mesh.mkdir(parents=True)
            manifest = {"version": 2, "animsData": "anims.bin", "rigs": {"reed": {"file": "rigs/reed.json"}}, "textures": {}}
            (mesh.parent / "manifest.json").write_text(json.dumps(manifest))
            for name in ("reed.json", "reed.bin", "reed_index.bin"):
                (mesh / name).write_bytes(b"made up")
            (mesh.parent / "anims.bin").write_bytes(b"keys")
            rows = products.inventory(root)["common"]
            self.assertTrue(products.first_person_complete(root, rows))
            index = mesh / "reed_index.bin"
            index.write_bytes(b"changed")
            self.assertFalse(products.matches(rows, products.inventory(root)["common"]))
            index.unlink()
            self.assertFalse(products.first_person_complete(root, products.inventory(root)["common"]))

    @mock.patch("zero_mission2.PREPARED_VERSION", 21)
    def test_remaster_generation_refreshes_all_related_products_together(self):
        from zero_mission2 import still_done, REMASTER_VERSION
        keep = ["audio:voice", "movies:shell", "reticles:hud"]
        done = keep + ["map:alpha", "common", "side:rep", "effects:alpha", "water:alpha",
                       "energy:alpha", "pieces:rep", "attached:alpha", "haze:alpha"]
        for previous in (13, 19, 20):
            self.assertEqual(still_done(done, previous), keep)
        self.assertEqual(still_done(done, REMASTER_VERSION), done)

    @mock.patch("zero_mission2.PREPARED_VERSION", 23)
    def test_mod_sides_refresh_keeps_stock_and_repairs_old_font_exports_once(self):
        from zero_battle_ui2 import EQUIPMENT_ART, LANGUAGE_TABLES
        from zero_font import HUD_FONT_ROLES
        from zero_mission2 import interface_current, SCRIPTED_FIELDS_VERSION, still_done
        done = ["map:geo1", "map:spa3", "side:rep", "common", "effects:geo1", "movies:shell"]
        self.assertEqual(still_done(done, SCRIPTED_FIELDS_VERSION), done)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "common/hud").mkdir(parents=True)
            (root / "common/hud/presentation.json").write_text(json.dumps(
                {"languageTables": LANGUAGE_TABLES, "equipmentArt": EQUIPMENT_ART}))
            face = {"glyphs": [[65, 0, 6, 0, 5, 0, 7, 0, 1, 0, 1]], "pages": ["atlas"]}
            path = root / "common/common.json"
            common = {"fonts": dict.fromkeys(HUD_FONT_ROLES, face), "textures": {"atlas": "textures/atlas.png"}}
            path.write_text(json.dumps(common))
            self.assertTrue(interface_current(root))
            common["textures"].clear()
            path.write_text(json.dumps(common))
            self.assertFalse(interface_current(root))
            path.write_text(json.dumps(dict(common, fontCatalogVersion=1)))
            self.assertTrue(interface_current(root))

    @mock.patch("zero_mission2.PREPARED_VERSION", 22)
    def test_scripted_fields_refresh_space_maps_and_their_effects_once(self):
        from zero_mission2 import REMASTER_VERSION, SCRIPTED_FIELDS_VERSION, still_done
        keep = ["map:geo1", "effects:geo1", "map:spa10", "side:all", "common",
                "audio:spa1gcw", "water:spa1", "movies:shell", "reticles:hud"]
        changed = [f"{step}:spa{n}" for n in (1, 3, 6, 7, 8, 9) for step in ("map", "effects")]
        self.assertEqual(still_done(keep + changed, REMASTER_VERSION), keep)
        self.assertEqual(still_done(keep + changed, SCRIPTED_FIELDS_VERSION), keep + changed)
        self.assertEqual(still_done(keep + changed, REMASTER_VERSION - 1),
                         ["audio:spa1gcw", "movies:shell", "reticles:hud"])

    @mock.patch("zero_mission2.PREPARED_VERSION", 20)
    def test_an_older_generation_prepares_again_only_what_each_later_generation_changed(self):
        from zero_mission2 import (COLLISION_LISTS_VERSION, CYLINDERS_VERSION, HULL_RIGS_VERSION, MAPS_CURRENT_VERSION,
                                   MOD_MISSIONS_VERSION, OWN_SOUND_VERSION, PREPARED_VERSION, still_done)
        done = ["map:alpha", "map:spa6", "map:spa60", "side:north", "effects:alpha", "common", "audio:alphabank"]
        kept = ["effects:alpha", "common", "audio:alphabank"]
        self.assertEqual(still_done(done, MAPS_CURRENT_VERSION - 1), kept)
        # From generation 13 to 15 every map is prepared again for the collision lists of 16 as well.
        self.assertEqual(still_done(done, MAPS_CURRENT_VERSION), kept)
        self.assertEqual(still_done(done, HULL_RIGS_VERSION), ["side:north"] + kept)
        # 15 -> 16: every map again (its collision masks), and only the maps: armies, effect packs, the shared step
        # and the sound are kept.
        self.assertEqual(still_done(done, OWN_SOUND_VERSION), ["side:north"] + kept)
        self.assertEqual(COLLISION_LISTS_VERSION, OWN_SOUND_VERSION + 1)
        # 16 -> 17: every map again (large cylinders in its and its props' collision), and only the maps.
        self.assertEqual(still_done(done, COLLISION_LISTS_VERSION), ["side:north"] + kept)
        self.assertEqual(CYLINDERS_VERSION, COLLISION_LISTS_VERSION + 1)
        # 17 -> 18 updates the mod mission list only.
        self.assertEqual(MOD_MISSIONS_VERSION, CYLINDERS_VERSION + 1)
        if PREPARED_VERSION == MOD_MISSIONS_VERSION:
            self.assertEqual(still_done(done, CYLINDERS_VERSION), done)

    @mock.patch("zero_mission2.PREPARED_VERSION", 26)
    def test_path_collisions_refresh_only_ground_maps_once(self):
        from zero_mission2 import DEBUFF_EFFECTS_VERSION, MOD_SOLDIERS_VERSION, still_done
        keep = ["map:spa6", "side:north", "effects:alpha", "common", "audio:alphabank", "movies:shell"]
        done = ["map:alpha", "map:beta"] + keep
        self.assertEqual(MOD_SOLDIERS_VERSION, DEBUFF_EFFECTS_VERSION + 1)
        self.assertEqual(still_done(done, DEBUFF_EFFECTS_VERSION), keep)
        self.assertEqual(still_done(done, MOD_SOLDIERS_VERSION), done)

    def test_lightning_placements_and_scope_refresh_every_map_and_the_shared_hud_once(self):
        from zero_mission2 import still_done
        keep = ["side:rep", "effects:kam1", "audio:kam1cw", "water:kam1", "pieces:rep", "movies:shell", "textures"]
        done = keep + ["common", "map:kam1", "map:geo1", "map:spa1", "map:spa6", "map:spa7", "map:spa9", "map:custom"]
        self.assertEqual(still_done(done, 26), keep)
        self.assertEqual(still_done(done, 27), done)
        self.assertEqual(still_done(done, 25), keep)

    def test_every_generation_the_tools_step_to_names_its_rule(self):
        import zero_mission2
        self.assertEqual(zero_mission2.unruled_generations(), [], "a generation step needs a rule in GENERATION_RULES")
        # A step with no rule stops the preparation instead of keeping an older tree whole under the new number.
        top = zero_mission2.PREPARED_VERSION + 1
        self.assertEqual(zero_mission2.unruled_generations(top), [top])
        with mock.patch.object(zero_mission2, "PREPARED_VERSION", top):
            with self.assertRaises(RuntimeError):
                zero_mission2.still_done(["map:alpha", "common"], top - 1)

    def test_a_mission_sound_record_needs_a_plain_mission_name(self):
        import zero_sound
        for name in ("../spa6c_ass", "spa6c ass", "spa6c.ass", ""):
            with self.assertRaises(ValueError):
                zero_sound.write_audio("spa6", name, [], [], b"", [], b"", own_record=True)
        self.assertEqual(set(zero_sound.OWN_PARTS) & {"objects", "samples", "streams"}, set())

    def test_ownership_before_any_write(self):
        from zero_mission2 import PREPARED_VERSION
        modern = {"family": "swbf2", "swbf2Version": PREPARED_VERSION}
        early = {"family": "swbf2", "swbf2Version": 3, "version": 2, "game": "/installed", "complete": True, "done": []}
        import prepare
        current = dict(early, version=prepare.STATE_VERSION, mapImportVersion=prepare.MAP_IMPORT_VERSION,
                       muzzleVersion=prepare.SIDE_EXPORT_VERSION, commonVersion=prepare.COMMON_VERSION,
                       complete=True, skipped=[], failed=[])
        old, new, marker = ".prepare.json", ".prepare-swbf2.json", ".bfe-family.json"
        cases = [
            ({}, "empty"), ({new: modern}, "dedicated"), ({old: early}, "early"),
            ({new: modern, old: early}, "early"), ({old: current}, None),
            ({old: dict(current, swbf2Version=None), marker: {"family": "swbf2"}}, None),
            ({old: dict(early, game="relative")}, None), ({old: dict(early, complete=1)}, None),
            ({old: dict(early, done="")}, None), ({old: dict(early, version=0)}, None),
            ({".prepare.lock": b""}, None),
            ({new: modern, old: current}, None), ({new: {"family": "swbf1"}}, None),
            ({new: None}, None), ({new: b"{"}, None), ({new: dict(modern, swbf2Version=True)}, None),
            ({new: dict(modern, swbf2Version=0)}, None), ({new: dict(modern, swbf2Version=PREPARED_VERSION+1)}, None),
            ({marker: {"family": "swbf2"}}, None), ({marker: b"", "other": b"keep"}, None),
            ({new: modern, marker: {"family": "swbf1"}}, None), ({"maps/weave/map.json": {"world": "weave", "missions": {}}}, None),
            ({new: modern, "maps/weave/map.json": {"world": "weave", "missions": {}}}, None),
            ({new: modern, "common/common.json": b""}, "dedicated"),
            # The 2005 loading screen's own folder (empty when a copy stopped early), and the 2004 shell's
            # catalog beside it or in its place.
            ({new: modern, "common/shell": None}, "dedicated"),
            ({new: modern, "common/shell/load2.json": {}, "common/shell/load": None}, "dedicated"),
            ({new: modern, "common/shell/shell.json": {}}, None),
            ({new: modern, "common/shell/load2.json": {}, "common/shell/shell.json": {}}, None),
            ({"player-file": b"keep"}, None),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(products.destination_origin(Path(tmp)/"absent"), "empty")
            for i, (files, expected) in enumerate(cases):
                with self.subTest(files=files):
                    root = Path(tmp) / str(i)
                    root.mkdir()
                    for name, value in files.items():
                        path = root / name
                        path.parent.mkdir(parents=True, exist_ok=True)
                        if value is None:
                            path.mkdir()
                        else:
                            path.write_bytes(value if isinstance(value, bytes) else json.dumps(value).encode())
                    if expected:
                        self.assertEqual(products.destination_origin(root), expected)
                    else:
                        with self.assertRaises(ValueError):
                            products.destination_origin(root)
                    self.assertEqual((root / ".prepare.lock").exists(), ".prepare.lock" in files)

    def test_only_recognized_abandoned_files_are_left_out_of_the_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            temps = [".prepare-swbf2.tmp", "audio/index.json.part", "audio/streams/pond.bin.132.part",
                     "audio/weave/.bfe-bank-abcdefgh.part", "audio/weave/tmpabcdefgh/sound.json",
                     "maps/loom/scripts/tmpabcdefgh/body", "scripts/tmppqrstuvw/body"]
            for name in [*temps, "audio/notes.part", "audio/weave/tmpextra123/notes"]:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            remove = []
            actual = products.inventory(root, leftovers=remove)
            self.assertEqual({p.relative_to(root).as_posix() for p in remove if p.is_file()}, set(temps))
            self.assertEqual(actual["*"], [["audio/notes.part", 0], ["audio/weave/tmpextra123/notes", 0]])

    def test_the_list_of_suns_is_outside_the_record(self):
        """The menu's content additions write the suns into a library prepared before they existed. Listed
        with the shared step they made that step differ from its receipt, so the next run took a complete
        library for unfinished and ran the step again. They are in no step's list, on disk or in a receipt."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rows = {"common/common.json": b"{}", "common/hud/presentation.json": b"{}", "audio/index.json": b"{}"}
            for name, data in rows.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(data)
            before = products.inventory(root)
            part = root / "common/sky/.bfe-suns-0123456789abcdef0123456789abcdef.part"
            part.parent.mkdir()
            (root / "common/sky/suns.json").write_bytes(b'{"maps": {}}')
            part.write_bytes(b"{")
            leftovers = []
            self.assertEqual(products.inventory(root, leftovers=leftovers), before)
            self.assertEqual(leftovers, [part])
            self.assertEqual(products.inventory(root, verify_links=False), before)
            for rel, outside in (("common/sky", True), ("common/sky/suns.json", True), ("common/skyline/a.json", False),
                                 ("common/common.json", False), ("maps/sky/map.json", False)):
                self.assertEqual(products.unlisted(rel), outside, rel)
                self.assertEqual(products.group(rel) is None, outside, rel)
            # A receipt written when the shared step listed the suns compares as one that never did.
            recorded = [*before["common"], ["common/sky/suns.json", 12]]
            self.assertFalse(products.matches(recorded, before["common"]))
            self.assertTrue(products.matches(products.listed(recorded), before["common"]))
            self.assertIsNone(products.listed(None))
            # Still part of the shared step by name only: a folder that merely starts the same is listed.
            (root / "common/skyline").mkdir()
            (root / "common/skyline/a.json").write_bytes(b"{}")
            self.assertIn(["common/skyline/a.json", 2], products.inventory(root)["common"])

    def test_a_step_installs_the_unlisted_files_it_wrote(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, work = Path(tmp) / "library", Path(tmp) / "library/.locks/products-abcdefgh"
            (work / "common/sky").mkdir(parents=True)
            (work / "common/sky/suns.json").write_bytes(b'{"maps": {"a": 1}}')
            (work / "common/sky/.bfe-suns-0123456789abcdef0123456789abcdef.part").write_bytes(b"{")
            (root / "common/sky").mkdir(parents=True)
            (root / "common/sky/suns.json").write_bytes(b"old")
            products.install_unlisted(root, work)
            self.assertEqual((root / "common/sky/suns.json").read_bytes(), b'{"maps": {"a": 1}}')
            self.assertEqual([p.name for p in (root / "common/sky").iterdir()], ["suns.json"])
            products.install_unlisted(root, Path(tmp) / "nothing-written")

    def test_files_a_file_browser_drops_are_never_products(self):
        """Explorer's thumbnails and folder settings, the Finder's: a library a player looked inside is still
        theirs, its inventory unchanged (the client's check reads the same list: swbf2_tree's test runs both)."""
        from zero_mission2 import PREPARED_VERSION
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".prepare-swbf2.json").write_text(json.dumps({"family": "swbf2", "swbf2Version": PREPARED_VERSION}))
            products_ = {"common/common.json": b"{}", "common/shell/load2.json": b"{}",
                         "common/shell/load/dea1/dea_1.png": b"png", "maps/zz1/map.json": b"{}"}
            for rel, data in products_.items():
                (root / rel).parent.mkdir(parents=True, exist_ok=True)
                (root / rel).write_bytes(data)
            before = products.inventory(root)
            for folder in ("", "common", "common/shell", "common/shell/load/dea1", "maps", "maps/zz1"):
                for name in ("Thumbs.db", "DESKTOP.INI", ".DS_Store", "._dea_1.png"):
                    (root / folder / name).write_bytes(b"made up")
            self.assertEqual(products.destination_origin(root), "dedicated")
            self.assertEqual(products.inventory(root), before)
            self.assertTrue(products.system_file("thumbs.DB") and not products.system_file("Thumbs.db.json"))
            # A folder of such a name is not a system file.
            (root / "maps" / "Thumbs.db").unlink()
            (root / "maps" / "Thumbs.db").mkdir()
            (root / "maps" / "Thumbs.db" / "map.json").write_bytes(b"{}")
            self.assertIn("map:Thumbs.db", products.inventory(root))
        with tempfile.TemporaryDirectory() as tmp:
            # A new library folder a file browser has shown is still a new one.
            (Path(tmp) / "desktop.ini").write_bytes(b"made up")
            self.assertEqual(products.destination_origin(Path(tmp)), "empty")

    def test_files_normalized_in_place_are_recorded_at_their_new_size(self):
        """An update from generation 14 rewrites legacy gameplay records in place. The steps it keeps must record
        the rewritten files' sizes, or the next start finds them changed and prepares the library again."""
        import zero_mission2
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            units = root / "sides" / "rep" / "units.json"
            units.parent.mkdir(parents=True)
            units.write_text(json.dumps({"units": {"rep_inf_ep3_rifleman": {"base": "soldier", "properties": [
                ["acceleration", "6.0"], ["MaxSpeed", "7.0"]]}}}, indent=1), encoding="utf-8")
            (root / "sides" / "rep" / "classes.json").write_text("{}", encoding="utf-8")
            other = root / "sides" / "cis" / "units.json"
            other.parent.mkdir(parents=True)
            other.write_text('{"units": {}}', encoding="utf-8")
            actual = products.inventory(root)
            # The record matched the legacy file; the other army's record was already wrong.
            prior = {"side:rep": [list(row) for row in actual["side:rep"]], "side:cis": [["sides/cis/units.json", 1]]}
            size = units.stat().st_size
            actual, prior = zero_mission2.normalized_in_place(root, actual, prior)
            self.assertNotEqual(units.stat().st_size, size)
            self.assertIn('"Acceleration"', units.read_text(encoding="utf-8"))
            self.assertEqual(actual["side:rep"], products.inventory(root)["side:rep"])
            self.assertTrue(products.matches(prior["side:rep"], actual["side:rep"]))
            self.assertIn(["sides/rep/units.json", units.stat().st_size], prior["side:rep"])
            self.assertFalse(products.matches(prior["side:cis"], actual["side:cis"]))
            # Nothing legacy: nothing changes.
            self.assertEqual(zero_mission2.normalized_in_place(root, actual, prior), (actual, prior))

    def test_only_links_are_refused_among_windows_reparse_points(self):
        """OneDrive keeps every file and folder it syncs as a reparse point, as do deduplication and compression:
        those are the files themselves. Only a name surrogate (a symbolic link, a junction) leads elsewhere."""
        import stat as st
        from types import SimpleNamespace
        import zero_paths
        reparse = st.FILE_ATTRIBUTE_REPARSE_POINT
        for name, mode, tag, link in (
                ("plain file", st.S_IFREG, None, False), ("plain folder", st.S_IFDIR, None, False),
                ("OneDrive file", st.S_IFREG, 0x9000601A, False), ("OneDrive folder", st.S_IFDIR, 0x9000701A, False),
                ("deduplicated file", st.S_IFREG, 0x80000013, False), ("compressed file", st.S_IFREG, 0x80000017, False),
                ("followed reparse point", st.S_IFREG, 0, False),
                ("junction", st.S_IFDIR, 0xA0000003, True), ("symbolic link", st.S_IFLNK, 0xA000000C, True),
                ("posix link", st.S_IFLNK, None, True)):
            info = SimpleNamespace(st_mode=mode | 0o644, st_file_attributes=0 if tag is None else reparse,
                                   st_reparse_tag=tag or 0)
            with self.subTest(name):
                self.assertEqual(zero_paths.is_link(info), link)
                if link:
                    with self.assertRaises(ValueError):
                        products.check_kind(Path("x"), info)
                else:
                    products.check_kind(Path("x"), info)

    def test_links_are_rejected_before_reading_files_beyond_them(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            root = parent / "prepared"
            root.mkdir()
            outside = parent / "outside"
            outside.mkdir()
            (outside / "body").write_bytes(b"invented")
            for name, target in (("maps", outside), ("piece.bin", outside / "body"),
                                 (".locks", outside), ("missing", parent / "absent")):
                with self.subTest(name=name):
                    link = root / name
                    try:
                        link.symlink_to(target, target_is_directory=target.is_dir())
                    except OSError as error:
                        self.skipTest(f"Cannot create links on this filesystem: {error}")
                    with self.assertRaisesRegex(ValueError, name):
                        products.inventory(root)
                    link.unlink()
            self.assertEqual((outside / "body").read_bytes(), b"invented")

    def test_interrupted_extractors_cannot_write_into_a_new_runs_workspace(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with products.workspace(root) as working:
                abandoned = Path(working)
                products.clear_workspaces(root)
                with products.workspace(root) as resumed:
                    self.assertNotEqual(Path(resumed), abandoned)
                    abandoned.mkdir(exist_ok=True)
                    (abandoned / "late-output").write_bytes(b"late")
                    self.assertFalse((Path(resumed) / "late-output").exists())

    def test_script_bodies_require_content_addressed_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            (root / "scripts/body.luac").write_bytes(b"invented")
            with self.assertRaisesRegex(ValueError, "content-addressed"):
                products.inventory(root)

    def test_special_files_cannot_be_certified(self):
        if not hasattr(os, "mkfifo"):
            self.skipTest("requires a FIFO")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            os.mkfifo(root / "pipe")
            with self.assertRaisesRegex(ValueError, "pipe"):
                products.inventory(root)

    def test_absent_and_duplicate_rows_fail_even_with_equal_row_counts(self):
        rows = [["common/a", 0], ["common/b", 1]]
        self.assertTrue(products.matches(rows[::-1], rows))
        for proposed in ([], [rows[0], rows[0]], [rows[0], ["common/b", True]],
                         [rows[0], ["common/b", 1, None]], [["../a", 0], rows[1]]):
            self.assertFalse(products.matches(proposed, rows))

    def test_same_game_reads_spellings_without_a_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "game"
            game.mkdir()
            other = Path(tmp) / "other"
            other.mkdir()
            self.assertTrue(products.same_game(str(game), game))
            self.assertTrue(products.same_game(os.path.join(str(game), "."), game))
            self.assertTrue(products.same_game(str(game) + os.sep, game))
            self.assertFalse(products.same_game(str(other), game))
            self.assertFalse(products.same_game(".", game))
            self.assertFalse(products.same_game("game", game))
            self.assertFalse(products.same_game("", game))
            self.assertFalse(products.same_game(None, game))
            self.assertFalse(products.same_game("a\u0000b", game))
            if os.name == "nt":
                swapped = str(game).replace("\\", "/")
                self.assertTrue(products.same_game(swapped, game))
                self.assertTrue(products.same_game(str(game).upper(), game))

    def test_receipt_with_a_damaged_game_spelling_starts_an_empty_plan(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / ".prepare-swbf2.json"
            path.write_text(json.dumps({
                "family": "swbf2", "game": "a\u0000b", "version": prepare.STATE_VERSION,
                "done": ["common"],
            }))
            self.assertEqual(products.Receipt(path, root).data["done"], [])

    def test_receipt_resumes_for_the_same_folder_by_another_spelling(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            game.mkdir()
            alias = root / "alias"
            try:
                alias.symlink_to(game, target_is_directory=True)
                alias.stat()
            except OSError:
                self.skipTest("folder links unavailable")
            path = root / ".prepare-swbf2.json"
            path.write_text(json.dumps({
                "family": "swbf2", "game": str(game), "version": prepare.STATE_VERSION,
                "mapImportVersion": prepare.MAP_IMPORT_VERSION,
                "muzzleVersion": prepare.SIDE_EXPORT_VERSION,
                "commonVersion": prepare.COMMON_VERSION,
                "done": ["common"],
            }))
            self.assertEqual(products.Receipt(path, alias).data["done"], ["common"])
            other = root / "other"
            other.mkdir()
            self.assertEqual(products.Receipt(path, other).data["done"], [])

    def test_an_update_stopped_half_way_keeps_the_trees_enhanced_sound_choice(self):
        # A tree prepared without the Enhanced sound (its tools were not on that computer) is updated; the record is
        # rewritten as soon as the core steps start, and the update stops there. The next start must still read the
        # choice, or it asks for sound steps the computer cannot make and ends on "tools missing".
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            game.mkdir()
            path = root / ".prepare-swbf2.json"
            path.write_text(json.dumps({
                "family": "swbf2", "game": str(game), "version": prepare.STATE_VERSION,
                "mapImportVersion": prepare.MAP_IMPORT_VERSION, "muzzleVersion": prepare.SIDE_EXPORT_VERSION,
                "commonVersion": prepare.COMMON_VERSION, "swbf2Version": 15, "complete": True,
                "done": ["common", "map:tat2"], "extras": {"enhancedSound": False, "soundSteps": 35},
            }))
            state = products.Receipt(path, game)
            state.save(swbf2Version=16, complete=False)
            state.mark("map:tat2")
            again = json.loads(path.read_text())
            self.assertEqual((again["complete"], again["extras"]), (False, {"enhancedSound": False, "soundSteps": 35}))
            self.assertEqual(products.Receipt(path, game).data["extras"]["enhancedSound"], False)
            # A record without the field keeps having none.
            path.write_text(json.dumps({**again, "extras": None}))
            self.assertNotIn("extras", products.Receipt(path, game).data)

    def test_receipt_keeps_the_work_of_a_copy_that_moved_and_records_where_it_is_now(self):
        import prepare
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "new-drive" / "GameData" / "data" / "_lvl_pc"
            game.mkdir(parents=True)
            path = root / ".prepare-swbf2.json"
            base = {"family": "swbf2", "version": prepare.STATE_VERSION,
                    "mapImportVersion": prepare.MAP_IMPORT_VERSION,
                    "muzzleVersion": prepare.SIDE_EXPORT_VERSION,
                    "commonVersion": prepare.COMMON_VERSION, "done": ["common"]}
            # Reinstalled elsewhere, another drive letter, a library carried from another system.
            for gone in (str(root / "old-drive" / "GameData" / "data" / "_lvl_pc"),
                         "Q:\\Games\\Star Wars Battlefront II\\GameData\\data\\_lvl_pc",
                         "/made/up/gone/GameData/data/_lvl_pc"):
                with self.subTest(gone=gone):
                    path.write_text(json.dumps(dict(base, game=gone)))
                    state = products.Receipt(path, game)
                    self.assertEqual(state.data["done"], ["common"])
                    state.mark("map:loom")
                    saved = json.loads(path.read_text())
                    self.assertEqual(saved["done"], ["common", "map:loom"])
                    self.assertEqual(saved["game"], str(game))
            # A copy that is still there and is not this one is another copy.
            other = root / "other" / "GameData" / "data" / "_lvl_pc"
            other.mkdir(parents=True)
            path.write_text(json.dumps(dict(base, game=str(other))))
            self.assertEqual(products.Receipt(path, game).data["done"], [])
            # A relative spelling names no place: never a move.
            path.write_text(json.dumps(dict(base, game="GameData/data/_lvl_pc")))
            self.assertEqual(products.Receipt(path, game).data["done"], [])

    def test_receipt_with_unusable_done_list_starts_an_empty_plan(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / ".prepare-swbf2.json"
            for body in (b'[]', b'{}', b'{"done":false}', b'{"done":[{}]}', b'{"outputs"'):
                path.write_bytes(body)
                state = products.Receipt(path, root)
                self.assertEqual(state.data["done"], [])
                self.assertEqual(path.read_bytes(), body)

    def test_receipt_resumes_across_symlink_and_case_spellings_of_same_game_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "MixedCaseGame" / "GameData" / "data" / "_lvl_pc"
            game.mkdir(parents=True)
            other = root / "OtherGame" / "GameData" / "data" / "_lvl_pc"
            other.mkdir(parents=True)
            alias = root / "alias"
            try:
                alias.symlink_to(root / "MixedCaseGame", target_is_directory=True)
            except OSError as error:
                self.skipTest(str(error))
            receipt = root / ".prepare-swbf2.json"
            first = products.Receipt(receipt, game.resolve())
            first.mark("map:loom")
            resumed_via_link = products.Receipt(receipt, alias / "GameData" / "data" / "_lvl_pc")
            self.assertEqual(resumed_via_link.data["done"], ["map:loom"])
            alt_case = Path(str(game.resolve()).replace("MixedCaseGame", "mixedcasegame"))
            if alt_case.exists() and os.path.samefile(game, alt_case):
                resumed_via_case = products.Receipt(receipt, alt_case)
                self.assertEqual(resumed_via_case.data["done"], ["map:loom"])
            different = products.Receipt(receipt, other.resolve())
            self.assertEqual(different.data["done"], [])
