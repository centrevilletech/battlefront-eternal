"""tools/prepare.py's plan: the sides and common before the maps, each map
one step with all its sides, batches that never run one key twice at once,
and workers sized by measured need."""
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import prepare  # noqa: E402


class LockHandoverTests(unittest.TestCase):
    def test_windows_runs_take_their_bytes_by_name_and_check_a_handed_lock(self):
        """Windows' decisions, with byte-range locking simulated: a 2005 run
        holds bytes 0 and 1, a handed-over run takes byte 1 in its own name
        once standard input is the lock file, and a 2004 run is unchanged."""
        from types import SimpleNamespace
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / ".prepare.lock"
            lock.write_bytes(b"")
            other = Path(directory) / "other"
            other.write_bytes(b"")
            held, mine = set(), set()

            def locking(fd, mode, count):
                byte = os.lseek(fd, 0, os.SEEK_CUR)
                self.assertEqual(count, 1)
                if mode == msvcrt.LK_UNLCK:
                    mine.discard(byte)
                elif byte in held or byte in mine:
                    raise OSError(33, "locked")
                else:
                    mine.add(byte)
            msvcrt = SimpleNamespace(LK_NBLCK=2, LK_UNLCK=0, locking=locking)

            def run(family, handed=False, stdin=lock, held_bytes=(), identity=True):
                held.clear()
                held.update(held_bytes)
                mine.clear()
                real_fstat = os.fstat
                given = None
                if stdin:
                    fd = os.open(stdin, os.O_RDONLY)
                    given = real_fstat(fd)
                    os.close(fd)

                def fstat(fd):
                    if fd == 0:
                        if given is None:
                            raise OSError(9, "no standard input")
                        return given if identity else os.stat_result((given.st_mode, 0, *given[2:10]))
                    return real_fstat(fd)
                env = {"BFE_PREPARE_LOCK": "stdin"} if handed else {}
                with (patch.dict(sys.modules, {"msvcrt": msvcrt}), patch.object(os, "name", "nt"),
                      patch.object(os, "fstat", fstat), patch.object(os, "dup2") as dup2,
                      patch.object(prepare.zero_family, "is_swbf2", return_value=family == "swbf2"),
                      patch.dict(os.environ, env, clear=False)):
                    if not handed:
                        os.environ.pop("BFE_PREPARE_LOCK", None)
                    try:
                        handle = prepare.hold_lock(lock)
                    except prepare.HandoverUnconfirmed:
                        return "unconfirmed", set(mine), dup2.called
                if handle is not None:
                    handle.close()
                return ("busy" if handle is None else "held"), set(mine), dup2.called

            # By name: a 2005 run holds both bytes, a 2004 run byte 0 as released.
            self.assertEqual(run("swbf2"), ("held", {0, 1}, False))
            self.assertEqual(run("swbf1"), ("held", {0}, False))
            # A handed-over run whose client ended still holds byte 1: busy, byte 0 let go.
            self.assertEqual(run("swbf2", held_bytes={1})[0], "busy")
            # Handed over: the client holds byte 0 and has let go of byte 1.
            self.assertEqual(run("swbf2", handed=True, held_bytes={0}), ("held", {1}, True))
            self.assertEqual(run("swbf2", handed=True, held_bytes={0, 1}), ("busy", set(), False))
            self.assertEqual(run("swbf2", handed=True, stdin=other, held_bytes={0}), ("busy", set(), False))
            self.assertEqual(run("swbf2", handed=True, stdin=None, held_bytes={0}), ("unconfirmed", set(), False))
            self.assertEqual(run("swbf2", handed=True, held_bytes={0}, identity=False), ("unconfirmed", set(), False))
            # A 2004 run ignores the handover.
            self.assertEqual(run("swbf1", handed=True, held_bytes={0}), ("busy", set(), False))

    @unittest.skipUnless(os.name == "posix", "uses flock on inherited file descriptions")
    def test_helpers_started_after_a_handover_do_not_keep_the_lock(self):
        import fcntl
        import signal
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / ".prepare.lock"
            child = """import os, subprocess, sys
from pathlib import Path
from prepare import hold_lock
h = hold_lock(Path(sys.argv[1]))
helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
print(helper.pid, h is not None, os.path.samestat(os.fstat(0), os.stat(os.devnull)), flush=True)
"""
            env = dict(os.environ, BFE_FAMILY="swbf2", BFE_PREPARE_LOCK="stdin",
                       PYTHONPATH=str(Path(prepare.__file__).parent))
            owner = lock.open("a+b")
            fcntl.flock(owner, fcntl.LOCK_EX)
            pid, adopted, null = subprocess.check_output([sys.executable, "-c", child, str(lock)],
                                                         stdin=owner, env=env, text=True).split()
            try:
                # The client and the run are gone; the helper still runs and holds no copy of the lock.
                owner.close()
                with lock.open("a+b") as probe:
                    try:
                        fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        free = True
                    except BlockingIOError:
                        free = False
                self.assertTrue(free, "a helper the run started kept the lock")
                self.assertEqual((adopted, null), ("True", "True"))
            finally:
                os.kill(int(pid), signal.SIGTERM)

    @unittest.skipUnless(os.name == "posix", "requires flock")
    def test_writer_keeps_the_lock_when_the_client_closes_its_descriptor(self):
        import fcntl
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / ".prepare.lock"
            owner = path.open("a+b")
            self.addCleanup(owner.close)
            fcntl.flock(owner, fcntl.LOCK_EX)
            script = """import os, sys
from pathlib import Path
from prepare import hold_lock
writer = hold_lock(Path(sys.argv[1]))
print(writer is not None, flush=True)
os.read(int(sys.argv[2]), 1)
"""
            env = dict(os.environ, BFE_FAMILY="swbf2", BFE_PREPARE_LOCK="stdin",
                       PYTHONPATH=str(Path(prepare.__file__).parent))
            r, w = os.pipe()
            with os.fdopen(r, "rb") as wait, os.fdopen(w, "wb", buffering=0) as release:
                with subprocess.Popen([sys.executable, "-c", script, str(path), str(wait.fileno())],
                                      stdin=owner, stdout=subprocess.PIPE, text=True, env=env,
                                      pass_fds=(wait.fileno(),)) as writer:
                    try:
                        self.assertEqual(writer.stdout.readline().strip(), "True")
                        owner.close()
                        with path.open("a+b") as probe, self.assertRaises(BlockingIOError):
                            fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    finally:
                        release.close()
            with path.open("a+b") as probe:
                fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)

    @unittest.skipUnless(os.name == "posix", "uses flock on inherited file descriptions")
    def test_only_the_2005_owner_can_hand_its_lock_to_the_child(self):
        import fcntl
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / ".prepare.lock"
            child = """import os, sys
from pathlib import Path
from prepare import hold_lock
h = hold_lock(Path(sys.argv[1]))
print('busy' if h is None else os.lseek(h.fileno(), 0, os.SEEK_CUR))
"""
            def enter(stdin, family="swbf2", marker="stdin"):
                env = dict(os.environ, BFE_FAMILY=family, PYTHONPATH=str(Path(prepare.__file__).parent))
                env.pop("BFE_PREPARE_LOCK", None)
                if marker:
                    env["BFE_PREPARE_LOCK"] = marker
                return subprocess.check_output([sys.executable, "-c", child, str(lock)],
                                               stdin=stdin, env=env, text=True).strip()

            with lock.open("a+b") as owner, lock.open("rb") as stranger:
                owner.seek(17)
                self.assertEqual(enter(owner), "0")  # Unlocked stdin: take the lock by name.
                fcntl.flock(owner, fcntl.LOCK_EX)
                self.assertEqual(enter(owner), "17")
                self.assertEqual(enter(stranger), "busy")
                self.assertEqual(enter(subprocess.DEVNULL), "busy")
                self.assertEqual(enter(owner, family="swbf1"), "busy")
                self.assertEqual(enter(owner, marker=None), "busy")
                fcntl.flock(owner, fcntl.LOCK_UN)
                self.assertEqual(enter(subprocess.DEVNULL), "0")

