"""The content folder's long spelling on Windows (tools/zero_paths.py extended, plain): a mod is prepared so
deep in the player's application data that a file of it passes the 259 characters Windows allows a plain path.
Nothing retail; on Windows the last tests write such files."""
import json
import os
import subprocess
import sys
import shutil
import struct
import tempfile
import unittest
import zlib
from pathlib import Path, PureWindowsPath

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from zero_paths import DEEPEST_NAME, EXTENDED, extended, for_program, plain, shown_from_install  # noqa: E402

MOD = r"C:\Users\Player\AppData\Roaming\Battlefront Eternal\mods\swbf2-a-large-mod\prepared\0123456789abcdef.work\swbf2\.content"
DEEP = f"common/hud/ingame/{'0' * 64}/mesh.hud_vehicle_seatingchart_player1_icon.png"


class Spelling(unittest.TestCase):
    def test_a_deep_folder_gets_the_long_spelling_and_what_is_made_from_it_keeps_it(self):
        folder = extended(PureWindowsPath(MOD), windows=True)
        self.assertEqual(str(folder), "\\\\?\\" + MOD)
        self.assertEqual(extended(folder, windows=True), folder, "a helper is handed it and leaves it alone")
        deep = folder / ".locks/products-abcdefgh" / DEEP
        self.assertTrue(str(deep).startswith("\\\\?\\C:\\") and "/" not in str(deep))
        self.assertEqual(deep.relative_to(folder).as_posix(), f".locks/products-abcdefgh/{DEEP}")
        self.assertLessEqual(len(f".locks/products-abcdefgh/{DEEP}"), DEEPEST_NAME)
        self.assertEqual(plain(folder), MOD)

    def test_a_network_share_and_a_folder_with_room_to_spare(self):
        share = "\\\\server\\games\\" + "deep\\" * 20 + "content"
        folder = extended(PureWindowsPath(share), windows=True)
        self.assertEqual(str(folder), "\\\\?\\UNC\\" + share[2:])
        self.assertEqual(plain(folder), share)
        short = PureWindowsPath(r"D:\Games\Eternal\content")
        self.assertIs(extended(short, windows=True), short)
        self.assertIs(extended(PureWindowsPath(MOD), windows=False).__class__, PureWindowsPath)
        self.assertEqual(str(extended(PureWindowsPath(MOD), windows=False)), MOD)
        self.assertEqual(plain("/home/a/content"), "/home/a/content")
        no_drive = PureWindowsPath("\\" + "deep\\" * 40)
        self.assertIs(extended(no_drive, windows=True), no_drive)

    def test_a_message_names_the_file_as_the_player_knows_it(self):
        shown = shown_from_install(f"cannot open {EXTENDED}{MOD}\\one.bin", Path("nowhere"))
        self.assertEqual(shown, f"cannot open {MOD}\\one.bin")


class Deep(unittest.TestCase):
    """A real folder as deep as a mod's: on Windows without the long path setting every write below it fails
    unless the tools spell it out."""

    def test_the_tools_write_read_and_hand_on_a_deep_content_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            # What Windows allows is counted from the drive: the same depth wherever the temporary folder is.
            content = Path(tmp) / ("a" * 60) / "prepared" / ("b" * 40) / "swbf2" / ".content"
            code = (
                "import json, os, subprocess, sys, tempfile\n"
                f"sys.path.insert(0, {str(ROOT / 'tools')!r})\n"
                "from pathlib import Path\n"
                "from zero_paths import PUBLIC, write_text_lf\n"
                "from zero_hud2 import atomic_output, write_json\n"
                "(PUBLIC / '.locks').mkdir(parents=True, exist_ok=True)\n"
                "work = Path(tempfile.mkdtemp(prefix='products-', dir=PUBLIC / '.locks'))\n"
                f"deep = {DEEP!r}\n"
                "write_json(work, deep, {'deep': True})\n"
                "assert json.loads((work / deep).read_bytes()) == {'deep': True}\n"
                "found = [p.relative_to(work).as_posix() for p in work.rglob('*') if p.is_file()]\n"
                "assert found == [deep], found\n"
                "assert (work / deep).resolve().relative_to(work.resolve()).as_posix() == deep\n"
                "again = subprocess.run([sys.executable, '-c', \"import sys; sys.path.insert(0, %r)\\n"
                "from zero_paths import PUBLIC\\nprint((PUBLIC / %r).is_file())\" % (sys.path[0], deep)],\n"
                "    env=dict(os.environ, BFE_CONTENT_DIR=str(work)), capture_output=True, text=True, check=True)\n"
                "assert again.stdout.strip() == 'True', again\n"
                "print(json.dumps(len(str(work / deep))))\n"
            )
            for family in ("swbf1", "swbf2"):
                env = dict(os.environ, BFE_FAMILY=family, BFE_CONTENT_DIR=str(content), BFE_GAME_DIR=tmp)
                run = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True)
                self.assertEqual(run.returncode, 0, run.stderr)
                self.assertGreater(json.loads(run.stdout), 260)
            if os.name == "nt":
                # The folder's own long names are out of the temporary directory's reach.
                shutil.rmtree("\\\\?\\" + str(Path(tmp) / ("a" * 60)))

    def test_other_programs_get_the_everyday_spelling_where_it_fits(self):
        self.assertEqual(for_program(PureWindowsPath("\\\\?\\C:\\a\\b.png")), "C:\\a\\b.png")
        deep = EXTENDED + "C:\\" + "deep\\" * 60 + "b.png"
        self.assertEqual(for_program(PureWindowsPath(deep)), deep)

    @unittest.skipUnless(shutil.which("ffmpeg"), "needs ffmpeg")
    def test_ffmpeg_and_the_texture_encoder_write_a_file_past_the_limit(self):
        import ktx2
        import zero_shell
        with tempfile.TemporaryDirectory() as tmp:
            root = Path((EXTENDED if os.name == "nt" else "") + str(Path(tmp).resolve())) / ("a" * 100) / ("b" * 100)
            for folder in (root.parent, root / ("c" * 60)):
                folder.mkdir(parents=True, exist_ok=True)
                sound = folder / "tone.opus"
                zero_shell.encode_audio(sound, struct.pack("<960h", *range(960)), 48000, 1, "opus")
                self.assertGreater(sound.stat().st_size, 0)
                encoder, _ = ktx2.find_encoder()
                if encoder is None:
                    continue
                picture = folder / "picture.png"
                row = b"\0" + b"\x20\x40\x60\xff" * 8
                part = lambda tag, body: struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))
                picture.write_bytes(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", 8, 8, 8, 6, 0, 0, 0))
                                    + part(b"IDAT", zlib.compress(row * 8)) + part(b"IEND", b""))
                made = folder / "picture.ktx2"
                run = subprocess.run([str(encoder.path), "create", *ktx2.FLAGS, for_program(picture), for_program(made)],
                                     capture_output=True, text=True)
                self.assertTrue(made.is_file(), run.stderr)
            shutil.rmtree(root.parent)


if __name__ == "__main__":
    unittest.main()
