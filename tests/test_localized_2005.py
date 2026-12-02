"""A 2005 copy sold in one language: its movie archives carry the language in their names (shellfr.mvs, no
shell.mvs), a disc install may spell names in any letter case, and a copy may have no movies at all. Each still
passes the check and is noted, never failed, for what it lacks. Synthetic trees only; nothing retail."""

import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
import prepare_check  # noqa: E402
import zero_family  # noqa: E402
import zero_language  # noqa: E402
from test_addon_import import chunk, recorder_env, ucfb, write  # noqa: E402
from test_language import text as locl_archive  # noqa: E402

# The 2005 game's maps and armies as a disc copy lays them out (names only).
MAPS = ("cor/cor1", "dag/dag1", "dea/dea1", "end/end1", "fel/fel1", "gal/gal1", "geo/geo1", "hot/hot1", "kam/kam1",
        "kas/kas2", "mus/mus1", "myg/myg1", "nab/nab2", "pol/pol1", "tan/tan1", "tat/tat2", "tat/tat3", "uta/uta1",
        "yav/yav1") + tuple(f"spa/spa{n}" for n in range(1, 10))
SIDES = ("all", "allshell", "cis", "cisshell", "des", "ewk", "gam", "gar", "geo", "gun", "imp", "impshell", "jed",
         "rep", "repshell", "snw", "tur", "wok")
SOUND = ("cor", "dag", "dea", "end", "fel", "gal", "geo", "global", "hot", "kam", "kas", "mus", "myg", "nab", "pol",
         "shell", "spa", "tan", "tat", "uta", "yav")
MOVIES = ("crawl", "ingame", "shell", "training")
LANGUAGES = {"french": "fr", "german": "gr", "italian": "it", "spanish": "sp", "uk_english": "uk"}


def recorder(folder):
    tool = Path(folder) / "recorder"
    tool.write_text("#!/usr/bin/env python3\nimport json, sys\n"
                    "print(json.dumps({'schema': 1, 'script': sys.argv[-1], 'calls': []}))\n")
    tool.chmod(0o755)
    return tool


def disc_copy(root, language="french", movies=True, upper=False):
    """A one-language disc copy of the 2005 game under root: GameData/data/_lvl_pc with the copy's language
    in its movie names and its core.lvl text in that language alone; upper spells every name in capitals."""
    spell = str.upper if upper else (lambda name: name)
    data = root / spell("GameData")
    game = data / spell("data") / spell("_lvl_pc")
    write(data / spell("BattlefrontII.exe"), b"MZ" + bytes(62))
    write(game / spell("core.lvl"), locl_archive(**{language: {"common.yes": "OUI"}}))
    files = ["common.lvl", "shell.lvl", "ingame.lvl", "inshell.lvl", "load/common.lvl", "load/load.lvl",
             "sound/common.bnk", *(f"{m}.lvl" for m in MAPS), *(f"side/{s}.lvl" for s in SIDES),
             *(f"sound/{s}.lvl" for s in SOUND), *(f"load/{m.split('/')[1]}.lvl" for m in MAPS if "spa" not in m)]
    if movies:
        files += [f"movies/{m}{LANGUAGES.get(language, '')}.mvs" for m in MOVIES]
    for rel in files:
        write(game.joinpath(*(spell(part) for part in rel.split("/"))), ucfb())
    scripts = [chunk(b"scr_", chunk(b"NAME", name + b"\0") + chunk(b"BODY", b"\x1bLua\x50test"))
               for name in (b"tat2g_eli", b"spa6c_ass")]
    write(game / spell("mission.lvl"), ucfb(*scripts))
    return game


