"""The Enhanced sound chain's faster steps make the same numbers, to the bit, as before."""

import importlib.util
import math
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "soundfile", "soxr", "scipy"))


def extend_bandwidth_bin_by_bin(audio, y, rate, edge, level_db):
    """extend_bandwidth as it was, a new bin at a time (the reference)."""
    np, zero_stft = audio.np, audio.zero_stft
    n, hop = 2048, 512
    if len(y) < n:
        return y, 0.0
    bins = n // 2 + 1
    df = rate / n
    k_edge = int(edge / df)
    k_low = k_edge // 2
    k_top = min(2 * k_edge, int(19500 / df), bins - 1)
    if k_top <= k_edge + 4:
        return y, 0.0
    plan = zero_stft.Plan(y, n, n - hop, boundary="even")
    synthesis = zero_stft.Overlap(plan.count, n, n - hop)
    ramp = np.clip((np.arange(bins) - k_edge) / 6.0, 0, 1)[:, None]
    for a, Z in plan.blocks():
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
        out *= ramp
        synthesis.add(a, out)
    add = synthesis.result()
    add = add[: len(y)]
    if len(add) < len(y):
        add = np.pad(add, (0, len(y) - len(add)))
    added = float(np.mean(add ** 2)) / (float(np.mean(y ** 2)) + 1e-20)
    return y + add, 10 * math.log10(added + 1e-20)


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class SameNumbersTests(unittest.TestCase):
    def test_the_bandwidth_extension_is_the_same_to_the_bit(self):
        import enhance_audio as audio
        np = audio.np
        rng = np.random.default_rng(11)
        t = np.arange(48000 * 3) / 48000
        signals = [rng.standard_normal(4096 + 123) * 0.1,
                   0.3 * np.sin(2 * np.pi * 300 * t) + 0.05 * rng.standard_normal(t.size),
                   rng.standard_normal(48000 * 7) * np.linspace(0, 0.5, 48000 * 7)]
        for source_rate in (11025, 22050, 24000, 32000):
            edge = 0.48 * source_rate
            for y in signals:
                for level in (-12.0, -18.0):
                    new, new_db = audio.extend_bandwidth(y, 48000, edge, level)
                    old, old_db = extend_bandwidth_bin_by_bin(audio, y, 48000, edge, level)
                    self.assertEqual(new.tobytes(), old.tobytes(), (source_rate, len(y), level))
                    self.assertEqual(new_db, old_db)


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class ReadOnceTests(unittest.TestCase):
    def test_a_record_is_read_again_only_once_it_has_changed(self):
        import os
        import tempfile
        from unittest import mock
        import enhance_audio as audio
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "0xa1.json"
            path.write_text('{"a": 1}')
            reads = []
            real = Path.read_text
            with mock.patch.object(Path, "read_text", lambda self, *a, **k: reads.append(self) or real(self, *a, **k)):
                self.assertEqual(audio.read_once(path), '{"a": 1}')
                self.assertEqual(audio.read_once(path), '{"a": 1}')
                self.assertEqual(len(reads), 1)
                # Replaced by another battle's writer (a new file renamed over it): read again.
                part = path.with_suffix(".part")
                part.write_text('{"a": 22}')
                part.replace(path)
                self.assertEqual(audio.read_once(path), '{"a": 22}')
                self.assertEqual(len(reads), 2)
            sha = audio.read_once(path, digest=True)
            os.utime(path, ns=(1, 1))
            self.assertEqual(audio.read_once(path, digest=True), sha)


if __name__ == "__main__":
    unittest.main()