MAPS = [
    {"id": "bes1", "name": "Bespin: Platforms", "eras": {"cw": {"teams": ["rep", "cis"]}, "gcw": {"teams": ["all", "imp"]}}},
    {"id": "geo1", "name": "Geonosis: Spire", "eras": {"cw": {"teams": ["rep", "cis"]}}},
    {"id": "end1", "name": "Endor: Bunker", "eras": {"gcw": {"teams": ["all", "imp"]}}},
]
LOCALS = {"geo1": ["geo"], "end1": ["ewk"]}


class FailureCauseTests(unittest.TestCase):
    def test_only_a_fault_of_the_copy_sends_the_player_to_repair_the_copy(self):
        """A failed step's record says whose fault it most likely is. Every failure used to tell the player
        that a game file was probably damaged, and a player whose copy Steam had just verified was told so
        for a fault of the preparation itself."""
        said = lambda *lines: prepare.cause(prepare.Ran(False, lines))
        # What stopped a valid copy's preparation on Windows in preview 417: the tools' own check.
        self.assertEqual(said("The loading screen or the battle interface: output path escapes the family root: "
                              "common\\shell\\load\\dea1\\86\\dea_1.png"), "program")
        self.assertEqual(said("Traceback (most recent call last):", "KeyError: 'rigs'"), "program")
        self.assertEqual(said(), "program")
        # A file of the game: missing, cut or unreadable.
        game_file = prepare.GAME / "side" / "rep.lvl"
        self.assertEqual(said(f"FileNotFoundError: [Errno 2] No such file or directory: '{game_file}'"), "copy")
        self.assertEqual(said(f"{game_file}: the archive ends inside a chunk"), "copy")
        # The system's refusals, whatever file they name.
        for line in ("OSError: [Errno 28] No space left on device", "PermissionError: [WinError 5] Access is denied: 'x'",
                     "PermissionError: [WinError 32] The process cannot access the file because it is being used by "
                     f"another process: '{game_file}'", "MemoryError", "PermissionError: [Errno 13] Permission denied: 'a'"):
            self.assertEqual(said(line), "computer", line)


