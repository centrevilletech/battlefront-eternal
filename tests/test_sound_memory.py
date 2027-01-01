"""The Enhanced sound stage stays within the memory a computer has free."""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import zero_memory  # noqa: E402

AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "soundfile", "soxr", "scipy"))
MB = zero_memory.MB
GB = zero_memory.GB


class Tally:
    """Counts the cost of the items running at once, and the most it reached."""

    def __init__(self, cost, pause=0.02):
        self.cost, self.now, self.most, self.order, self.pause = cost, 0, 0, [], pause
        self.lock = threading.Lock()
        self.times = {}

    def __call__(self, item):
        with self.lock:
            self.now += self.cost(item)
            self.most = max(self.most, self.now)
            self.order.append(item)
            started = time.monotonic()
        time.sleep(item[1] if isinstance(item, tuple) else self.pause)
        with self.lock:
            self.now -= self.cost(item)
            self.times[item] = (started, time.monotonic())
        return item * 10 if isinstance(item, int) else item


class Group:
    """A group of items for run_groups (a battle's sound): an item's cost is its number (or its
    tuple's first) in MB, 1 MB for anything else."""

    def __init__(self, items, work, again=lambda item, result: False, key=None):
        self.items, self.work, self.again = list(items), work, again
        self.results, self.finished = [], False
        if key is not None:
            self.key = key

    def cost(self, item):
        number = item[0] if isinstance(item, tuple) else item
        return number * MB if isinstance(number, int) else MB

    def task(self, item):
        return self.work, item

    def done(self, item, result):
        if self.again(item, result):
            return True
        self.results.append(result)
        return False

    def finish(self):
        self.finished = True


def run_groups(groups, limit, *, free=lambda: None, keep=0, workers=4, later=()):
    """The groups through a thread pool (later: groups that arrive on the following asks); (group,
    error) as each ended."""
    arriving = [list(groups), *[[group] for group in later]]
    ended = []
    with ThreadPoolExecutor(workers) as pool:
        zero_memory.run_groups(pool, lambda block: arriving.pop(0) if arriving else None,
                               lambda group, error: ended.append((group, error)), limit * MB, most=workers,
                               free=free, keep=keep, poll=0.01)
    return ended


