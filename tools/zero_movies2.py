"""The 2005 menu's backdrop movies: where each is in the player's own movie archive.

    python3 tools/zero_movies2.py        # writes movies/manifest.json in BFE_CONTENT_DIR's 2005 tree

The 2005 shell's movie archive (movies/shell.mvs, else the copy's own language's) holds the long
movies the front end plays behind its screens, each played by a MovieProperties of shell.lvl's
movie config that fades it in and out over one second; the localized archives also hold the
campaign's short transitions (other fades), which are left out. Nothing is decoded or copied: like
the 2004 movie index (zero_shell.write_movie_index), the manifest names each movie, its name hash
and where its Bink file is, and the client plays it from the player's game folder. A copy without
a movie archive gets a manifest with no movies: the menu then keeps the 2004 game's movies.
"""

import json
import mmap
import sys
from pathlib import Path

import zero_family
from zero_paths import GAME, PUBLIC, write_text_lf
from zero_retry import replace
from zero_shell import bink_info, movie_config, movie_index
from zero_sound import hexname

# The folder and record this writes, beside the 2005 tree's own (listed with its shared files).
FOLDER = "movies"
MANIFEST = f"{FOLDER}/manifest.json"
# The fade, in seconds, of the shell's backdrop movies (in and out).
BACKDROP_FADE = 1.0


def backdrop_movies(index, config):
    """The movies of the archive (in its order) that a backdrop MovieProperties plays."""
    played = {segment for props in config.values()
              if props["fadeIn"] == BACKDROP_FADE and props["fadeOut"] == BACKDROP_FADE
              for segment, _loops in props["segments"]}
    return [movie for movie in index if movie["hash"] in played]


def manifest(game=GAME):
    """The manifest for the 2005 copy at game (its _lvl_pc folder)."""
    paths = zero_family.profile(zero_family.SWBF2).archives(game)
    archive, shell = paths["movies"], paths["shell"]
    movies = {}
    if archive and Path(archive).is_file() and shell.is_file():
        config = movie_config(shell.read_bytes())
        install = Path(game).parents[2]
        try:
            name = Path(archive).relative_to(install).as_posix()
        except ValueError:
            name = Path(archive).name
        with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
            for movie in backdrop_movies(movie_index(data), config):
                info = bink_info(data, movie["offset"])
                movies[hexname(movie["hash"])] = {
                    "hash": hexname(movie["hash"]), "width": info["width"], "height": info["height"],
                    "frames": info["frames"], "fps": info["fps"], "duration": info["duration"],
                    "audio": bool(info["audio"]),
                    "source": {"archive": name, "offset": movie["offset"], "length": movie["length"]},
                }
    return {"version": 1, "backdrop": list(movies), "movies": movies}


def write(game=GAME, out=PUBLIC):
    """Writes out/movies/manifest.json; returns the manifest."""
    found = manifest(game)
    path = Path(out) / MANIFEST
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_suffix(".json.part")
    write_text_lf(part, json.dumps(found, indent=1) + "\n")
    replace(part, path)
    print(f"  menu movies: {len(found['backdrop'])}", flush=True)
    return found


if __name__ == "__main__":
    write()
    sys.exit(0)
