"""The Enhanced sound's spectra a block of frames at a time give the same bits as whole spectra."""

import importlib.util
import math
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "soundfile", "soxr", "scipy"))
if AUDIO:
    import numpy as np
    from scipy import signal
    import enhance_audio as audio
    import zero_stft


def reference_denoise(x, rate):
    """enhance_audio.denoise as it was, on whole spectra."""
    n = 1024
    if len(x) < n * 4:
        return x, 0.0
    f, t, Z = signal.stft(x, rate, nperseg=n, noverlap=n * 3 // 4)
    mag = np.abs(Z)
    frame_power = (mag ** 2).mean(axis=0)
    if 10 * np.log10((np.percentile(frame_power, 95) + 1e-20) / (np.percentile(frame_power, 10) + 1e-20)) < 30:
        return x, 0.0
    quiet = frame_power <= np.percentile(frame_power, 10)
    floor = mag[:, quiet].mean(axis=1, keepdims=True) + 1e-12
    floor_db = 10 * np.log10(float((floor ** 2).mean()) * 2 / n + 1e-20)
    if floor_db < -60:
        return x, 0.0
    snr = mag / floor
    gain = np.clip((snr - 1.0) / 3.0, 10 ** (-6 / 20), 1.0)
    gain = signal.lfilter([0.3], [1, -0.7], gain, axis=1)
    _, y = signal.istft(Z * gain, rate, nperseg=n, noverlap=n * 3 // 4)
    return y[: len(x)], floor_db


def reference_extend(y, rate, edge, level_db):
    """enhance_audio.extend_bandwidth as it was, on whole spectra."""
    n = 2048
    hop = 512
    if len(y) < n:
        return y, 0.0
    f, t, Z = signal.stft(y, rate, nperseg=n, noverlap=n - hop, boundary="even")
    bins = len(f)
    df = rate / n
    k_edge = int(edge / df)
    k_low = k_edge // 2
    k_top = min(2 * k_edge, int(19500 / df), bins - 1)
    if k_top <= k_edge + 4:
        return y, 0.0
    mag = np.abs(Z)
    phase = np.angle(Z)
    out = np.zeros_like(Z)
    lo = mag[k_low:(k_low + k_edge) // 2].mean(axis=0) + 1e-12
    hi = mag[(k_low + k_edge) // 2:k_edge].mean(axis=0) + 1e-12
    slope = np.clip(20 * np.log10(hi / lo) / 0.5, -24, -3)
    for k in range(k_edge, k_top):
        src = k / 2
        k0 = int(src)
        frac = src - k0
        m = mag[k0] * (1 - frac) + mag[min(k0 + 1, bins - 1)] * frac
        ph = 2 * phase[k0]
        gain = 10 ** ((slope + level_db) / 20)
        out[k] = m * gain * np.exp(1j * ph)
    ramp = np.clip((np.arange(bins) - k_edge) / 6.0, 0, 1)[:, None]
    out *= ramp
    _, add = signal.istft(out, rate, nperseg=n, noverlap=n - hop, boundary=True)
    add = add[: len(y)]
    if len(add) < len(y):
        add = np.pad(add, (0, len(y) - len(add)))
    added = float(np.mean(add ** 2)) / (float(np.mean(y ** 2)) + 1e-20)
    return y + add, 10 * math.log10(added + 1e-20)


def reference_declick(x):
    """enhance_audio.declick as it was, one candidate spike at a time."""
    if len(x) < 32:
        return x, 0
    d2 = np.abs(np.diff(x, 2))
    med = signal.medfilt(np.abs(np.diff(x)), 63) + 1e-6
    spikes = np.where(d2 > 12 * med[:-1])[0] + 1
    fixed = 0
    y = x.copy()
    for i in spikes:
        if i < 4 or i > len(x) - 5:
            continue
        before = x[i - 3:i]
        after = x[i + 1:i + 4]
        trend = (before.mean() + after.mean()) / 2
        if abs(x[i] - trend) > 8 * (np.std(np.concatenate([before, after])) + 1e-6):
            y[i] = trend
            fixed += 1
    return y, fixed


def reference_enhance(x, rate, kind, loop, *, extension=True):
    """enhance_audio.enhance as it was: every channel's 48 kHz original kept to the end."""
    if not isinstance(x, audio.Int16Channels):
        x = np.atleast_2d(np.asarray(x, dtype=np.float64))
    spec = audio.KINDS.get(kind, audio.KINDS["effects"])
    notes = {"declicked": 0, "noise_floor_db": None, "extended_db": None, "faded": False}
    # Each channel's result goes straight into its row (the same numbers np.array of a list of them
    # gave, without the list and the array side by side).
    chans = refs = None
    edge = 0.48 * rate
    for row, ch in enumerate(x):
        ref48 = audio.resample(ch, rate, audio.RATE, loop)
        if spec["declick"]:
            ch, fixed = audio.declick(ch)
            notes["declicked"] += fixed
        # A loop is processed as a loop: wrapped round on both sides so the
        # filters see its end before its start, then cut back, so it still
        # joins without a click.
        wrap = min(len(ch), int(0.25 * rate)) if loop else 0
        work = np.concatenate([ch[len(ch) - wrap:], ch, ch[:wrap]]) if wrap else ch
        work, floor = audio.denoise(work, rate)
        if floor:
            notes["noise_floor_db"] = round(floor, 1)
        ch = work[wrap:wrap + len(ch)] if wrap else work
        y = audio.resample(ch, rate, audio.RATE, loop)
        n48 = len(y)
        wrap48 = min(n48, int(0.25 * audio.RATE)) if loop else 0
        if wrap48:
            y = np.concatenate([y[n48 - wrap48:], y, y[:wrap48]])
        # Too short to see a spectrum (under ~90 ms): left as it is.
        if extension and rate < 40000 and len(y) >= 4096:
            y, added = audio.extend_bandwidth(y, audio.RATE, edge, spec["extend"])
            notes["extended_db"] = round(added, 1)
        y = audio.equalize(y, kind, audio.RATE)
        if wrap48:
            y = y[wrap48:wrap48 + n48]
        y, faded = audio.fix_tail(y, loop, audio.RATE)
        notes["faded"] = notes["faded"] or faded
        if chans is None:
            chans = np.empty((len(x), len(y)), dtype=y.dtype)
            refs = np.empty((len(x), len(ref48)), dtype=ref48.dtype)
        chans[row] = y
        refs[row] = ref48
    del x, ch, work, ref48
    y, ref = chans, refs
    del chans, refs
    # Back to the original's K-weighted energy: the game's gains mix it.
    e0 = audio.k_energy(ref, audio.RATE)
    e1 = audio.k_energy(y, audio.RATE)
    gain = math.sqrt(e0 / e1) if e1 > 0 and e0 > 0 else 1.0
    y *= gain
    checks = [audio.parity(r, o, audio.RATE, edge, notes["faded"]) for r, o in zip(ref, y)]
    # Sources at full scale come out of any filtering with peaks a little
    # over it. FLAC holds integers, so such an item is stored that much
    # quieter and the game plays it back up by playback_db: the level is
    # the original's either way.
    peak = float(np.max(np.abs(y))) if y.size else 0.0
    notes["playback_db"] = 0.0
    if peak > 0.999:
        y *= 0.999 / peak
        notes["playback_db"] = round(20 * math.log10(peak / 0.999), 3)
    worst = {
        "envelope": min(c["envelope"] for c in checks),
        "drift_db": max(c["drift_db"] for c in checks),
        "spectrum_db": max(c["spectrum_db"] for c in checks),
    }
    ok = (worst["envelope"] >= 0.98 or worst["drift_db"] <= 0.5) and worst["spectrum_db"] <= 1.5
    if notes["extended_db"] is not None and notes["extended_db"] > -6:
        ok = False
    return y, {"kind": kind, "loop": loop, "gain_db": round(20 * math.log10(gain), 2), **notes, "checks": worst, "fallback": not ok}


def noisy(seconds, rate, seed):
    """Invented sound: tone bursts over a quiet noise floor, so denoise finds noise to take out."""
    rng = np.random.default_rng(seed)
    t = np.arange(int(seconds * rate)) / rate
    bursts = (np.sin(2 * np.pi * 0.7 * t) > 0.3).astype(float)
    return 100 * bursts * np.sin(2 * np.pi * 440 * t) + rng.standard_normal(t.size)


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class BlockSpectraTests(unittest.TestCase):
    def test_block_frames_are_the_whole_stfts_columns(self):
        rng = np.random.default_rng(5)
        for length, n, noverlap, boundary in ((100_003, 1024, 768, "zeros"), (48_000 * 3 + 7, 2048, 1536, "zeros"),
                                              (70_001, 2048, 1536, "even"), (5000, 1024, 768, "zeros")):
            x = rng.standard_normal(length)
            _, _, whole = signal.stft(x, 48000, nperseg=n, noverlap=noverlap, boundary=boundary)
            plan = zero_stft.Plan(x, n, noverlap, boundary)
            self.assertEqual(plan.count, whole.shape[1])
            # Block sizes on the frame grid only: an odd-sized block pairs its frames differently from the whole
            # transform and rounds differently on ARM64 (tools/zero_stft.py).
            for size in (zero_stft.BLOCK, 40, zero_stft.GRID):
                parts = np.concatenate([Z for _, Z in plan.blocks(size)], axis=1)
                self.assertEqual(parts.tobytes(), np.ascontiguousarray(whole).tobytes(), (length, n, boundary, size))

    def test_overlap_added_by_blocks_is_istft(self):
        rng = np.random.default_rng(6)
        for length, n, noverlap in ((90_001, 1024, 768), (48_000 * 2 + 3, 2048, 1536)):
            x = rng.standard_normal(length)
            _, _, Z = signal.stft(x, 48000, nperseg=n, noverlap=noverlap)
            Z = Z * rng.uniform(0.2, 1.0, Z.shape)
            _, whole = signal.istft(Z, 48000, nperseg=n, noverlap=noverlap)
            for size in (zero_stft.BLOCK, 56):
                out = zero_stft.Overlap(Z.shape[1], n, noverlap)
                for a in range(0, Z.shape[1], size):
                    out.add(a, Z[:, a:a + size])
                self.assertEqual(out.result().tobytes(), whole.tobytes(), (length, n, size))

    def test_blocks_off_the_frame_grid_are_refused(self):
        x = np.random.default_rng(7).standard_normal(20_000)
        plan = zero_stft.Plan(x, 1024, 768)
        self.assertGreater(plan.count, 3 * zero_stft.GRID)
        with self.assertRaises(ValueError):
            list(plan.blocks(37))
        with self.assertRaises(ValueError):
            plan.frames(1, 1 + zero_stft.GRID)
        with self.assertRaises(ValueError):
            plan.frames(0, 3)
        plan.frames(zero_stft.GRID, plan.count)  # the last block may be any length
        out = zero_stft.Overlap(plan.count, 1024, 768)
        with self.assertRaises(ValueError):
            out.add(3, plan.frames(0, zero_stft.GRID))

    def test_denoise_is_the_same_to_the_bit(self):
        for seconds, rate, seed in ((9.3, 22050, 1), (4.1, 44100, 2)):
            x = noisy(seconds, rate, seed)
            y, floor = audio.denoise(x, rate)
            want, want_floor = reference_denoise(x, rate)
            self.assertNotEqual(floor, 0.0)  # the noise path ran
            self.assertEqual(floor, want_floor)
            self.assertEqual(y.tobytes(), want.tobytes())
        quiet = np.random.default_rng(3).standard_normal(30000) * 0.1
        self.assertEqual(audio.denoise(quiet, 22050)[1], reference_denoise(quiet, 22050)[1])

    def test_the_whole_chain_is_the_same_to_the_bit(self):
        rng = np.random.default_rng(21)
        cases = [("ambience", True, 22050, 4, 6.0), ("music", False, 22050, 2, 5.0), ("voice", False, 48000, 1, 3.0),
                 ("effects", True, 22050, 1, 0.5), ("weapons", False, 44100, 2, 2.0)]
        for kind, loop, rate, channels, seconds in cases:
            n = int(seconds * rate)
            t = np.arange(n) / rate
            pcm = []
            for c in range(channels):
                tone = np.sin(2 * np.pi * (220 + 110 * c) * t) * (0.2 + 0.6 * (np.sin(2 * np.pi * 0.5 * t) > 0))
                noise = signal.lfilter([1], [1, -0.9], rng.standard_normal(n)) * 0.02
                wave = tone + noise
                wave[rng.integers(0, n, 20)] += 0.6  # clicks for the declicker
                if kind == "weapons":
                    wave *= 1.4  # peaks over full scale: the playback gain path
                pcm.append(np.clip(wave * 32767, -32768, 32767).astype(np.int16))
            for build in (lambda: audio.Int16Channels(pcm), lambda: np.array(pcm, dtype=np.float64) / 32768):
                got, report = audio.enhance(build(), rate, kind, loop)
                want, want_report = reference_enhance(build(), rate, kind, loop)
                self.assertEqual(report, want_report, kind)
                self.assertEqual(got.tobytes(), want.tobytes(), kind)

    def test_declick_is_the_same_to_the_bit(self):
        rng = np.random.default_rng(12)
        fixed_any = 0
        for trial in range(300):
            n = int(rng.integers(32, 6000))
            x = signal.lfilter([1], [1, -0.9], rng.standard_normal(n)) * rng.choice([1e-4, 0.01, 0.3])
            # Clicks of one to three samples, some at the edges where none may be fixed.
            for at in rng.integers(0, n, size=int(rng.integers(0, 40))):
                x[at:at + int(rng.integers(1, 4))] += rng.choice([-1, 1]) * rng.uniform(0.05, 2.0)
            y, fixed = audio.declick(x)
            want, want_fixed = reference_declick(x)
            self.assertEqual(fixed, want_fixed, trial)
            self.assertEqual(y.tobytes(), want.tobytes(), trial)
            fixed_any += fixed
        self.assertGreater(fixed_any, 100)  # the fixing path ran, many times
        self.assertEqual(audio.declick(np.zeros(20))[1], 0)

    def test_bandwidth_extension_is_the_same_to_the_bit(self):
        rng = np.random.default_rng(4)
        for seconds, level in ((6.2, -3), (2.5, -6)):
            y = signal.lfilter([1], [1, -0.95], rng.standard_normal(int(seconds * 48000))) * 0.01
            got, added = audio.extend_bandwidth(y, 48000, 0.48 * 22050, level)
            want, want_added = reference_extend(y, 48000, 0.48 * 22050, level)
            self.assertEqual(added, want_added)
            self.assertEqual(got.tobytes(), want.tobytes())

    def test_surround_layouts_in_chunks_are_the_whole_layouts(self):
        rng = np.random.default_rng(9)
        for frames in (100, 700, 48_000 * 3 + 11):
            parts = tuple(rng.standard_normal(frames) for _ in range(5))
            for layout in ("5.1", "7.1"):
                whole = audio.upmix_layout(parts, layout)
                channels, length, chunk = audio.upmix_chunks(parts, layout)
                self.assertEqual((channels, length), whole.shape)
                for size in (audio.OPUS_CHUNK, 333):
                    pieces = np.concatenate([chunk(s, min(length, s + size)) for s in range(0, length, size)], axis=1)
                    self.assertEqual(pieces.tobytes(), whole.tobytes(), (frames, layout, size))

    def test_a_short_upmix_still_takes_the_whole_spectrum_path(self):
        # Shorter than one frame outside the 2005 game's padding: scipy refuses it, as before.
        stereo = np.random.default_rng(8).standard_normal((2, 1500)) * 0.1
        with mock.patch.object(audio, "is_swbf2", return_value=False), \
                mock.patch.object(audio, "upmix_blocks", side_effect=AssertionError("blocks")):
            with self.assertRaises(ValueError):
                audio.upmix_parts(stereo)


if __name__ == "__main__":
    unittest.main()
