"""Every ffmpeg command the preparation tools run, against the ffmpeg on PATH.

The desktop packages ship a small ffmpeg built for these tools (build/toolchain/ffmpeg.py): only
the formats, codecs, filters and protocols they use. This file runs each distinct ffmpeg command
of the tools through the tools' own functions, on invented audio, so a build that lacks something
they need fails here; and it fails when a tool gains an ffmpeg command that is not run here yet.

BFE_FFMPEG_DIR, when set, is put first on PATH (the tools run "ffmpeg" by name). With
BFE_TOOLCHAIN_FFMPEG=1, as the toolchain workflow runs it, the program must also be the LGPL build
with libopus and libsoxr.
"""

import ast
import importlib.util
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from array import array

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
if os.environ.get("BFE_FFMPEG_DIR"):
    os.environ["PATH"] = os.environ["BFE_FFMPEG_DIR"] + os.pathsep + os.environ.get("PATH", "")
sys.path.insert(0, str(TOOLS))

import zero_shell  # noqa: E402

FFMPEG = shutil.which("ffmpeg")
AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "scipy", "soundfile", "soxr"))
if AUDIO:
    import numpy as np
    import enhance_audio

# Each (tool, function) whose code builds an ffmpeg or ffprobe command, and the test that runs it.
COVERED = {
    # write_opus hands its rows to write_opus_from, which builds the one encoder command.
    ("enhance_audio.py", "write_opus_from"): "test_enhanced_sound_streams_as_ogg_opus",
    ("enhance_audio.py", "complete_opus"): "test_the_completeness_check_decodes_with_ffmpeg",
    ("zero_shell.py", "encode_audio"): "test_menu_music_as_ogg_opus and test_whooshes_as_flac",
    ("zero_shell.py", "resample"): "test_whooshes_resample_with_soxr",
}


def ffmpeg_commands():
    """(tool, innermost function) for every list literal in tools/*.py that starts with "ffmpeg"
    or "ffprobe": the shape of every command the tools run."""
    found = set()

    class Finder(ast.NodeVisitor):
        def __init__(self, name):
            self.name, self.stack = name, []

        def visit_FunctionDef(self, node):
            self.stack.append(node.name)
            self.generic_visit(node)
            self.stack.pop()

        visit_AsyncFunctionDef = visit_FunctionDef

        def visit_List(self, node):
            first = node.elts[0] if node.elts else None
            if isinstance(first, ast.Constant) and first.value in ("ffmpeg", "ffprobe"):
                found.add((self.name, self.stack[-1] if self.stack else "<module>"))
            self.generic_visit(node)

    for path in sorted(TOOLS.glob("*.py")):
        Finder(path.name).visit(ast.parse(path.read_text(encoding="utf-8")))
    return found


def ffmpeg(*args, data=None):
    """ffmpeg's standard output for these arguments (it must succeed)."""
    done = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", *args], input=data,
                          capture_output=True)
    if done.returncode:
        raise AssertionError(f"ffmpeg {' '.join(args)}: {done.stderr.decode(errors='replace')[:500]}")
    return done.stdout


def tones(rate, seconds, channels, seed=1):
    """Invented 16-bit PCM, interleaved: a different tone, sweep and noise in every channel."""
    frames = int(rate * seconds)
    state = seed
    out = array("h")
    for i in range(frames):
        t = i / rate
        for c in range(channels):
            state = (state * 1103515245 + 12345) & 0x7FFFFFFF
            noise = state / 0x7FFFFFFF - 0.5
            value = 0.4 * math.sin(2 * math.pi * (330 + 110 * c) * t) + 0.2 * math.sin(2 * math.pi * (500 + 2000 * t) * t) + 0.1 * noise
            out.append(int(value * 30000))
    return out


def ogg_opus_head(data):
    """(channels, mapping family) from an Ogg Opus file's identification header."""
    assert data[:4] == b"OggS", "not an Ogg file"
    at = data.find(b"OpusHead")
    assert at > 0, "no OpusHead"
    return data[at + 9], data[at + 18]


def flac_streaminfo(data):
    """(sample rate, channels, bits per sample, total samples) of a FLAC file."""
    assert data[:4] == b"fLaC", "not a FLAC file"
    assert data[4] & 0x7F == 0, "STREAMINFO is not the first block"
    info = data[8:8 + 34]
    bits = int.from_bytes(info[10:18], "big")
    return bits >> 44, ((bits >> 41) & 7) + 1, ((bits >> 36) & 31) + 1, bits & ((1 << 36) - 1)


class CommandListTests(unittest.TestCase):
    def test_every_ffmpeg_command_of_the_tools_is_run_here(self):
        found = ffmpeg_commands()
        new = sorted(found - set(COVERED))
        self.assertFalse(new, f"ffmpeg commands not run by this file yet: {new}; run each through its tool here "
                              "(and make sure build/toolchain/ffmpeg.py builds what it needs)")
        self.assertEqual(found, set(COVERED), "a covered command is gone: drop it from COVERED")


