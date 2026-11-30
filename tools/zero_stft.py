"""Short-time Fourier transforms a block of frames at a time, to the bit.

tools/enhance_audio.py shapes the sound in the STFT domain (denoise, the
bandwidth extension, the surround upmix) with scipy.signal's stft and istft,
which hold the whole stream's spectrum at once: a battle's 154 s of music is
236 MB per spectrum, and the upmix held about a dozen of them (2.2 GB). Every
step there works on one frame or one frequency bin at a time, so these do the
same work a few hundred frames at a time:

- frames(): the spectrum of frames a..b, exactly the columns a..b of what
  scipy.signal.stft returns for the whole signal (same padding, window,
  scaling and per-frame FFT; the FFT of a frame does not depend on which
  other frames are transformed with it);
- Overlap: scipy.signal.istft's overlap-add, fed a block at a time in frame
  order, which is the order istft adds the frames in, so every output sample
  gets the same additions in the same order.

Both follow the legacy scipy functions line by line (scipy 1.18, the
toolchain's); tests/test_stft_blocks.py checks them against scipy itself.

Blocks keep scipy's batching: scipy's FFT transforms several frames at once
with vector instructions and the frame left over at the end on its own, and on
some processors (ARM64) the two paths round differently. A block that starts on
a multiple of GRID frames, and is a multiple of GRID long unless it ends the
signal, groups every frame exactly as the whole transform does, so the bits
match on every processor; frames() and Overlap.add() refuse other blocks.
"""

import inspect

import numpy as np
from scipy import fft as sp_fft
from scipy import signal

# Frames worked on at a time: about 16 MB of spectrum for a 2048-point frame.
BLOCK = 512
# Blocks start on a multiple of this many frames (see above): wider than any vector of doubles the FFT uses.
GRID = 8


def check_block(a, b, count):
    """A block of frames a..b of `count` groups its frames as the whole transform does."""
    if a % GRID or (b - a) % GRID and b != count:
        raise ValueError(f"block {a}..{b} of {count} frames is off the {GRID}-frame grid")


def window(nperseg):
    """The window scipy.signal.stft and istft use by default."""
    return signal.get_window(inspect.signature(signal.stft).parameters["window"].default, nperseg)


class Plan:
    """The frames of one signal's STFT (scipy.signal.stft with nperseg, noverlap, boundary "zeros" or
    "even", padded, one-sided, spectrum scaling)."""

    def __init__(self, x, nperseg, noverlap, boundary="zeros"):
        self.n = nperseg
        self.step = nperseg - noverlap
        self.win = window(nperseg)
        half = nperseg // 2
        x = np.asarray(x)
        if boundary == "zeros":
            padded = np.concatenate((np.zeros(half, dtype=x.dtype), x, np.zeros(half, dtype=x.dtype)))
        elif boundary == "even":
            padded = np.concatenate((x[half:0:-1], x, x[-2:-(half + 2):-1]))
        else:
            raise ValueError(boundary)
        nadd = (-(padded.shape[-1] - nperseg) % self.step) % nperseg
        self.x = np.concatenate((padded, np.zeros(nadd)))
        self.count = (self.x.shape[-1] - nperseg) // self.step + 1
        self.bins = nperseg // 2 + 1
        self.scale = np.sqrt(1.0 / self.win.sum() ** 2)

    def frames(self, a, b):
        """Columns a..b of the whole STFT (bins by frames, laid out as scipy's)."""
        check_block(a, b, self.count)
        part = self.x[a * self.step:(b - 1) * self.step + self.n]
        segments = np.lib.stride_tricks.sliding_window_view(part, window_shape=self.n, axis=-1)[0::self.step]
        result = self.win * segments
        result = sp_fft.rfft(result.real, n=self.n)
        result *= self.scale
        return result.T

    def blocks(self, size=BLOCK):
        if size % GRID:
            raise ValueError(f"block size {size} is not a multiple of {GRID} frames")
        for a in range(0, self.count, size):
            b = min(self.count, a + size)
            yield a, self.frames(a, b)


class Overlap:
    """scipy.signal.istft (one-sided, boundary trimmed, spectrum scaling, the default window) of a
    spectrum of `count` frames handed over a block at a time, in order."""

    def __init__(self, count, nperseg, noverlap, norm=None):
        self.n = nperseg
        self.step = nperseg - noverlap
        self.win = window(nperseg)
        length = nperseg + (count - 1) * self.step
        self.count = count
        self.x = np.zeros(length)
        # The window's sum of squares is the same for every signal of this length: share it.
        self.norm = norm if norm is not None else np.zeros(length)
        self.own_norm = norm is None

    def add(self, a, spectrum):
        check_block(a, a + np.shape(spectrum)[-1], self.count)
        xsubs = sp_fft.irfft(np.asarray(spectrum) + 0j, axis=-2, n=self.n)[..., :self.n, :]
        xsubs *= self.win.sum()
        for i in range(xsubs.shape[-1]):
            start = (a + i) * self.step
            self.x[start:start + self.n] += xsubs[..., i] * self.win
            if self.own_norm:
                self.norm[start:start + self.n] += self.win ** 2

    def result(self):
        half = self.n // 2
        x = self.x[half:-half]
        norm = self.norm[half:-half]
        x /= np.where(norm > 1e-10, norm, 1.0)
        return x
