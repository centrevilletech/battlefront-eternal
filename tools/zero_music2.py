"""The 2005 menu's music and transition sound, for a library without the 2004 game.

    python3 tools/zero_music2.py        # writes music/ in BFE_CONTENT_DIR's 2005 tree

The 2005 game's sound/shell.lvl names its menu music as the 2004 game's does, so zero_shell reads both.
The transition whooshes it still names (shell_transition1 to 10) have no samples in the game; the planet
zoom of its Galactic Conquest, built the same way, takes their place.
Writes the sounds and music/music.json (shell.json's "music" and "whooshes"). A copy without the archive
gets empty lists: the menu then plays neither.
"""

import json
import struct
import subprocess
import sys
from pathlib import Path

import zero_family
from zero_paths import GAME, PUBLIC, write_text_lf
from zero_shell import archive_samples, encode_audio, render_whoosh, write_music
from zero_sound import archive_contents
from zero_sound2 import config_objects

# The folder and record this writes, beside the 2005 tree's own (listed with its shared files).
FOLDER = "music"
MANIFEST = f"{FOLDER}/music.json"
WHOOSH = "meta_zoom_in"


def write_transition(folder, objects, sound, bank):
    """Some editions lack the planet zoom or a sample it references. Keep the music."""
    path = folder / f"{WHOOSH}.flac"
    try:
        samples = archive_samples(sound)
        if bank.is_file():
            samples.update(archive_samples(bank.read_bytes()))
        whoosh = render_whoosh(objects, samples, WHOOSH)
        if whoosh:
            encode_audio(path, whoosh, 44100, 2, "flac")
            return [f"/{FOLDER}/{path.name}"]
    except (OSError, TypeError, ValueError, LookupError, ImportError, ArithmeticError,
            struct.error, subprocess.SubprocessError) as error:
        path.unlink(missing_ok=True)
        print(f"  menu transition unavailable: {error}", file=sys.stderr)
    return []


def write(game=GAME, out=PUBLIC):
    """Writes out/music/; returns its record."""
    folder = Path(out) / FOLDER
    folder.mkdir(parents=True, exist_ok=True)
    paths = zero_family.profile(zero_family.SWBF2).archives(game)
    archive = paths["sound"]
    music, whooshes = [], []
    if archive.is_file():
        sound = archive.read_bytes()
        contents = archive_contents(sound)
        objects = config_objects(sound, contents["configs"])
        music = write_music(folder, sound, contents, objects, f"/{FOLDER}")
        whooshes = write_transition(folder, objects, sound, paths["bank"])
    record = {"music": music, "whooshes": whooshes}
    write_text_lf(Path(out) / MANIFEST, json.dumps(record, indent=1) + "\n")
    return record


if __name__ == "__main__":
    write()
    sys.exit(0)