class RunGroupsTests(unittest.TestCase):
    def test_items_running_together_never_pass_the_limit(self):
        items = [900, 700, 600, 400, 300, 300, 200, 100, 100, 100]
        tally = Tally(lambda n: n)
        group = Group(items, tally)
        self.assertEqual(run_groups([group], 1000), [(group, None)])
        self.assertLessEqual(tally.most, 1000)
        self.assertEqual(sorted(group.results), sorted(n * 10 for n in items))
        self.assertEqual(tally.order[0], 900)
        self.assertTrue(group.finished)

    def test_an_item_over_the_limit_runs_by_itself(self):
        tally = Tally(lambda n: n)
        group = Group([3000, 50, 50], tally)
        run_groups([group], 1000)
        self.assertEqual(len(group.results), 3)
        self.assertEqual(tally.most, 3000)

    def test_items_start_in_their_order(self):
        tally = Tally(lambda n: n)
        run_groups([Group([500, 500, 100, 100], tally)], 600, workers=1)
        self.assertEqual(tally.order, [500, 500, 100, 100])

    def test_small_items_run_beside_a_large_one_that_waits(self):
        tally = Tally(lambda item: item[0])
        long, large = (1000, 0.3), (1500, 0.05)
        small = [(100, 0.02 + i / 1000) for i in range(3)]
        group = Group([long, large, *small], tally)
        run_groups([group], 2000, workers=4)
        self.assertLessEqual(tally.most, 2000)
        # The small ones started while the large one waited for the long one to end.
        self.assertTrue(all(tally.times[item][0] < tally.times[long][1] for item in small))
        self.assertGreaterEqual(tally.times[large][0], tally.times[long][1] - 0.01)

    def test_an_item_waiting_for_memory_is_not_left_behind_the_queue(self):
        tally = Tally(lambda item: item[0])
        long, large = (1000, 0.3), (1500, 0.02)
        small = [(100, 0.05 + i / 10000) for i in range(60)]
        group = Group([long, large, *small], tally)
        run_groups([group], 2000, workers=4)
        self.assertLessEqual(tally.most, 2000)
        # Only the room it leaves (500 MB) went to the small ones, so it started once the long one ended.
        self.assertLess(tally.times[large][0], tally.times[long][1] + 0.1)
        self.assertLess(tally.order.index(large), len(tally.order) - 30)

    def test_what_is_free_now_holds_the_next_item_back(self):
        # The limit would take three at once, but the computer has room for one more beside a reserve.
        free = mock.Mock(return_value=700 * MB)
        tally = Tally(lambda n: n)
        group = Group([500, 500, 500], tally)
        run_groups([group], 2000, free=free, keep=300 * MB)
        self.assertEqual(len(group.results), 3)
        self.assertEqual(tally.most, 500)
        free.assert_called()

    def test_a_failing_item_fails_its_own_group_only(self):
        def work(n):
            if n == 2:
                raise ValueError("bad bank")
            return n
        failing, fine = Group([1, 2, 3], work), Group([4, 5], work)
        ended = dict(run_groups([failing, fine], 10 * GB, workers=1))
        self.assertIsInstance(ended[failing], ValueError)
        self.assertFalse(failing.finished)
        self.assertEqual(failing.results, [1])
        self.assertIsNone(ended[fine])
        self.assertEqual((fine.results, fine.finished), ([4, 5], True))

    def test_the_next_groups_first_items_run_beside_the_last_ones_before(self):
        tally = Tally(lambda item: item[0])
        first = Group([(1, 0.3), (1, 0.01)], tally)
        second = Group([(1, 0.02), (1, 0.03)], tally)
        run_groups([first, second], 10 * GB, workers=2)
        long_end = tally.times[(1, 0.3)][1]
        self.assertLess(tally.times[(1, 0.02)][0], long_end, "the second group waited for the first one's tail")
        self.assertTrue(first.finished and second.finished)

    def test_groups_that_come_later_join_the_queue(self):
        tally = Tally(lambda n: n)
        early, late = Group([1, 2], tally), Group([3], tally)
        # One worker: the groups end in the order their items ran, however slow the computer is.
        ended = run_groups([early], GB, workers=1, later=[late])
        self.assertEqual([group for group, _ in ended], [early, late])
        self.assertEqual(late.results, [30])

    def test_a_group_ends_before_the_run_waits_for_the_next(self):
        group = Group([1], lambda n: n)
        ended, asks = [], []

        def arrivals(block):
            asks.append(block)
            if len(asks) == 1:
                return [group]
            if block:
                # Waiting for the next group (the preparation hands it over once this one ended).
                self.assertEqual(ended, [group], "waited for the next group before ending the one in hand")
                return None
            return []
        with ThreadPoolExecutor(1) as pool:
            zero_memory.run_groups(pool, arrivals, lambda done, error: ended.append(done), GB, most=1,
                                   free=lambda: None, keep=0, poll=0.01)
        self.assertEqual(ended, [group])
        self.assertIn(True, asks)

    def test_a_group_with_nothing_left_to_make_ends_at_once(self):
        empty = Group([], lambda n: n)
        self.assertEqual(run_groups([empty], GB), [(empty, None)])
        self.assertTrue(empty.finished)

    def test_an_item_handed_back_runs_again_after_the_rest(self):
        tries = {}

        def again(item, result):
            tries[item] = tries.get(item, 0) + 1
            return item == "b" and tries[item] == 1
        tally = Tally(lambda item: 1)
        group = Group(["a", "b", "c"], tally, again)
        run_groups([group], GB, workers=1)
        self.assertEqual(tally.order, ["a", "b", "c", "b"])
        self.assertEqual(group.results, ["a", "c", "b"])

    def test_an_item_two_groups_share_is_made_once_for_both(self):
        tally = Tally(lambda item: 1)
        shared = lambda item: item if item.startswith("vo") else None  # noqa: E731
        first = Group(["vo1", "music1"], tally, key=shared)
        second = Group(["vo1", "music2"], tally, key=shared)
        ended = run_groups([first, second], GB, workers=2)
        self.assertEqual(sorted(tally.order), ["music1", "music2", "vo1"])
        self.assertEqual(sorted(second.results), ["music2", "vo1"])
        self.assertEqual({group for group, error in ended if error is None}, {first, second})

    def test_a_shared_item_whose_group_failed_is_made_for_the_next(self):
        def work(item):
            if item == "bad":
                raise ValueError("bad bank")
            time.sleep(0.02)
            return item
        shared = lambda item: item if item.startswith("vo") else None  # noqa: E731
        failing = Group(["bad", "vo1"], work, key=shared)
        fine = Group(["vo1"], work, key=shared)
        ended = dict(run_groups([failing, fine], GB, workers=1))
        self.assertIsInstance(ended[failing], ValueError)
        self.assertIsNone(ended[fine])
        self.assertEqual(fine.results, ["vo1"])

    def test_the_log_learns_how_long_items_waited_for_memory_and_why(self):
        # Room for one item beside the reserve: the second waits for the free memory, not the limit.
        tally = Tally(lambda item: item[0])
        group = Group([(500, 0.2), (500, 0.2)], tally)
        run_groups([group], 2000, free=lambda: 700 * MB, keep=300 * MB)
        self.assertEqual(tally.most, 500)
        self.assertGreater(group.held, 0.1)
        self.assertAlmostEqual(group.held_free, group.held)
        # The limit holds it back: the free memory is not the cause.
        limited = Group([(500, 0.2), (500, 0.2)], Tally(lambda item: item[0]))
        run_groups([limited], 600)
        self.assertGreater(limited.held, 0.1)
        self.assertEqual(limited.held_free, 0.)

    def test_every_run_of_an_item_is_counted_once_but_not_for_a_group_that_shares_it(self):
        spent = []
        shared = lambda item: item if item.startswith("vo") else None  # noqa: E731
        first = Group(["vo1", "music1"], Tally(lambda item: 1), key=shared)
        second = Group(["vo1"], first.work, key=shared)
        first.spent = lambda item, result: spent.append(("first", item))
        second.spent = lambda item, result: spent.append(("second", item))
        run_groups([first, second], GB, workers=2)
        self.assertEqual(sorted(spent), [("first", "music1"), ("first", "vo1")])
        self.assertEqual(second.results, ["vo1"])

    def test_a_tight_plan_still_runs_a_few_items_while_the_memory_free_keeps_the_reserve(self):
        # A tight plan: 256 MB planned, items of 160 MB and more: one at a time before.
        tally = Tally(lambda item: item[0])
        group = Group([(170, 0.1)] * 9, tally)
        with ThreadPoolExecutor(4) as pool:
            zero_memory.run_groups(pool, lambda block, given=[[group]]: given.pop() if given else None,
                                   lambda group, error: None, 256 * MB, most=4, free=lambda: 3 * GB - tally.now * MB, keep=2 * GB,
                                   poll=0.01, least=3)
        self.assertEqual(tally.most, 3 * 170)
        # Where the memory free does not keep the reserve after a second, one at a time still.
        tally = Tally(lambda item: item[0])
        group = Group([(170, 0.05)] * 3, tally)
        with ThreadPoolExecutor(4) as pool:
            zero_memory.run_groups(pool, lambda block, given=[[group]]: given.pop() if given else None,
                                   lambda group, error: None, 256 * MB, most=4, free=lambda: (2348 - tally.now) * MB,
                                   keep=2 * GB, poll=0.01, least=3)
        self.assertEqual(tally.most, 170)

    def test_a_limit_planned_while_memory_was_short_widens_as_it_frees_up(self):
        tally = Tally(lambda item: item[0])
        group = Group([(500, 0.15)] * 4, tally)
        asked = []

        def grow(used):
            asked.append(used)
            return 2000 * MB if len(asked) > 1 else 500 * MB
        with ThreadPoolExecutor(4) as pool:
            zero_memory.run_groups(pool, lambda block, given=[[group]]: given.pop() if given else None,
                                   lambda group, error: None, 500 * MB, most=4, free=lambda: None, keep=0, poll=0.01,
                                   grow=grow, regrow=0.)
        self.assertEqual(len(group.results), 4)
        self.assertGreaterEqual(tally.most, 1500)
        self.assertEqual(asked[0], 0)

    def test_a_stage_that_runs_says_so_about_every_interval(self):
        states = []
        group = Group([(1, 0.25)] * 4, Tally(lambda item: 1))
        with ThreadPoolExecutor(2) as pool:
            zero_memory.run_groups(pool, lambda block, given=[[group]]: given.pop() if given else None,
                                   lambda group, error: None, GB, most=2, free=lambda: 3 * GB, keep=0, poll=0.01,
                                   report=states.append, every=0.1)
        self.assertGreaterEqual(len(states), 2)
        self.assertEqual(states[0]["groups"], 1)
        self.assertEqual((states[0]["free"], states[0]["lowest"]), (3 * GB, 3 * GB))
        self.assertTrue(all(state["running"] <= 2 and state["idle"] < 1 for state in states))

    def test_a_lost_worker_fails_every_group_in_hand(self):
        from concurrent.futures.process import BrokenProcessPool

        def work(n):
            if n == 2:
                raise BrokenProcessPool("a worker was terminated abruptly")
            return n
        one, two = Group([1, 2], work), Group([3], work)
        ended = []
        with ThreadPoolExecutor(1) as pool, self.assertRaises(BrokenProcessPool):
            zero_memory.run_groups(pool, lambda block, given=[[one, two]]: given.pop() if given else None,
                                   lambda group, error: ended.append((group, error)), GB, most=1, free=lambda: None,
                                   keep=0)
        self.assertEqual({group for group, _ in ended}, {one, two})
        self.assertTrue(all(isinstance(error, BrokenProcessPool) for _, error in ended))