class PlanTests(unittest.TestCase):
    def keys(self):
        steps, has_maps = prepare.plan(8, maps=MAPS, locals_of=LOCALS, sublevels={})
        self.assertTrue(has_maps)
        return [step[0] for step in steps], steps

    def test_no_step_converts_the_movies(self):
        # The client plays the Bink files from the game's archives; the catalog step lists them.
        keys, steps = self.keys()
        self.assertEqual([k for k in keys if "movie" in k], [])
        self.assertEqual([k for k in prepare.ADD_ON_STEPS if "movie" in k], [])
        calls = []
        original = prepare.run_tool
        prepare.run_tool = lambda script, *args, prefix="": calls.append((script, [str(a) for a in args])) or True
        try:
            steps[0][5]()
        finally:
            prepare.run_tool = original
        self.assertEqual(calls, [("zero_shell.py", ["--catalog"])])

    def test_sides_once_then_common_shell_then_maps_then_catalog_update(self):
        keys, steps = self.keys()
        self.assertEqual(keys[0], "catalog")
        sides = [k for k in keys if k.startswith("side:")]
        self.assertEqual(sides, ["side:rep", "side:cis", "side:all", "side:imp", "side:geo", "side:ewk"])
        maps = [k for k in keys if k.startswith("map:")]
        self.assertEqual(maps, ["map:bes1", "map:geo1", "map:end1"])
        order = [keys.index(k) for k in ("catalog", "side:rep", "side:ewk", "common", "shell", "map:bes1", "map:end1", "catalog-update", "environment", "hud")]
        self.assertEqual(order, sorted(order))
        self.assertTrue(keys.index("textures") > keys.index("catalog-update"))
        self.assertEqual(keys[-1], "textures")
        for item in steps:
            self.assertEqual(len(item), 7)

    def test_map_step_runs_the_extractor_once_with_every_side_and_shared_work_skipped(self):
        _, steps = self.keys()
        calls = []
        original = prepare.run_tool
        prepare.run_tool = lambda script, *args, prefix="": calls.append((script, [str(a) for a in args])) or True
        try:
            for step in steps:
                if step[0] in ("map:bes1", "map:end1", "side:ewk", "common"):
                    step[5]()
        finally:
            prepare.run_tool = original
        self.assertEqual(calls, [
            ("extract.py", ["--only", "side", "--side", "ewk"]),
            ("extract.py", ["--only", "common"]),
            ("extract.py", ["bes1", "--side", "rep", "--side", "cis", "--side", "all", "--side", "imp", "--skip-shared"]),
            ("extract.py", ["end1", "--side", "all", "--side", "imp", "--side", "ewk", "--skip-shared"]),
        ])

    def test_core_phase_and_the_plan_without_a_catalog(self):
        _, steps = self.keys()
        core = [k for k, phase, *_ in steps if phase == "core"]
        self.assertTrue(all(k in core for k in ("catalog", "side:rep", "common", "shell", "map:bes1", "catalog-update", "hud")))
        steps, has_maps = prepare.plan(8, maps=[], locals_of={})
        self.assertFalse(has_maps)
        self.assertEqual([k for k, *_ in steps if k in ("common", "shell", "catalog-update")], [])

    def test_an_add_ons_steps_name_its_maps_and_the_games_none(self):
        maps = MAPS + [{"id": "abc1", "name": "ABC: Test", "eras": {"cw": {"teams": ["rep", "cis"]}}}]
        locals_of = {**LOCALS, "abc1": ["abc"]}
        steps, _ = prepare.plan(8, maps=maps, locals_of=locals_of, sublevels={"abc1": ["abc1cw"], "geo1": ["geo1cw"]},
                                add_on_maps={"abc1"})
        owners = {item[0]: prepare.needs(item)["maps"] for item in steps}
        self.assertEqual(owners["map:abc1"], ("abc1",))
        self.assertEqual(owners["side:abc"], ("abc1",), "an army only the add-on fields is the add-on's")
        self.assertEqual(owners["side:rep"], (), "the game's own armies stay the game's")
        self.assertEqual(owners["audio:abc1cw"], ("abc1",))
        self.assertEqual(owners["audio:geo1cw"], ())
        for key in ("catalog", "common", "shell", "map:geo1", "environment", "catalog-update"):
            self.assertEqual(owners[key], ())

    def test_map_sides_keep_era_order_then_locals(self):
        self.assertEqual(prepare.map_sides(MAPS[0], LOCALS), ["rep", "cis", "all", "imp"])
        self.assertEqual(prepare.map_sides(MAPS[2], LOCALS), ["all", "imp", "ewk"])

    def test_needs(self):
        steps, _ = prepare.plan(8, maps=MAPS, locals_of=LOCALS, sublevels={"bes1": ["bes1cw", "bes1gcw"], "geo1": ["geo1cw"]})
        after = {item[0]: prepare.needs(item)["after"] for item in steps}
        self.assertEqual(after["side:rep"], ("catalog",))
        self.assertEqual(after["map:bes1"], ("catalog",))
        self.assertEqual(after["common"], ("side:",))
        self.assertEqual(after["shell"], ("common",))
        # After the armies too: one only add-on maps field that fails leaves them out.
        self.assertEqual(after["catalog-update"], ("map:", "side:", "shell"))
        self.assertEqual(after["environment"], ("map:", "side:"))
        self.assertEqual(after["hud"], ("shell",))
        self.assertEqual(after["audio:bes1cw"], ("catalog-update",))
        self.assertEqual(after["audio:bes1gcw"], ("catalog-update",))
        # No battle waits for its era's first: shared streams' treatments are planned in this order up front.
        self.assertEqual(after["audio:geo1cw"], ("catalog-update",))
        self.assertIn("map:", after["textures"])
        self.assertEqual(prepare.needs(steps[0])["cores"], 1)
        self.assertEqual({item[0]: prepare.needs(item)["cores"] for item in steps if item[0] in ("textures", "audio:bes1cw")},
                         {"textures": 4, "audio:bes1cw": 2})
        self.assertEqual(prepare.batch_of("side:rep"), "side")
        self.assertEqual(prepare.batch_of("map:bes1"), "map")
        for key in ("catalog", "common", "shell", "audio:bes1cw", "catalog-update"):
            self.assertIsNone(prepare.batch_of(key))



