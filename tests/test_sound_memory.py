"""The Enhanced sound stage stays within the memory a computer has free."""

import importlib.util
import os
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

    def __init__(self, cost):
        self.cost, self.now, self.most, self.order = cost, 0, 0, []
        self.lock = threading.Lock()

    def __call__(self, item):
        with self.lock:
            self.now += self.cost(item)
            self.most = max(self.most, self.now)
            self.order.append(item)
        time.sleep(0.02)
        with self.lock:
            self.now -= self.cost(item)
        return item * 10


class RunWithinTests(unittest.TestCase):
    def run_items(self, items, limit, free=lambda: None, keep=0, workers=4):
        tally = Tally(lambda n: n)
        results = {}
        with ThreadPoolExecutor(workers) as pool:
            zero_memory.run_within(pool, tally, items, lambda n: n * MB, limit * MB, results.__setitem__, most=workers,
                                   free=free, keep=keep)
        return tally, results

    def test_items_running_together_never_pass_the_limit(self):
        items = [900, 700, 600, 400, 300, 300, 200, 100, 100, 100]
        tally, results = self.run_items(items, 1000)
        self.assertLessEqual(tally.most, 1000)
        self.assertEqual(results, {i: n * 10 for i, n in enumerate(items)})
        self.assertEqual(tally.order[0], 900)

    def test_an_item_over_the_limit_runs_by_itself(self):
        tally, results = self.run_items([3000, 50, 50], 1000)
        self.assertEqual(len(results), 3)
        self.assertEqual(tally.most, 3000)

    def test_items_start_in_their_order(self):
        tally, _ = self.run_items([500, 500, 100, 100], 600, workers=1)
        self.assertEqual(tally.order, [500, 500, 100, 100])

    def test_what_is_free_now_holds_the_next_item_back(self):
        # The limit would take three at once, but the computer has room for one more beside a reserve.
        free = mock.Mock(return_value=700 * MB)
        tally, results = self.run_items([500, 500, 500], 2000, free=free, keep=300 * MB)
        self.assertEqual(len(results), 3)
        self.assertEqual(tally.most, 500)
        free.assert_called()

    def test_a_failure_ends_the_run_after_the_running_items(self):
        def boom(n):
            if n == 2:
                raise MemoryError("worker lost")
            return n
        done = []
        with ThreadPoolExecutor(1) as pool, self.assertRaises(MemoryError):
            zero_memory.run_within(pool, boom, [1, 2, 3, 4], lambda n: MB, 10 * GB, lambda i, r: done.append(r),
                                   free=lambda: None, keep=0, most=1)
        self.assertEqual(done, [1])


class MemoryFactsTests(unittest.TestCase):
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

    def test_the_width_reads_the_desktop_apps_choice(self):
        for value, width in (("0.5", 0.5), ("1", 1.0), ("3", 1.0), ("0", 1.0), ("-1", 1.0), ("half", 1.0)):
            with mock.patch.dict(os.environ, {"BFE_SOUND_WIDTH": value}):
                self.assertEqual(zero_memory.width(), width)