class MemoryFactsTests(unittest.TestCase):
    def test_windows_limits_free_ram_by_remaining_commit(self):
        import ctypes

        for available, commit in [(40, 6), (12, 36), (40, 0)]:
            def report(status):
                status._obj.ullTotalPhys = 64 * GB
                status._obj.ullAvailPhys = available * GB
                status._obj.ullAvailPageFile = commit * GB
                return 1

            with mock.patch.object(ctypes, "windll", create=True) as windll:
                windll.kernel32.GlobalMemoryStatusEx.side_effect = report
                self.assertEqual(zero_memory._windows(), (64 * GB, min(available, commit) * GB))

    def test_the_memory_installed_is_never_more_than_the_limit_the_app_runs_in(self):
        for total, limit, expected in [(16 * GB, 4 * GB, 4 * GB), (4 * GB, 16 * GB, 4 * GB), (8 * GB, None, 8 * GB), (None, None, None)]:
            with (mock.patch.object(sys, "platform", "linux"), mock.patch.object(zero_memory, "memory", return_value=(total, None)),
                  mock.patch.object(zero_memory, "_cgroup_room", return_value=limit)):
                self.assertEqual(zero_memory.installed(), expected)

    def test_the_tightest_cgroup_limit_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "cgroup"
            app = root / "user.slice" / "app.scope"
            app.mkdir(parents=True)
            (root / "user.slice" / "memory.max").write_text("max\n")
            (root / "user.slice" / "memory.current").write_text(f"{9 * GB}\n")
            (app / "memory.max").write_text(f"{12 * GB}\n")
            (app / "memory.current").write_text(f"{5 * GB}\n")
            proc = Path(directory) / "cgroup-of-self"
            proc.write_text("0::/user.slice/app.scope\n")
            self.assertEqual(zero_memory._cgroup_room(proc, root), 7 * GB)
            (root / "user.slice" / "memory.max").write_text(f"{11 * GB}\n")
            self.assertEqual(zero_memory._cgroup_room(proc, root), 2 * GB)
            proc.write_text("0::/\n")
            self.assertIsNone(zero_memory._cgroup_room(proc, root))

    def test_the_budget_keeps_a_reserve_and_a_floor(self):
        self.assertEqual(zero_memory.budget(free=12 * GB, total=16 * GB), 10 * GB)
        self.assertEqual(zero_memory.budget(free=3 * GB, total=4 * GB), 2 * GB)
        self.assertEqual(zero_memory.budget(free=1 * GB, total=8 * GB), 512 * MB)

    def test_garbage_in_cycles_is_given_back(self):
        import gc
        import weakref

        class Node:
            pass
        node = Node()
        node.me = node  # a cycle only the collector frees
        alive = weakref.ref(node)
        del node
        gc.disable()
        try:
            zero_memory.give_back()
        finally:
            gc.enable()
        self.assertIsNone(alive())

    def test_the_width_reads_the_desktop_apps_choice(self):
        for value, width in (("0.5", 0.5), ("1", 1.0), ("3", 1.0), ("0", 1.0), ("-1", 1.0), ("half", 1.0)):
            with mock.patch.dict(os.environ, {"BFE_SOUND_WIDTH": value}):
                self.assertEqual(zero_memory.width(), width)