class TexturesLaterTests(unittest.TestCase):
    def test_the_core_leaves_the_ktx2_copies_only_when_the_textures_step_runs(self):
        from types import SimpleNamespace
        with unittest.mock.patch.object(prepare, "ktx_ok", return_value=True):
            self.assertTrue(prepare.textures_later(SimpleNamespace(core_only=False)))
            self.assertFalse(prepare.textures_later(SimpleNamespace(core_only=True)))
        with unittest.mock.patch.object(prepare, "ktx_ok", return_value=False):
            self.assertFalse(prepare.textures_later(SimpleNamespace(core_only=False)))


class ExtractionMemoryTests(unittest.TestCase):
    def test_a_computer_with_little_free_memory_still_runs_several_maps(self):
        GB = prepare.zero_memory.GB
        with unittest.mock.patch.object(prepare.zero_family, "is_swbf2", return_value=True):
            # The 12-core player computer with 2.6 GB free of 16 GB ran its 2005 maps two at a time.
            self.assertEqual(prepare.extraction_workers(12, free=int(2.6 * GB), total=16 * GB), 4)
            # Those running count as the tools' own, not as taken: the same answer with two running.
            running = 2 * prepare.EXTRACTION_MB["swbf2"] * prepare.zero_memory.MB
            self.assertEqual(prepare.extraction_workers(12, free=int(2.6 * GB) - running, total=16 * GB, running=2), 4)
            # Nearly nothing free: two, as always.
            self.assertEqual(prepare.extraction_workers(12, free=GB, total=16 * GB), 2)

    def test_a_mod_with_huge_armies_prepares_fewer_maps_at_once(self):
        GB = prepare.zero_memory.GB
        with (tempfile.TemporaryDirectory() as folder, unittest.mock.patch.object(prepare.zero_family, "is_swbf2", return_value=False),
              unittest.mock.patch.dict(prepare.EXTRACTION_MB)):
            army = Path(folder) / "imp.lvl"
            with army.open("wb") as file:
                file.truncate(5 * GB)
            prepare.plan_armies({"sound/imp.lvl": army})
            self.assertEqual(prepare.extraction_workers(16, free=11 * GB, total=16 * GB), 6)
            prepare.plan_armies({"side/imp.lvl": army})
            self.assertEqual(prepare.extraction_workers(32, free=40 * GB, total=64 * GB), 2)
            self.assertEqual(prepare.extraction_workers(16, free=11 * GB, total=16 * GB), 1)
            # Little free memory: one such map at a time, not two that do not fit.
            self.assertEqual(prepare.extraction_workers(16, free=3 * GB, total=16 * GB), 1)