class SoundPlanTests(unittest.TestCase):
    def setUp(self):
        import prepare
        self.prepare = prepare

    def test_a_16_gb_computer_runs_two_sound_steps_within_what_is_free(self):
        at_once, workers, each = self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=1)
        self.assertEqual((at_once, workers), (2, 4))
        self.assertLessEqual(at_once * each, 11 * GB - 2 * GB)

    def test_an_8_gb_computer_runs_one(self):
        self.assertEqual(self.prepare.sound_plan(8, free=5 * GB, total=8 * GB, width=1)[0], 1)

    def test_many_cores_do_not_raise_the_steps_past_the_memory(self):
        at_once, _, each = self.prepare.sound_plan(24, free=13 * GB, total=16 * GB, width=1)
        self.assertEqual(at_once, 3)
        self.assertGreaterEqual(each, self.prepare.SOUND_STEP_FLOOR)

    def test_a_narrower_width_halves_the_memory_and_the_workers(self):
        full = self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=1)
        half = self.prepare.sound_plan(8, free=11 * GB, total=16 * GB, width=0.5)
        self.assertEqual(half[1], 2)
        self.assertLessEqual(half[0] * half[2], full[0] * full[2] // 2 + MB)
        tiny = self.prepare.sound_plan(2, free=1 * GB, total=4 * GB, width=0.25)
        self.assertEqual(tiny[:2], (1, 1))

    def test_a_sound_step_lost_to_memory_runs_again_narrower(self):
        stage = self.prepare.SoundStage(8)
        plan = mock.patch.object(self.prepare, "sound_plan", return_value=(2, 4, 4 * GB))
        runs = [self.prepare.Ran(False, ["concurrent.futures.process.BrokenProcessPool: terminated abruptly"], 1),
                self.prepare.Ran(True)]
        with plan, mock.patch.object(self.prepare, "run_tool", side_effect=runs) as tool, \
                mock.patch.object(self.prepare, "say"):
            self.assertTrue(stage.run("loom", "--stream-session", "s"))
        first, second = (call.args for call in tool.call_args_list)
        self.assertEqual(first, ("enhance_audio.py", "loom", "--jobs", 4, "--memory-mb", 4096, "--stream-session", "s"))
        self.assertEqual(second, ("enhance_audio.py", "loom", "--jobs", 2, "--memory-mb", 2048, "--stream-session", "s"))

    def test_a_sound_step_failing_otherwise_is_not_run_again(self):
        stage = self.prepare.SoundStage(8)
        plan = mock.patch.object(self.prepare, "sound_plan", return_value=(2, 4, 4 * GB))
        with plan, mock.patch.object(self.prepare, "run_tool", return_value=self.prepare.Ran(False, ["bad bank"], 1)) as tool:
            self.assertFalse(stage.run("loom"))
        tool.assert_called_once()

    def test_the_plan_follows_the_memory_free_when_the_stage_is_idle(self):
        stage = self.prepare.SoundStage(8)
        plans = [(1, 4, 2 * GB), (2, 4, 4 * GB)]
        with mock.patch.object(self.prepare, "sound_plan", side_effect=lambda jobs: plans[0]), \
                mock.patch.object(self.prepare, "say"):
            self.assertEqual(stage.at_once(), 1)
            stage.running = 1  # a step runs: its plan stands whatever is free now
            plans.pop(0)
            self.assertEqual(stage.at_once(), 1)
            stage.running = 0  # idle again: the stage widens with the memory given back
            self.assertEqual(stage.at_once(), 2)

    def test_a_killed_sound_step_counts_as_out_of_memory(self):
        self.assertTrue(self.prepare.out_of_memory(self.prepare.Ran(False, [], -9)))
        self.assertFalse(self.prepare.out_of_memory(self.prepare.Ran(False, ["no such bank"], 1)))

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
        with tempfile.TemporaryDirectory() as directory, mock.patch("subprocess.Popen", Encoder):
            self.audio.write_opus(Path(directory) / "pulse.opus", y)
            self.assertEqual((Path(directory) / "pulse.opus").read_bytes(), b"opus")
        whole = self.np.clip(self.np.asarray(y, dtype=self.np.float32), -1, 1).T.tobytes()
        self.assertEqual(bytes(fed), whole)

    def test_a_long_music_segment_is_planned_to_need_more_than_a_short_line(self):
        index = {"channels": 2, "substreams": 1, "segments": {"long": [0, 1, 154 * 44100, 44100],
                                                               "short": [0, 1, 5 * 44100, 44100]}}
        with mock.patch.object(self.audio, "is_swbf2", return_value=True):
            long = self.audio.segment_bytes(index, "long", "music")
            short = self.audio.segment_bytes(index, "short", "voice")
        self.assertGreater(long, 2 * GB)
        self.assertLess(short, 300 * MB)


if __name__ == "__main__":
    unittest.main()