class LocalizedCopies(unittest.TestCase):
    def check(self, game, tool):
        with mock.patch.dict(os.environ, recorder_env(tool)):
            return prepare_check.check(game, family="swbf2")

    def test_each_language_passes_with_its_own_movies(self):
        for language, suffix in LANGUAGES.items():
            for upper in (False, True):
                with self.subTest(language=language, upper=upper), tempfile.TemporaryDirectory() as tmp:
                    game = disc_copy(Path(tmp), language, upper=upper)
                    report = self.check(game, recorder(tmp))
                    self.assertTrue(report["ok"], report["problems"])
                    self.assertEqual(report["notes"], [])
                    self.assertEqual(report["language"]["text"], language)
                    movies = zero_family.profile("swbf2").archives(game)["movies"]
                    # Spelled as on disk on every file system (the 2004 movie index records the path).
                    self.assertEqual(movies.name, f"shell{suffix}.mvs".upper() if upper else f"shell{suffix}.mvs")
                    self.assertEqual(movies.parent.name, "MOVIES" if upper else "movies")
                    self.assertTrue(movies.is_file())

    def test_a_copy_without_movies_prepares_with_a_note(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = disc_copy(Path(tmp), movies=False)
            report = self.check(game, recorder(tmp))
            self.assertTrue(report["ok"], report["problems"])
            self.assertEqual([note["code"] for note in report["notes"]], ["movies"])
            self.assertIn("plays without them", report["notes"][0]["message"])

    def test_a_damaged_movie_is_a_note_not_a_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = disc_copy(Path(tmp))
            write(game / "movies" / "shellfr.mvs", b"not a movie")
            (game / "movies" / "crawlfr.mvs").write_bytes(b"ucfb" + (999).to_bytes(4, "little"))
            report = self.check(game, recorder(tmp))
            self.assertTrue(report["ok"], report["problems"])
            self.assertEqual([note["code"] for note in report["notes"]], ["movies"])
            with mock.patch.object(zero_family, "is_swbf2", return_value=True):
                self.assertEqual(prepare_check.cut_archives(game), [])

    def test_the_unsuffixed_movie_is_taken_first_then_the_copys_language(self):
        with tempfile.TemporaryDirectory() as tmp:
            movies = Path(tmp)
            for name in ("shellgr.mvs", "SHELLFR.MVS", "shellxx.mvs", "shellfrog.mvs", "crawl.mvs"):
                write(movies / name, ucfb())
            german = lambda: locl_archive(german={"a": "b"})  # noqa: E731
            french = lambda: locl_archive(french={"a": "b"})  # noqa: E731
            self.assertEqual(zero_language.movie_archive(movies, core=german).name, "shellgr.mvs")
            self.assertEqual(zero_language.movie_archive(movies, core=french).name, "SHELLFR.MVS")
            # No text to go by: the name that sorts earliest.
            self.assertEqual(zero_language.movie_archive(movies).name, "SHELLFR.MVS")
            self.assertEqual(zero_language.movie_archive(movies, "crawl").name, "crawl.mvs")
            write(movies / "Shell.Mvs", ucfb())
            self.assertEqual(zero_language.movie_archive(movies, core=french).name, "Shell.Mvs")
            self.assertIsNone(zero_language.movie_archive(movies, "training"))
            self.assertIsNone(zero_language.movie_archive(movies / "absent"))

    def test_the_steam_layout_still_reads_shell_mvs(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = disc_copy(Path(tmp), "english")
            for suffix in LANGUAGES.values():
                write(game / "movies" / f"shell{suffix}.mvs", ucfb())
            self.assertEqual(zero_family.profile("swbf2").archives(game)["movies"], game / "movies" / "shell.mvs")
            self.assertTrue(self.check(game, recorder(tmp))["ok"])

    @unittest.skipIf(os.name == "nt" or (hasattr(os, "geteuid") and os.geteuid() == 0), "needs a folder a user can't write")
    def test_the_check_reads_a_read_only_copy_and_changes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "disc"
            game = disc_copy(source)
            tool = recorder(tmp)
            before = sorted((p.relative_to(source), p.stat().st_mtime_ns, p.read_bytes()) for p in source.rglob("*") if p.is_file())
            folders = [source, *(p for p in source.rglob("*") if p.is_dir())]
            for path in source.rglob("*"):
                path.chmod(stat.S_IRUSR | (stat.S_IXUSR if path.is_dir() else 0))
            for folder in folders:
                folder.chmod(stat.S_IRUSR | stat.S_IXUSR)
            try:
                self.assertTrue(self.check(game, tool)["ok"])
                env = {**os.environ, "BFE_FAMILY": "swbf2", "BFE_GAME_DIR": str(source), "BFE_SCRIPT_TOOL": str(tool),
                       "BFE_CONTENT_DIR": str(Path(tmp) / "out"), "PYTHONDONTWRITEBYTECODE": "1"}
                run = subprocess.run([sys.executable, str(HERE.parent / "tools/prepare.py"), "--check"], env=env,
                                     capture_output=True, text=True, timeout=120)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            finally:
                for folder in folders:
                    folder.chmod(stat.S_IRWXU)
                for path in source.rglob("*"):
                    path.chmod(stat.S_IRWXU if path.is_dir() else stat.S_IRUSR | stat.S_IWUSR)
            after = sorted((p.relative_to(source), p.stat().st_mtime_ns, p.read_bytes()) for p in source.rglob("*") if p.is_file())
            self.assertEqual(before, after)


if __name__ == "__main__":
    unittest.main()