class RunOrderTests(unittest.TestCase):
    def test_the_2005_core_starts_the_armies_first_and_the_effect_packs_last(self):
        import zero_mission2
        keys = ["effects:tat2", "map:tat2", "effects:cor1", "map:cor1", "side:rep", "side:all", "common"]
        ordered = [item[0] for item in sorted(([key] for key in keys), key=zero_mission2.run_order)]
        self.assertEqual(ordered, ["side:rep", "side:all", "map:tat2", "map:cor1", "common", "effects:tat2", "effects:cor1"])


class ImportMigrationTests(unittest.TestCase):
    def test_map_charge_update_rebuilds_maps_and_their_dependents_once(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.prepare.json'
            keep = ['catalog', 'side:north', 'common', 'shell', 'hud', 'movies', 'audio:voice']
            redo = ['map:plain', 'map:ridge', 'catalog-update', 'environment', 'textures']
            path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(prepare.GAME),
                'mapImportVersion': 20, 'muzzleVersion': prepare.SIDE_EXPORT_VERSION,
                'commonVersion': prepare.COMMON_VERSION, 'done': keep + redo, 'complete': True}))
            state = prepare.State(path, installed=[], skipped=[])
            self.assertEqual(state.data['done'], keep)
            state.mark(redo[0])
            resumed = prepare.State(path, installed=[], skipped=[])
            self.assertEqual(resumed.data['done'], keep + redo[:1])
            for key in redo[1:]:
                resumed.mark(key)
            self.assertEqual(prepare.State(path, installed=[], skipped=[]).data['done'], keep + redo)

    @unittest.mock.patch.object(prepare, 'MAP_IMPORT_VERSION', 20)
    def test_generation_19_gets_just_fish_and_can_resume(self):
        import extract
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            world = root / 'maps' / 'pond'
            world.mkdir(parents=True)
            (world / 'map.json').write_bytes(b'{"missions":{}}')
            record = root / '.prepare.json'
            done = ['catalog', 'side:rep', 'common', 'map:pond', 'catalog-update', 'environment', 'textures']
            record.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(prepare.GAME),
                'mapImportVersion': 19, 'muzzleVersion': prepare.SIDE_EXPORT_VERSION,
                'commonVersion': prepare.COMMON_VERSION, 'done': done, 'complete': True}))
            fish = {'ponda': [{'texture': 'minnow', 'size': 0.8}]}
            with unittest.mock.patch.object(prepare, 'PUBLIC', root), unittest.mock.patch.object(extract, 'PUBLIC', root), \
                    unittest.mock.patch.object(extract, 'map_fish', return_value=fish), \
                    unittest.mock.patch.object(extract, 'map_archive', return_value=root / 'pond.lvl'), \
                    unittest.mock.patch.object(extract, 'read_archive', return_value=b''), \
                    unittest.mock.patch.object(extract, 'shared_archives', return_value=[]), \
                    unittest.mock.patch.object(extract, 'collect_textures', lambda _, t: t.update(Minnow=(1, 1, bytes(4)))):
                state = prepare.State(record, installed=[])
                self.assertTrue(state.upgrade_fish)
                prepare.upgrade_fish(state)
                self.assertTrue(prepare.State(record, installed=[]).upgrade_fish)
                state.save()
                resumed = prepare.State(record, installed=[])
                self.assertFalse(resumed.upgrade_fish)
                self.assertEqual(resumed.data['done'], done)
                self.assertEqual((world / 'map.json').read_bytes(), b'{"missions":{}}')
                data = json.loads((world / 'fish' / 'fish.json').read_bytes())
                self.assertEqual(data['missions'], fish)
                self.assertTrue((world / 'fish' / data['textures']['minnow']).is_file())

    def test_old_maps_are_rebuilt_without_reextracting_armies_or_audio(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.prepare.json'
            preserved = ['catalog', 'side:rep', 'shell', 'hud', 'movies', 'audio:yav1cw']
            # The shared step runs again too: it holds the vehicle crews' squad orders since generation 19.
            path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(prepare.GAME), 'addOns': prepare.add_on_names(),
                'done': preserved + ['common', 'map:yav1', 'catalog-update', 'environment', 'textures'], 'complete': True, 'muzzleVersion': prepare.SIDE_EXPORT_VERSION, 'commonVersion': prepare.COMMON_VERSION}))
            state = prepare.State(path)
            self.assertEqual(state.data['done'], preserved)
            self.assertEqual(state.data['mapImportVersion'], prepare.MAP_IMPORT_VERSION)
            state.mark('map:yav1')
            resumed = prepare.State(path)
            self.assertTrue(resumed.done('map:yav1'))

    def test_a_copy_that_moved_keeps_its_work_and_is_recorded_where_it_is_now(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.prepare.json'
            done = ['catalog', 'side:rep', 'common', 'map:yav1']
            game = Path(root) / 'new' / 'GameData' / 'Data' / '_LVL_PC'
            game.mkdir(parents=True)
            with unittest.mock.patch.object(prepare, 'GAME', game):
                for gone in (str(Path(root) / 'old' / 'GameData' / 'Data' / '_LVL_PC'),
                             'Q:\\Games\\Star Wars Battlefront\\GameData\\Data\\_LVL_PC'):
                    with self.subTest(gone=gone):
                        path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': gone, 'addOns': [],
                            'mapImportVersion': prepare.MAP_IMPORT_VERSION, 'muzzleVersion': prepare.SIDE_EXPORT_VERSION,
                            'commonVersion': prepare.COMMON_VERSION, 'done': done}))
                        state = prepare.State(path, installed=[], skipped=[])
                        self.assertEqual(state.data['done'], done)
                        state.mark('shell')
                        saved = json.loads(path.read_text())
                        self.assertEqual(saved['game'], str(game))
                        self.assertTrue(prepare.State(path, installed=[], skipped=[]).done('map:yav1'))
                # Another copy that is still there: its work is not this copy's.
                other = Path(root) / 'other'
                other.mkdir()
                path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(other), 'done': done}))
                self.assertEqual(prepare.State(path, installed=[], skipped=[]).data['done'], [])

    def test_old_muzzles_rebuild_only_side_steps(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.prepare.json'
            path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(prepare.GAME), 'addOns': prepare.add_on_names(),
                'mapImportVersion': prepare.MAP_IMPORT_VERSION, 'commonVersion': prepare.COMMON_VERSION,
                'done': ['side:rep', 'side:imp', 'map:yav1', 'audio:yav1cw', 'common']}))
            state = prepare.State(path)
            self.assertEqual(state.data['done'], ['map:yav1', 'audio:yav1cw', 'common'])
            state.mark('side:rep')
            self.assertTrue(prepare.State(path).done('side:rep'))

    def test_old_common_rebuilds_only_the_common_step(self):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / '.prepare.json'
            path.write_text(json.dumps({'version': prepare.STATE_VERSION, 'game': str(prepare.GAME), 'addOns': prepare.add_on_names(),
                'mapImportVersion': prepare.MAP_IMPORT_VERSION, 'muzzleVersion': prepare.SIDE_EXPORT_VERSION,
                'done': ['side:rep', 'common', 'shell', 'hud', 'map:yav1', 'audio:yav1cw']}))
            state = prepare.State(path)
            self.assertEqual(state.data['done'], ['side:rep', 'shell', 'hud', 'map:yav1', 'audio:yav1cw'])
            self.assertEqual(state.data['commonVersion'], prepare.COMMON_VERSION)
            state.mark('common')
            self.assertTrue(prepare.State(path).done('common'))


