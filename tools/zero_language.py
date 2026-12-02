"""Which language's files a copy of the game has, and which the tools read.

Two archives come per language, each in a folder named for it: the shared
one, Common/<language>/common.lvl, and the front end's,
Shell/<language>/shell.lvl (an add-on's movie config is its own
Shell/<language>/shell.lvl). Everything else is one file whatever the
language: the text (core.lvl holds a table per language; the Steam copy's
has english, french, german, italian, spanish and uk_english), the fonts
(core.lvl's, which have the accented letters), the sound and voices
(Sound/), the movies (Movies/), the loading pictures, worlds and armies.

The Steam copy holds five folders: ENG, FRE, GER, ITA and SPA. ENG's
archives are complete. Each of the others holds one picture: the victory
and defeat banner in Common (tools/zero_end_picture.py takes it from the
folder read here), the legal screen in Shell (not used). Copies sold in one
language are reported to hold that language's folder alone, complete: FRE
and no ENG.

So the tools read English where a copy has it, and nothing changes for
such a copy. Otherwise they read the folder whose archive is the largest (a
complete one rather than a one-picture one), the first by name among
equals. Common and Shell are chosen each by itself, so a copy with one
folder renamed to ENG and the other not prepares too. Folder and archive
names match without regard to case (child in tools/zero_paths.py). What is
prepared doesn't say which folder it came from (recorded), so the same
archives give the same content whatever their folder is called.

The text is read in English as well where core.lvl has it, as the Steam
copy's does: the bots' names and the labels are part of what players must
share to meet online (the content fingerprint, docs/desktop.md). A core.lvl
without English text is read in the copy's own language, else in the first
it has.
"""

from pathlib import Path

import zero_family
from zero_locl import languages
from zero_paths import GAME, child, resolve

ENGLISH = "ENG"
# A language's folder and its text's name in core.lvl, for the five the Steam
# copy has. Any other folder is read just the same, and named as spelled.
TEXT = {"ENG": "english", "FRE": "french", "GER": "german", "ITA": "italian", "SPA": "spanish"}


def size(path):
    try:
        return path.stat().st_size
    except OSError:
        return 0


def archive(folder, name):
    """folder/<language>/name for the language the tools read (English, else
    the largest), spelled as on disk; None when no language folder there
    holds one."""
    if folder is None:
        return None
    # Always from the folder's listing, never the name asked for: a file system that ignores case (Windows,
    # macOS) would otherwise give back the asked spelling, and another the one on disk.
    try:
        entries = sorted((entry for entry in Path(folder).iterdir() if entry.is_dir()), key=lambda entry: entry.name.lower())
    except OSError:
        return None
    found = [path for path in (child(entry, name) for entry in entries) if path and path.is_file()]
    english = [path for path in found if path.parent.name.upper() == ENGLISH]
    # Two spellings of the English folder (only where case matters): the one spelled as asked.
    return next((path for path in english if path.parent.name == ENGLISH), next(iter(english), max(found, key=size, default=None)))


def on_disk(game, name):
    """game/name spelled as on disk (Common, Shell), else as asked, for the message."""
    return child(game, name) or resolve(game, name)


def common_archive(game=GAME, family=None):
    """The shared archive. For swbf1, in the language folder (English when
    none, for the message); for swbf2, directly under _lvl_pc."""
    if not zero_family.profile(family).language_folders:
        return resolve(game, "common.lvl")
    return archive(on_disk(game, "Common"), "common.lvl") or Path(game) / "Common" / ENGLISH / "common.lvl"


def shell_archive(game=GAME, family=None):
    """The front end's archive, as common_archive."""
    if not zero_family.profile(family).language_folders:
        return resolve(game, "shell.lvl")
    return archive(on_disk(game, "Shell"), "shell.lvl") or Path(game) / "Shell" / ENGLISH / "shell.lvl"


# The 2005 game's movie archives carry their language in the name: shell.mvs is the English one, and a copy
# in another language has shellfr.mvs, shellgr.mvs, shellit.mvs, shellsp.mvs or shelluk.mvs (the same for
# crawl, ingame, training and trailer). A copy sold in one language holds only its own: a French disc copy
# has shellfr.mvs and no shell.mvs. The suffix for each language core.lvl names its text in.
MOVIE_SUFFIX = {"english": "", "french": "fr", "german": "gr", "italian": "it", "spanish": "sp", "uk_english": "uk"}