class SoundPlanTests(unittest.TestCase):
    def setUp(self):
        import prepare
        self.prepare = prepare

    def test_an_8_core_16_gb_computer_plans_within_2_gb(self):
        self.assertEqual(self.prepare.ceiling(8), 2 * GB)
        self.assertEqual(self.prepare.ceiling(2), int(1.5 * GB))
        # One service, all eight cores' workers, its items admitted within 2 GB.
        self.assertEqual(self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=1, held=0), (8, 2 * GB))

    def test_a_4_gb_computer_still_runs_the_sound(self):
        workers, memory = self.prepare.sound_plan(4, free=int(2.2 * GB), total=4 * GB, width=1, held=0)
        self.assertEqual(workers, 3)  # a core left for the desktop
        self.assertLessEqual(memory, int(1.2 * GB))

    def test_a_small_computer_keeps_a_core_for_the_desktop_and_a_large_one_uses_them_all(self):
        plan = lambda jobs: self.prepare.sound_plan(jobs, free=11 * GB, total=16 * GB, width=1, held=0)[0]  # noqa: E731
        self.assertEqual([plan(jobs) for jobs in (1, 2, 4, 6, 12)], [1, 1, 3, 6, 12])

    def test_the_sound_service_runs_below_normal_priority_on_windows(self):
        stage = self.prepare.SoundStage(4)
        with mock.patch.object(self.prepare.subprocess, "Popen") as popen, mock.patch.object(self.prepare, "say"):
            stage.start(3, GB)
        expected = getattr(subprocess, "BELOW_NORMAL_PRIORITY_CLASS", 0) if os.name == "nt" else 0
        self.assertEqual(popen.call_args.kwargs["creationflags"], expected)
        if os.name == "nt":
            self.assertNotEqual(expected, 0)

    def test_what_is_held_beside_the_sound_comes_off_its_memory(self):
        # The preparation's own memory and the sound process's: the ceiling holds for all of it.
        self.assertEqual(self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=1, held=512 * MB),
                         (8, int(1.5 * GB)))
        self.assertGreater(self.prepare.zero_memory.own_private(fallback=0), 0)

    def test_a_plan_made_while_memory_was_short_may_widen_to_the_ceiling(self):
        # A computer short of memory: 12 cores, 2.6 GB free of 16 GB beside the textures: 256 MB now,
        # the ceiling's 3 GB once memory frees up.
        # Its own 240 MB are already gone from the 2.6 GB free: only the service's 160 MB come off it.
        self.assertEqual(self.prepare.sound_plan(12, free=int(2.6 * GB), total=16 * GB, width=1, held=400 * MB),
                         (12, int(2.6 * GB) - 2 * GB - 160 * MB))
        self.assertEqual(self.prepare.sound_most(12, width=1, held=0), 3 * GB)
        self.assertEqual(self.prepare.sound_most(12, width=0.5, held=0), int(1.5 * GB))
        stage = self.prepare.SoundStage(12)
        stage.most = 3 * GB
        with mock.patch.object(self.prepare.subprocess, "Popen") as popen, mock.patch.object(self.prepare, "say"):
            stage.start(12, 256 * MB)
        command = popen.call_args[0][0]
        self.assertEqual(command[command.index("--memory-mb") + 1], "256")
        self.assertEqual(command[command.index("--memory-most-mb") + 1], "3072")
        self.assertNotIn("--least", command)
        # Narrowed after memory ran out: nothing past the plan.
        stage.share = 2
        with mock.patch.object(self.prepare.subprocess, "Popen") as popen, mock.patch.object(self.prepare, "say"):
            stage.start(6, 256 * MB)
        command = popen.call_args[0][0]
        self.assertEqual(command[command.index("--least") + 1], "1")

    def test_many_cores_plan_within_their_ceiling(self):
        self.assertEqual(self.prepare.sound_plan(24, free=13 * GB, total=16 * GB, width=1, held=0), (24, 6 * GB))

    def test_only_sound_borrows_spare_memory_after_the_reserve(self):
        for total, free, limits_mb in [
            (8, 8, (1536, 2048, 6144)),
            (16, 16, (1536, 2048, 6144)),
            (32, 18, (1536, 2048, 6144)),
            (32, 19, (2048, 2560, 6656)),
            (32, 24, (2048, 4096, 9216)),
            (64, 20, (1536, 2048, 6144)),
            (64, 40, (2048, 4096, 12288)),
        ]:
            for jobs, limit in zip((4, 8, 24), limits_mb):
                with self.subTest(total=total, free=free, jobs=jobs):
                    plan = self.prepare.sound_plan(jobs, free * GB, total * GB, width=1, held=0)
                    self.assertEqual(plan, (3 if jobs == 4 else jobs, limit * MB))
                    self.assertEqual(self.prepare.tool_budget(jobs, free * GB, total * GB), self.prepare.ceiling(jobs))

    def test_sound_growth_is_bounded_and_still_counts_held_memory_and_backoff(self):
        for width in (1, 0.5, 0.25):
            self.assertEqual(self.prepare.sound_plan(24, 40 * GB, 64 * GB, width=width, held=GB),
                             (int(24 * width), int(11 * GB * width)))
        self.assertEqual(self.prepare.sound_plan(32, 90 * GB, 128 * GB, width=1, held=0), (32, 12 * GB))
        with mock.patch.object(zero_memory, "available", return_value=None):
            self.assertEqual(self.prepare.sound_plan(8, total=64 * GB, width=1, held=0), (8, 2 * GB))
        with mock.patch.object(zero_memory, "available", return_value=9 * GB):
            self.assertEqual(self.prepare.sound_plan(24, total=64 * GB, width=1, held=0), (24, GB))

    def test_a_narrower_width_halves_the_memory_and_the_workers(self):
        self.assertEqual(self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=0.5, held=0), (4, GB))
        self.assertEqual(self.prepare.sound_plan(2, free=1 * GB, total=4 * GB, width=0.25, held=0), (1, 256 * MB))

    def test_extractions_side_by_side_follow_the_memory(self):
        with mock.patch.object(self.prepare.zero_family, "is_swbf2", return_value=True):
            self.assertEqual(self.prepare.extraction_workers(8, free=11 * GB, total=16 * GB), 5)
            self.assertEqual(self.prepare.extraction_workers(4, free=int(2.2 * GB), total=4 * GB), 3)
        with mock.patch.object(self.prepare.zero_family, "is_swbf2", return_value=False):
            self.assertEqual(self.prepare.extraction_workers(8, free=11 * GB, total=16 * GB), 4)
            self.assertEqual(self.prepare.extraction_workers(24, free=40 * GB, total=64 * GB), 6)
            self.assertEqual(self.prepare.extraction_workers(1, free=GB, total=4 * GB), 1)

    def test_no_more_sound_steps_run_together_than_the_plan_allows(self):
        running, most, lock = [0], [0], threading.Lock()

        def sound():
            with lock:
                running[0] += 1
                most[0] = max(most[0], running[0])
            time.sleep(0.03)
            with lock:
                running[0] -= 1
            return True
        steps = [self.prepare.step(f"audio:b{i}", "extra", "b", 1, True, sound, cores=2, group=("sound", lambda: 1))
                 for i in range(4)]
        ended = []
        with mock.patch.object(self.prepare, "emit"):
            self.prepare.run_steps(steps, 8, lambda item, ok, started: ended.append(item[0]))
        self.assertEqual(most[0], 1)
        self.assertEqual(len(ended), 4)

    def test_the_stream_session_lives_in_the_content_folder(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.prepare.stream_session(root) as session:
                self.assertEqual(Path(session).parent, root / ".locks")
                self.assertTrue(Path(session).name.startswith("streams-"))
            left = root / ".locks" / "streams-abcd1234"
            left.mkdir()
            (left / "choices.json").write_text("{}")
            kept = root / ".locks" / "products-abcd1234"
            kept.mkdir()
            (root / ".locks" / "audio-index.lock").write_bytes(b"")
            self.prepare.clear_stream_sessions(root)
            self.assertFalse(left.exists())
            self.assertTrue(kept.is_dir() and (root / ".locks" / "audio-index.lock").exists())


# A stand-in for enhance_audio.py --serve, speaking its protocol: a battle named lost* loses the
# service the first time (as a worker the system ended does), bad* fails, the rest are made.
FAKE_SERVICE = r'''
import json, os, sys
marker = sys.argv[1]
for line in sys.stdin:
    battle = json.loads(line)["battle"]
    print("@@" + json.dumps({"event": "progress", "battle": battle, "progress": 0.5}), flush=True)
    if battle.startswith("lost") and not os.path.exists(marker):
        open(marker, "w").close()
        print("@@" + json.dumps({"event": "battle", "battle": battle, "ok": False,
                                 "tail": ["concurrent.futures.process.BrokenProcessPool: terminated abruptly"]}), flush=True)
        sys.exit(1)
    ok = not battle.startswith("bad")
    if battle == "bad2cw":
        print("[out#0/opus] Error closing file: No space left on device", flush=True)
    print(f"[{battle}] wrote it", flush=True)
    print("@@" + json.dumps({"event": "battle", "battle": battle, "ok": ok, "tail": [] if ok else ["bad bank"]}), flush=True)
'''


class SoundImportTests(unittest.TestCase):
    def test_preparation_children_default_to_one_library_thread_and_keep_overrides(self):
        import prepare
        names = ("OPENBLAS_NUM_THREADS", "OMP_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS")

        def check(_jobs):
            # A fresh interpreter inherits the same environment as prewarm and the sound service.
            probe = "import json, os, sys; print(json.dumps([os.environ.get(k) for k in sys.argv[1:]]))"
            return {"ok": True, "threads": json.loads(subprocess.check_output([sys.executable, "-c", probe, *names]))}

        for overrides in ({}, dict(zip(names, ("2", "3", "4", "5")))):
            with (mock.patch.dict(os.environ), mock.patch.object(sys, "argv", ["prepare.py", "--check"]),
                  mock.patch.object(prepare, "check_install", check), mock.patch.object(prepare, "emit") as emit,
                  mock.patch.object(prepare, "describe_computer"), mock.patch.object(prepare, "say")):
                for name in names:
                    os.environ.pop(name, None)
                os.environ.update(overrides)
                self.assertEqual(prepare.main(), 0)
                emit.assert_called_once_with("check", ok=True, threads=[overrides.get(name, "1") for name in names])

    @mock.patch("multiprocessing.get_all_start_methods", return_value=["spawn"])
    def test_workers_reuse_the_run_cache_without_writing_beside_the_tools(self, _methods):
        import prepare
        with tempfile.TemporaryDirectory() as directory:
            # macOS gives a linked temporary folder, and the cache keys on the real path of the current one.
            directory = Path(directory).resolve()
            tools = directory / "tools"
            tools.mkdir()
            cache = directory / ".locks" / "pycache"
            (tools / "enhance_audio.py").write_text("def load_libraries():\n    import worker_library\n")
            (tools / "worker_library.py").write_text("ready = True\n")
            with mock.patch.object(prepare, "TOOLS", tools), mock.patch.dict(os.environ, PYTHONPYCACHEPREFIX=str(cache)):
                os.environ.pop("PYTHONDONTWRITEBYTECODE", None)
                prepare.prewarm_sound()
                self.assertTrue(list(cache.rglob("worker_library.*.pyc")))
                # A second interpreter must load both modules without compiling either source.
                worker = ("from importlib.machinery import SourceFileLoader\n"
                          "SourceFileLoader.source_to_code = None\n"
                          "import enhance_audio; enhance_audio.load_libraries()\n")
                subprocess.run([sys.executable, "-c", worker], cwd=tools, check=True)
                self.assertFalse(list(tools.rglob("*.pyc")))

    def test_prewarm_is_optional_and_skips_forked_pools(self):
        import prepare
        with mock.patch.dict(os.environ, PYTHONPYCACHEPREFIX="cache"), mock.patch.object(subprocess, "run") as run:
            with mock.patch("multiprocessing.get_all_start_methods", return_value=["fork"]):
                prepare.prewarm_sound()
                run.assert_not_called()
            with mock.patch("multiprocessing.get_all_start_methods", return_value=["spawn"]), mock.patch.object(prepare, "say"):
                run.side_effect = subprocess.CalledProcessError(2, "missing optional library")
                prepare.prewarm_sound()
                run.assert_called_once()


class SoundStageTests(unittest.TestCase):
    def setUp(self):
        import prepare
        self.prepare = prepare
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        marker = str(Path(directory.name) / "lost")
        self.events = []
        started = self.started = []

        class Stage(prepare.SoundStage):
            def start(self, workers, memory):
                started.append((workers, memory))
                return subprocess.Popen([sys.executable, "-c", FAKE_SERVICE, marker], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        self.stage = Stage(8)
        for name, value in (("say", lambda line: None), ("emit", lambda kind, **fields: self.events.append(fields)),
                            ("sound_plan", lambda jobs, **_: (8, 4 * GB))):
            patcher = mock.patch.object(prepare, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.addCleanup(self.end_service)

    def end_service(self):
        service = self.stage.service
        if service is not None:
            service.stdin.close()
            service.wait(10)

    def test_battles_go_through_one_service(self):
        self.prepare.STEP.item = ("audio:loom1cw", "extra", "Enhancing sound: loom1cw", 6)
        try:
            self.assertTrue(self.stage.run("loom1cw", "--stream-session", "s"))
        finally:
            del self.prepare.STEP.item
        self.assertTrue(self.stage.run("loom2cw"))
        self.assertEqual(self.started, [(8, 4 * GB)])
        self.assertIn({"key": "audio:loom1cw", "label": "Enhancing sound: loom1cw", "phase": "extra", "weight": 6,
                       "status": "running", "progress": 0.5}, self.events)

    def test_battles_handed_over_at_once_all_end(self):
        with mock.patch.object(self.prepare, "prewarm_sound") as warm, ThreadPoolExecutor(3) as pool:
            results = list(pool.map(self.stage.run, ["loom1cw", "loom2cw", "bad1cw"]))
        warm.assert_called_once_with()
        self.assertEqual([bool(result) for result in results], [True, True, False])
        self.assertEqual(len(self.started), 1)

    def test_a_battle_lost_to_memory_runs_again_narrower(self):
        with mock.patch.object(self.prepare, "prewarm_sound") as warm:
            self.assertTrue(self.stage.run("lost1cw"))
        warm.assert_called_once_with()
        self.assertEqual(self.started, [(8, 4 * GB), (4, 2 * GB)])

    def test_a_battle_failing_otherwise_is_not_run_again(self):
        result = self.stage.run("bad1cw")
        self.assertFalse(result)
        self.assertEqual(result.tail, ["bad bank"])
        self.assertEqual(len(self.started), 1)

    def test_a_battle_whose_encoder_found_the_drive_full_says_so(self):
        """The encoder says why in the log. The battle's own end only says that the encoder failed."""
        with mock.patch.object(self.prepare.shutil, "disk_usage", return_value=mock.Mock(free=GB)):
            self.assertFalse(self.prepare.drive_full(self.stage.run("bad1cw")))
            self.assertTrue(self.prepare.drive_full(self.stage.run("bad2cw")))

    def test_an_idle_service_ends_and_the_next_plans_again(self):
        self.stage.IDLE = 0.05
        self.assertTrue(self.stage.run("loom1cw"))
        deadline = time.time() + 5
        while self.stage.service is not None and time.time() < deadline:
            time.sleep(0.02)
        self.assertIsNone(self.stage.service)
        with mock.patch.object(self.prepare, "sound_plan", lambda jobs, **_: (8, 3 * GB)):
            self.assertTrue(self.stage.run("loom2cw"))
        self.assertEqual(self.started, [(8, 4 * GB), (8, 3 * GB)])

    def test_a_killed_sound_service_counts_as_out_of_memory(self):
        self.assertTrue(self.prepare.out_of_memory(self.prepare.Ran(False, [], -9)))
        self.assertFalse(self.prepare.out_of_memory(self.prepare.Ran(False, ["no such bank"], 1)))

@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class SameSoundTests(unittest.TestCase):
    def setUp(self):
        import enhance_audio
        self.audio = enhance_audio
        self.np = enhance_audio.np

    def reference_upmix(self, stereo, layout):
        """The upmix as it was before it was worked out in blocks: whole spectra, once per layout."""
        np, signal, RATE = self.np, self.audio.signal, self.audio.RATE
        n = 2048
        frames = stereo.shape[1]
        L, R = stereo
        hop = 512
        f, t, ZL = signal.stft(L, RATE, nperseg=n, noverlap=n - hop)
        _, _, ZR = signal.stft(R, RATE, nperseg=n, noverlap=n - hop)
        a = 0.8
        pLL = signal.lfilter([1 - a], [1, -a], np.abs(ZL) ** 2, axis=1)
        pRR = signal.lfilter([1 - a], [1, -a], np.abs(ZR) ** 2, axis=1)
        pLR = signal.lfilter([1 - a], [1, -a], ZL * np.conj(ZR), axis=1)
        coh = np.abs(pLR) / np.sqrt(pLL * pRR + 1e-20)
        amb = np.clip(1 - coh, 0, 1) ** 0.5
        direct = 1 - amb
        pan = (np.abs(ZL) - np.abs(ZR)) / (np.abs(ZL) + np.abs(ZR) + 1e-12)
        centre_share = direct * np.clip(1 - np.abs(pan), 0, 1) ** 2 * 0.5
        C = (ZL + ZR) * 0.5 * centre_share
        FL = ZL * (1 - amb) - C * 0.7071
        FR = ZR * (1 - amb) - C * 0.7071
        AL = ZL * amb
        AR = ZR * amb
        inv = lambda Z: signal.istft(Z, RATE, nperseg=n, noverlap=n - hop)[1][:frames]
        fl, fr, c, al, ar = (inv(Z) for Z in (FL, FR, C, AL, AR))
        delay = lambda x, ms: np.concatenate([np.zeros(int(ms * RATE / 1000)), x])[: len(x)]
        lfe = np.zeros_like(fl)
        if layout == "5.1":
            return np.array([fl, fr, c * 0.5, lfe, delay(al, 12) * 0.7071, delay(ar, 15) * 0.7071])
        return np.array([fl, fr, c * 0.5, lfe, delay(al, 23) * 0.5, delay(ar, 27) * 0.5, delay(al, 10) * 0.7071,
                         delay(ar, 13) * 0.7071])

    def test_the_upmix_is_the_same_to_the_bit(self):
        rng = self.np.random.default_rng(7)
        # Invented music: a chord panned left, noise on the right, three seconds at 48 kHz.
        t = self.np.arange(3 * 48000) / 48000
        left = 0.4 * self.np.sin(2 * self.np.pi * 220 * t) + 0.05 * rng.standard_normal(t.size)
        right = 0.1 * self.np.sin(2 * self.np.pi * 330 * t) + 0.2 * rng.standard_normal(t.size)
        stereo = self.np.array([left, right])
        with mock.patch.object(self.audio, "is_swbf2", return_value=False):
            parts = self.audio.upmix_parts(stereo)
            for layout in ("5.1", "7.1"):
                self.assertEqual(self.audio.upmix_layout(parts, layout).tobytes(),
                                 self.reference_upmix(stereo, layout).tobytes(), layout)

    def test_the_encoder_gets_the_same_bytes_in_pieces(self):
        rng = self.np.random.default_rng(3)
        y = rng.uniform(-1.3, 1.3, size=(6, self.audio.OPUS_CHUNK * 2 + 777))
        fed = bytearray()

        class Encoder:
            def __init__(self, cmd, **kwargs):
                self.cmd = cmd
                self.stdin = self

            def write(self, data):
                fed.extend(data)

            def close(self):
                Path(self.cmd[-1]).write_bytes(b"opus")

            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def wait(self):
                return 0
        with tempfile.TemporaryDirectory() as directory, mock.patch("subprocess.Popen", Encoder), \
                mock.patch.object(self.audio, "complete_opus", return_value=True):
            self.audio.write_opus(Path(directory) / "pulse.opus", y)
            self.assertEqual((Path(directory) / "pulse.opus").read_bytes(), b"opus")
        whole = self.np.clip(self.np.asarray(y, dtype=self.np.float32), -1, 1).T.tobytes()
        self.assertEqual(bytes(fed), whole)

    def test_a_long_music_segment_is_planned_to_need_more_than_a_short_line(self):
        index = {"channels": 2, "substreams": 1, "segments": {"long": [0, 1, 154 * 44100, 44100],
                                                               "short": [0, 1, 5 * 44100, 44100]}}
        with mock.patch.object(self.audio, "is_swbf2", return_value=True):
            with mock.patch.object(self.audio, "SURROUND", ("5.1", "7.1")):
                upmixed = self.audio.segment_bytes(index, "long", "music")
            long = self.audio.segment_bytes(index, "long", "music")
            short = self.audio.segment_bytes(index, "short", "voice")
        self.assertGreater(upmixed, 829 * MB)  # what a 154 s track with its surround copies was measured to need
        # Stereo only: a 129 s track measured 477 MB over a 100 MB idle worker, so 154 s about 670 MB.
        self.assertGreater(long, 670 * MB)
        self.assertGreater(long, 2 * short)
        self.assertLess(short, 300 * MB)


if __name__ == "__main__":
    unittest.main()


def hold_lock(root, stream, key, ready, release):
    """In a process of its own (byte-range locks are per process): hold one segment's lock."""
    import enhance_audio
    with enhance_audio.segment_lock(Path(root), stream, key):
        ready.set()
        release.wait(20)


class ServiceWorkersTests(unittest.TestCase):
    @unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
    def test_the_service_starts_no_more_workers_than_its_memory_runs_items(self):
        import enhance_audio
        # Two plans seen on players' computers: 12 cores within 256 MB keeps three (what a tight plan still runs
        # while memory is free), one once narrowed after memory ran out; 20 within 4320 MB keeps all 20.
        self.assertEqual(enhance_audio.service_workers(12, 256 * MB), 3)
        self.assertEqual(enhance_audio.service_workers(12, 256 * MB, least=1), 1)
        self.assertEqual(enhance_audio.service_workers(20, 4320 * MB), 20)
        self.assertEqual(enhance_audio.service_workers(8, 1876 * MB), 8)
        self.assertEqual(enhance_audio.service_workers(4, 0), 3)
        self.assertEqual(enhance_audio.service_workers(2, 0), 2)


class SharedWorkTests(unittest.TestCase):
    @unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
    def test_a_segment_another_job_holds_is_not_waited_for(self):
        import multiprocessing
        import enhance_audio
        context = multiprocessing.get_context("spawn")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "audio" / "enhanced"
            root.mkdir(parents=True)
            ready, release = context.Event(), context.Event()
            holder = context.Process(target=hold_lock, args=(str(root), "loom", "0xa1", ready, release))
            holder.start()
            try:
                self.assertTrue(ready.wait(20))
                raw = bytes(range(36)) * 16
                args = ("loom", "0xa1", raw, 1, 1, 0, len(raw), 24000, "effects", False, str(root))
                started = time.time()
                self.assertEqual(enhance_audio.segment_job(args, wait=False), ("loom", "0xa1", None))
                self.assertLess(time.time() - started, 5)
            finally:
                release.set()
                holder.join(20)

    @unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
    def test_shared_streams_take_the_first_battle_in_plan_order(self):
        import enhance_audio
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "audio"
            for battle, loops in (("cor1cw", ["0x1"]), ("uta1cw", [])):
                (public / battle).mkdir(parents=True)
                (public / battle / "sound.json").write_text(json.dumps({"streams": ["cw_music", f"{battle}_amb"]}))
            session = Path(directory) / "session"
            session.mkdir()
            kinds = {"cor1cw": {"cw_music": ("music", True)}, "uta1cw": {"cw_music": ("music", False)}}
            with mock.patch.object(enhance_audio, "PUBLIC", public), \
                    mock.patch.object(enhance_audio, "OUT", public / "enhanced"), \
                    mock.patch.object(enhance_audio, "stream_kinds",
                                      side_effect=lambda manifest: kinds[manifest["streams"][1][:6]]):
                enhance_audio.plan_stream_settings(session, ["cor1cw", "uta1cw"])
                # A later battle asking first still gets the planned treatment.
                self.assertEqual(enhance_audio.shared_stream_settings(session, "cw_music", ("music", False)),
                                 ("music", True))
                self.assertEqual(enhance_audio.shared_stream_settings(session, "uta1cw_amb", ("voice", False)),
                                 ("ambience", False))


class CgroupLimitTests(unittest.TestCase):
    def test_the_tightest_limit_itself_is_read_too(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "cgroup"
            app = root / "app.scope"
            app.mkdir(parents=True)
            (app / "memory.max").write_text(f"{4 * GB}\n")
            (app / "memory.current").write_text(f"{3 * GB}\n")
            proc = Path(directory) / "self"
            proc.write_text("0::/app.scope\n")
            self.assertEqual(zero_memory._cgroup_room(proc, root, limits=True), 4 * GB)
            self.assertEqual(zero_memory._cgroup_room(proc, root), GB)

    def test_a_capped_app_keeps_a_reserve_of_its_own_size(self):
        with mock.patch.object(zero_memory, "memory", return_value=(64 * GB, 40 * GB)), \
                mock.patch.object(zero_memory, "_cgroup_room", return_value=4 * GB), \
                mock.patch.object(zero_memory.sys, "platform", "linux"):
            self.assertEqual(zero_memory.reserve(), GB)

    def test_file_cache_under_a_limit_counts_as_room(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "cgroup"
            app = root / "app.scope"
            app.mkdir(parents=True)
            (app / "memory.max").write_text(f"{4 * GB}\n")
            (app / "memory.current").write_text(f"{3 * GB}\n")
            (app / "memory.stat").write_text(f"anon {GB}\nfile {2 * GB}\nshmem {GB // 2}\n")
            proc = Path(directory) / "self"
            proc.write_text("0::/app.scope\n")
            # 3 GB held, 1.5 GB of it file cache the system takes back: 2.5 GB of room.
            self.assertEqual(zero_memory._cgroup_room(proc, root), int(2.5 * GB))