class SchedulerTests(unittest.TestCase):
    def run_plan(self, steps, jobs, workers=None):
        lock = threading.Lock()
        running = set()
        log = []
        finished = []
        cores = {}

        def action(key, ok=True):
            def run():
                with lock:
                    running.add(key)
                    log.append(("start", key, set(running), sum(cores[k] for k in running)))
                time.sleep(0.03)
                with lock:
                    running.discard(key)
                return ok
            return run

        plan = []
        for key, after, n, ok in steps:
            cores[key] = n
            plan.append(prepare.step(key, "core", key, 1, True, action(key, ok), after=after, cores=n))
        original = prepare.emit
        prepare.emit = lambda *a, **k: None
        try:
            prepare.run_steps(plan, jobs, lambda item, ok, started: finished.append((item[0], ok)), workers=workers)
        finally:
            prepare.emit = original
        return log, finished

    def test_needs_cores_and_extraction_limit_are_respected(self):
        log, finished = self.run_plan([
            ("catalog", (), 1, True), ("side:a", ("catalog",), 1, True), ("side:b", ("catalog",), 1, False),
            ("map:x", ("catalog",), 1, True), ("map:y", ("catalog",), 1, True), ("map:z", ("catalog",), 1, True),
            ("common", ("side:",), 1, True), ("hud", ("catalog",), 2, True), ("audio:x", ("map:x",), 2, True),
            ("textures", ("map:", "common"), 4, True),
        ], jobs=4, workers=2)
        started = [entry[1] for entry in log]
        self.assertEqual(started[0], "catalog")
        self.assertLess(started.index("side:a"), started.index("common"))
        self.assertLess(started.index("side:b"), started.index("common"))  # a failed need still counts as finished
        self.assertLess(started.index("map:x"), started.index("audio:x"))
        self.assertEqual(started[-1], "textures")
        for _, key, concurrent, busy in log:
            self.assertLessEqual(busy, 4, (key, concurrent))
            self.assertLessEqual(sum(1 for k in concurrent if prepare.batch_of(k)), 2, (key, concurrent))
            if key == "common":
                self.assertFalse({"side:a", "side:b"} & concurrent)
            if key == "textures":
                self.assertEqual(concurrent, {"textures"})
        self.assertEqual(sorted(finished), sorted([(k, k != "side:b") for k in started]))

    def test_a_need_nothing_meets_does_not_stop_the_run(self):
        log, finished = self.run_plan([("a", ("ghost",), 1, True), ("b", ("a",), 1, True)], jobs=2)
        self.assertEqual([entry[1] for entry in log], ["a", "b"])
        self.assertEqual(finished, [("a", True), ("b", True)])

    def test_a_full_drive_stops_the_run_at_the_first_step_that_says_so(self):
        """Every later step failed on it too, one after the other for minutes. Another failure stops nothing."""
        full = prepare.Ran(False, ["OSError: [Errno 28] No space left on device: 'x'"])

        def run(first, *, told=None, **options):
            ended = []

            def finish(item, result, started):
                ended.append(item[0])
                return told if item[0] == "a" else None

            def fails():
                if isinstance(first, Exception):
                    raise first
                return first
            plan = [prepare.step("a", "core", "a", 1, True, fails), prepare.step("b", "core", "b", 1, True, lambda: True),
                    prepare.step("c", "core", "c", 1, True, lambda: True, after=("a",))]
            with unittest.mock.patch.object(prepare, "emit"), unittest.mock.patch.object(prepare, "say"):
                try:
                    prepare.run_steps(plan, 1, finish, **options)
                except OSError as error:
                    return ended, prepare.plainly(error, "preparing the game")
            return ended, None

        for reason in (full, OSError(28, "No space left on device"), prepare.Ran(False, ["[WinError 112] There is not enough space on the disk"])):
            ended, message = run(reason, stop_when_full=True)
            self.assertEqual(ended, ["a"])
            self.assertIn("No space left on device", message)
            self.assertIn("Check that the drive has free space", message)
        # What a step wrote did not fit when it was installed.
        self.assertEqual(run(True, told=full, stop_when_full=True)[0], ["a"])
        self.assertEqual(run(full), (["a", "b", "c"], None))
        # Next to nothing is left and the step cannot say why it failed.
        broken = prepare.Ran(False, ["soundfile.LibsndfileError: System error."])
        with unittest.mock.patch.object(prepare.shutil, "disk_usage", return_value=unittest.mock.Mock(free=1024)):
            self.assertEqual(run(broken, stop_when_full=True)[0], ["a"])
            self.assertEqual(run(True, stop_when_full=True), (["a", "b", "c"], None))
        # An encoder's words stay with the result, however much its tool says after them.
        with tempfile.TemporaryDirectory() as directory, unittest.mock.patch.object(prepare, "TOOLS", Path(directory)), \
                unittest.mock.patch.object(prepare, "say"):
            (Path(directory) / "tool.py").write_text("print('No space left on device')\nfor n in range(30): print(n)\nraise SystemExit(1)\n")
            result = prepare.run_tool("tool.py")
        self.assertTrue(prepare.drive_full(result))
        self.assertEqual(prepare.why(result), "29")
        self.assertEqual(run(prepare.Ran(False, ["ValueError: broken"]), stop_when_full=True), (["a", "b", "c"], None))

    def test_the_run_and_its_tools_end_soon_after_the_program_that_asked_for_it(self):
        """A client that crashed left its tools at work, with the folder's lock held."""
        worker = "import sys, time; print('working', flush=True); time.sleep(120)"
        with tempfile.TemporaryDirectory() as directory:
            lock = Path(directory) / ".prepare.lock"
            tool = ("import subprocess, sys, time\n"
                    f"sys.path.insert(0, {str(prepare.TOOLS)!r})\n"
                    "import prepare\n"
                    "def work(jobs):\n"
                    f"    held = prepare.hold_lock({str(lock)!r})\n"
                    f"    subprocess.Popen([sys.executable, '-c', {worker!r}], stdout=sys.stdout)\n"
                    "    time.sleep(120)\n"
                    "prepare.check_install = work\n"
                    "sys.argv = ['prepare.py', '--check']\n"
                    "prepare.main()\n")
            client = ("import os, subprocess, sys, time\n"
                      f"subprocess.Popen([sys.executable, '-c', {tool!r}], stdout=sys.stdout, stdin=subprocess.DEVNULL,\n"
                      "                 env=dict(os.environ, BFE_CLIENT_PID=str(os.getpid())),\n"
                      "                 **({'process_group': 0} if sys.version_info >= (3, 11) else\n"
                      "                    {'preexec_fn': os.setpgrp} if os.name == 'posix' else {}))\n"
                      "time.sleep(120)\n")
            program = subprocess.Popen([sys.executable, "-c", client], stdout=subprocess.PIPE, text=True)
            try:
                for line in program.stdout:
                    if line.strip() == "working":
                        break
                self.assertIsNone(prepare.hold_lock(lock))
                time.sleep(1.5)  # nothing ends while the program is there
                self.assertIsNone(prepare.hold_lock(lock))
            finally:
                program.kill()
            # The output ends when the last of the three does.
            program.communicate(timeout=20)
            # Windows lets go of a lock some time after its process is gone.
            deadline = time.monotonic() + 10
            while (held := prepare.hold_lock(lock)) is None and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertIsNotNone(held)
            held.close()

    def test_satisfied(self):
        self.assertTrue(prepare.satisfied("map:", {"side:a"}))
        self.assertFalse(prepare.satisfied("map:", {"map:a"}))
        self.assertFalse(prepare.satisfied("common", {"common"}))
        self.assertTrue(prepare.satisfied("map:nab2", {"map:bes1"}))

    def test_a_tools_progress_goes_on_as_its_steps(self):
        """A tool a step runs is asked for its progress; its @@ progress lines
        become running step events of that step, the rest passes through, and
        a tool run outside a step is not asked."""
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "tool.py").write_text(
                "import os\n"
                "print('asked' if os.environ.get('BFE_STEP_PROGRESS') else 'not asked')\n"
                "print('@@{\"event\": \"progress\", \"progress\": 0.25}')\n"
                "print('@@{\"event\": \"progress\", \"progress\": \"x\"}')\n")
            events, lines = [], []
            with patch.object(prepare, "TOOLS", Path(directory)), \
                    patch.object(prepare, "emit", lambda kind, **fields: events.append((kind, fields))), \
                    patch.object(prepare, "say", lines.append):
                plan = [prepare.step("audio:x", "extra", "Enhancing sound: x", 6, True, lambda: prepare.run_tool("tool.py"))]
                prepare.run_steps(plan, 2, lambda item, ok, started: None)
                prepare.run_tool("tool.py")
        progress = [fields for kind, fields in events if fields.get("status") == "running"]
        self.assertEqual(progress, [dict(key="audio:x", label="Enhancing sound: x", phase="extra", weight=6,
                                         status="running", progress=0.25)])
        self.assertEqual([line for line in lines if not line.startswith("$")],
                         ["asked", '@@{"event": "progress", "progress": "x"}', "not asked",
                          '@@{"event": "progress", "progress": 0.25}', '@@{"event": "progress", "progress": "x"}'])
        self.assertIsNone(prepare.progress_of("samples 12 made"))
        self.assertEqual(prepare.progress_of('@@{"event": "progress", "progress": 1.5}'), 1.)

    def test_missing_step_outputs_flags_absent_or_empty_files(self):
        import json
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # Catalog / shell missing -> flagged; present with maps -> ok.
            self.assertTrue(prepare.missing_step_outputs("catalog", root))
            (root / "common" / "shell").mkdir(parents=True)
            (root / "common" / "shell" / "shell.json").write_text(json.dumps({"maps": [{"id": "zz1"}]}))
            self.assertFalse(prepare.missing_step_outputs("catalog", root))
            # Common missing -> flagged; valid JSON -> ok.
            self.assertTrue(prepare.missing_step_outputs("common", root))
            (root / "common" / "common.json").write_text("{}")
            self.assertFalse(prepare.missing_step_outputs("common", root))
            # Side missing or empty units -> flagged; non-empty units -> ok.
            self.assertTrue(prepare.missing_step_outputs("side:qq", root))
            (root / "sides" / "qq").mkdir(parents=True)
            (root / "sides" / "qq" / "units.json").write_text(json.dumps({"units": []}))
            self.assertTrue(prepare.missing_step_outputs("side:qq", root))
            (root / "sides" / "qq" / "units.json").write_text(json.dumps({"units": ["qq_trooper"]}))
            self.assertFalse(prepare.missing_step_outputs("side:qq", root))
            # Map missing geom.bin or empty -> flagged; both non-empty -> ok.
            self.assertTrue(prepare.missing_step_outputs("map:zz1", root))
            (root / "maps" / "zz1").mkdir(parents=True)
            (root / "maps" / "zz1" / "map.json").write_text("{}")
            (root / "maps" / "zz1" / "geom.bin").write_bytes(b"")
            self.assertTrue(prepare.missing_step_outputs("map:zz1", root))
            (root / "maps" / "zz1" / "geom.bin").write_bytes(b"mesh")
            self.assertFalse(prepare.missing_step_outputs("map:zz1", root))
            # Enhanced audio manifest missing -> flagged; non-empty -> ok.
            self.assertTrue(prepare.missing_step_outputs("audio:zz1a", root))
            (root / "audio" / "enhanced" / "zz1a").mkdir(parents=True)
            (root / "audio" / "enhanced" / "zz1a" / "manifest.json").write_text("{}")
            self.assertFalse(prepare.missing_step_outputs("audio:zz1a", root))


if __name__ == "__main__":
    unittest.main()