def movie_archive(folder, name="shell", core=None):
    """folder/<name>.mvs, else the same movie archive in a language the copy has (<name><suffix>.mvs,
    MOVIE_SUFFIX), spelled as on disk; None when the folder holds none. The unsuffixed name is taken first, so
    a copy that has it reads as it always did; among the others, the language core.lvl's text is in (core: a
    function giving its bytes, read only when there is a choice), else the one whose name sorts earliest."""
    # Always from the folder's listing, never the name asked for: the 2004 movie index records the archive's
    # path, and a file system that ignores case (Windows, macOS) would otherwise give back the asked spelling.
    if folder is None:
        return None
    try:
        entries = sorted((entry for entry in Path(folder).iterdir() if entry.is_file()), key=lambda entry: entry.name.lower())
    except OSError:
        return None
    suffixes = {suffix: language for language, suffix in MOVIE_SUFFIX.items()}
    found = {}
    for entry in entries:
        stem, dot, extension = entry.name.lower().rpartition(".")
        if dot and extension == "mvs" and stem.startswith(name.lower()) and stem[len(name):] in suffixes:
            suffix = stem[len(name):]
            # Two spellings of one name (only where case matters): the one spelled as asked.
            if suffix not in found or entry.name == f"{name}{suffix}.mvs":
                found[suffix] = entry
    if "" in found:
        return found[""]
    if len(found) > 1 and core is not None:
        try:
            have = languages(core())
        except (OSError, ValueError):
            have = []
        for language in have:
            if MOVIE_SUFFIX.get(language) in found:
                return found[MOVIE_SUFFIX[language]]
    return next(iter(found.values()), None)


def recorded(path, family=None):
    """A language archive as outputs record it: under the English folder's
    name whatever the copy's is and however it is spelled
    ("Common/ENG/common.lvl" for Common/FRE/common.lvl and for
    common/eng/COMMON.LVL). Families without language folders record the
    archive's name directly ("common.lvl"). The record is in the content
    fingerprint, so the same archive must give the same record: a folder's
    name is not content, and the archive's checksum beside the name says
    which it is."""
    path = Path(path)
    if not zero_family.profile(family).language_folders:
        return path.name.lower()
    folder = {"common": "Common", "shell": "Shell"}.get(path.parent.parent.name.lower(), path.parent.parent.name)
    return f"{folder}/{ENGLISH}/{path.name.lower()}"


def text(core, game=GAME, family=None):
    """The language the tools read core.lvl's text in (core: its bytes):
    english where it has it, else the language of the copy's Common folder,
    else the first it has."""
    have = languages(core)
    if not zero_family.profile(family).language_folders:
        return "english" if "english" in have else (have[0] if have else "english")
    own = TEXT.get(common_archive(game, family=family).parent.name.upper())
    return next((name for name in ("english", own) if name in have), have[0] if have else "english")


def named(code):
    """A language as a player reads it: "French" for FRE or french, any
    other as it is spelled."""
    name = TEXT.get(code.upper(), code)
    return name.replace("_", " ").capitalize() if name.islower() else name


def found(game=GAME, family=None):
    """What a copy has and the tools read, for the check's report and the
    run's log: the folders chosen in Common and Shell (None when there is
    none), the text's language, and the sentence saying so."""
    game = Path(game)
    if not zero_family.profile(family).language_folders:
        try:
            words = text(resolve(game, "core.lvl").read_bytes(), game, family=family)
        except OSError:
            words = None
        message = (f"This copy's game files are in {named(words)}." if words
                   else "This copy's game files have no language folders.")
        return {"common": None, "shell": None, "text": words, "message": message}
    common, shell = archive(on_disk(game, "Common"), "common.lvl"), archive(on_disk(game, "Shell"), "shell.lvl")
    try:
        words = text(resolve(game, "core.lvl").read_bytes(), game, family=family)
    except OSError:
        words = None
    parts = [(named(path.parent.name), f"{part}/{path.parent.name}") for part, path in (("Common", common), ("Shell", shell)) if path]
    names = list(dict.fromkeys(name for name, _ in parts))
    if not parts:
        message = "This copy has no language folder with the game's shared files in it."
    elif names == [named(ENGLISH)]:
        message = "This copy's game files are in English."
    elif len(names) == 1:
        message = f"This copy's game files are in {names[0]} ({' and '.join(folder for _, folder in parts)})."
    else:
        message = f"This copy's game files are in {' and '.join(f'{name} ({folder})' for name, folder in parts)}."
    if parts and words and named(words) not in names:
        message += f" Menus and messages are shown in {named(words)}."
    return {"common": common.parent.name if common else None, "shell": shell.parent.name if shell else None, "text": words,
            "message": message}