@unittest.skipUnless(FFMPEG, "requires ffmpeg")
class InvocationTests(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="bfe-ffmpeg-"))
        self.addCleanup(shutil.rmtree, self.dir, ignore_errors=True)

    @unittest.skipUnless(AUDIO, "requires the Enhanced sound modules")
    def test_enhanced_sound_streams_as_ogg_opus(self):
        """write_opus: 32-bit float PCM at 48 kHz on standard input, libopus at the stream's bit rate,
        channel mapping 0 up to stereo and 255 above, every channel count the streams have."""
        frames = 48000 * 2 + 123
        for channels in (1, 2, 4, 6, 8):
            with self.subTest(channels=channels):
                pcm = np.frombuffer(tones(48000, frames / 48000, channels, seed=channels).tobytes(), dtype="<i2")
                y = (pcm.astype(np.float64) / 32768).reshape(-1, channels).T
                path = self.dir / f"stream{channels}.opus"
                enhance_audio.write_opus(path, y)
                data = path.read_bytes()
                self.assertEqual(ogg_opus_head(data), (channels, 255 if channels > 2 else 0))
                # The tools' own check of the Ogg pages and the play length.
                self.assertTrue(enhance_audio.complete_opus(path, y.shape[1]))
                decoded = ffmpeg("-i", str(path), "-f", "f32le", "-")
                self.assertEqual(len(decoded), y.shape[1] * channels * 4)

    @unittest.skipUnless(AUDIO, "requires the Enhanced sound modules")
    def test_the_completeness_check_decodes_with_ffmpeg(self):
        """complete_opus(accept_decodable=True): a file whose end does not match the expected length
        is accepted only if ffmpeg decodes it through to the end (-xerror, to the null muxer)."""
        y = np.frombuffer(tones(48000, 1.5, 2).tobytes(), dtype="<i2").astype(np.float64).reshape(-1, 2).T / 32768
        path = self.dir / "check.opus"
        enhance_audio.write_opus(path, y)
        self.assertFalse(enhance_audio.complete_opus(path, y.shape[1] + 960))
        self.assertTrue(enhance_audio.complete_opus(path, y.shape[1] + 960, accept_decodable=True))
        # The same command on a file that is not Opus fails, so the check can say no.
        bad = self.dir / "bad.opus"
        bad.write_bytes(b"OggS" + bytes(200))
        done = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", str(bad), "-f", "null", "-"],
                              capture_output=True)
        self.assertNotEqual(done.returncode, 0)

    def test_menu_music_as_ogg_opus(self):
        """encode_audio(codec="opus"): 16-bit PCM at the music stream's own rate; libopus takes 48 kHz,
        so other rates go through ffmpeg's resampler on the way."""
        for rate in (22050, 32000, 44100, 48000):
            for channels in (1, 2):
                with self.subTest(rate=rate, channels=channels):
                    pcm = tones(rate, 1.2, channels)
                    path = self.dir / f"music-{rate}-{channels}.opus"
                    zero_shell.encode_audio(path, pcm, rate, channels, "opus")
                    data = path.read_bytes()
                    self.assertEqual(ogg_opus_head(data), (channels, 0))
                    decoded = ffmpeg("-i", str(path), "-f", "s16le", "-")
                    played = len(decoded) / (2 * channels) / 48000
                    self.assertAlmostEqual(played, len(pcm) / channels / rate, delta=0.03)

    def test_whooshes_as_flac(self):
        """encode_audio(codec="flac"): 16-bit stereo PCM at 44.1 kHz, FLAC at compression level 8,
        lossless: decoding gives back every sample."""
        pcm = tones(44100, 1.0, 2)
        path = self.dir / "whoosh.flac"
        zero_shell.encode_audio(path, pcm, 44100, 2, "flac")
        data = path.read_bytes()
        self.assertEqual(flac_streaminfo(data), (44100, 2, 16, len(pcm) // 2))
        self.assertEqual(ffmpeg("-i", str(path), "-f", "s16le", "-"), pcm.tobytes())

    def test_whooshes_resample_with_soxr(self):
        """resample: mono 16-bit PCM at the sample's rate times its pitch, to 44.1 kHz through
        aresample with the soxr resampler at precision 28, PCM on standard output. The build must
        have soxr: without it the tools would fall back to the soxr module."""
        self.addCleanup(setattr, zero_shell, "FFMPEG_SOXR", True)
        for rate, pitch in ((22050, 0.99), (11025, 1.0), (32000, 1.01), (44100, 1.0)):
            with self.subTest(rate=rate, pitch=pitch):
                zero_shell.FFMPEG_SOXR = True
                played = round(rate * pitch)
                seconds = 0.8
                pcm = array("h", (int(20000 * math.sin(2 * math.pi * 1000 * i / played)) for i in range(int(played * seconds))))
                out = zero_shell.resample(pcm, rate, pitch, 44100)
                self.assertTrue(zero_shell.FFMPEG_SOXR, "ffmpeg has no soxr resampler")
                self.assertAlmostEqual(len(out), len(pcm) * 44100 / played, delta=2)
                # Still a 1 kHz tone: two zero crossings a period.
                middle = out[len(out) // 8: -len(out) // 8]
                crossings = sum(1 for a, b in zip(middle, middle[1:]) if (a < 0) != (b < 0))
                self.assertAlmostEqual(crossings / (len(middle) / 44100), 2000, delta=40)

    @unittest.skipUnless(os.environ.get("BFE_TOOLCHAIN_FFMPEG") == "1", "checks the toolchain's own build")
    def test_the_program_is_the_lgpl_build_with_libopus_and_libsoxr(self):
        licence = " ".join(subprocess.run(["ffmpeg", "-hide_banner", "-L"], capture_output=True, text=True).stdout.split())
        self.assertIn("GNU Lesser General Public License", licence)
        self.assertIn("version 2.1 of the License", licence)
        version = subprocess.run(["ffmpeg", "-hide_banner", "-version"], capture_output=True, text=True).stdout
        for option in ("--enable-libopus", "--enable-libsoxr", "--disable-autodetect"):
            self.assertIn(option, version)
        for option in ("--enable-gpl", "--enable-nonfree", "--enable-version3"):
            self.assertNotIn(option, version)


if __name__ == "__main__":
    unittest.main()
