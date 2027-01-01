"""Where the tools read the retail game from.

By default, the Steam installation copied whole into data/game/install
(gitignored). BFE_GAME_DIR reads an installation in place instead: the folder
that holds GameData, such as Steam's "Star Wars Battlefront (Classic 2004)".
BFE_CONTENT_DIR moves the output, public/ by default, to another folder
(the desktop app's game data folder). The desktop app sets both.
"""

import json
import ntpath
import os
import stat
from contextlib import contextmanager
from pathlib import Path, PurePath
from uuid import uuid4

import zero_family
from zero_retry import replace, unlink

FAMILY = zero_family.current()
PROFILE = zero_family.profile(FAMILY)
ROOT = Path(__file__).resolve().parents[1]
INSTALL = (Path(os.environ["BFE_GAME_DIR"]) if os.environ.get("BFE_GAME_DIR") else ROOT.joinpath(*PROFILE.default_install_subpath)) / "GameData"
GAME = INSTALL.joinpath(*PROFILE.data_subpath)
PUBLIC = Path(os.environ["BFE_CONTENT_DIR"]) if os.environ.get("BFE_CONTENT_DIR") else ROOT / "public"


# The longest name a preparation writes below its content folder: a texture of the 2005 interface's catalogue
# (common/hud/ingame/, a folder of 64 digits, the name and what a file being written adds to it) inside a step's
# own work folder. A mod's player choices and its replaced game files go further.
DEEPEST_NAME = 230 if os.environ.get("BFE_BASE_CONTENT") else 180
EXTENDED = "\\\\?\\"


def extended(path, windows=os.name == "nt"):
    """The content folder `path` in the spelling Windows allows past 259 characters (two backslashes, a question
    mark, a backslash) when a file below it could be that long, else as given. A mod is prepared several folders
    deep in the player's application data; Windows, unless its long path setting is on, then answers "path not
    found". What is made from the folder (Path / name, a helper's environment) keeps the spelling. Compare it with
    another path only through `plain`."""
    if not windows:
        return path
    full = ntpath.normpath(str(path))
    if full.startswith((EXTENDED, "\\\\.\\")) or not (ntpath.isabs(full) and ntpath.splitdrive(full)[0]) or len(full) + 1 + DEEPEST_NAME < 260:
        return path
    return type(path)(EXTENDED + ("UNC" + full[1:] if full.startswith("\\\\") else full))


def plain(path):
    """`path` without the spelling `extended` gives, for a comparison or a message."""
    text = str(path)
    if text.startswith(EXTENDED + "UNC\\"):
        return "\\\\" + text[len(EXTENDED) + 4:]
    return text.removeprefix(EXTENDED)


def for_program(path):
    """`path` as another program (ffmpeg, the texture encoder) is handed it: the everyday spelling wherever Windows
    takes it, for not every program knows the long one."""
    short = plain(path)
    return short if len(short) < 260 else str(path)


class Mapped:
    """A game archive's bytes mapped from the file instead of read into memory: the parts the tools
    read are paged in from the file's cache (shared between processes that read the same archive)
    and nothing is copied. The 2005 game's voice-over archive alone is 739 MB, which every map's
    extraction used to hold. It answers what the tools ask of the bytes: slices and single bytes,
    len, find/rfind, `in`, startswith, index, count, decode and ==, and lends its buffer to struct,
    numpy and hashlib. Anything else fails loudly (mmap's own `in` would quietly say False)."""

    __slots__ = ("_map",)

    def __init__(self, mapping):
        self._map = mapping

    def __buffer__(self, flags):
        return memoryview(self._map)

    def __len__(self):
        return len(self._map)

    def __getitem__(self, key):
        return self._map[key]

    def __bytes__(self):
        return self._map[:]

    def find(self, sub, *span):
        return self._map.find(bytes([sub]) if isinstance(sub, int) else sub, *span)

    def rfind(self, sub, *span):
        return self._map.rfind(bytes([sub]) if isinstance(sub, int) else sub, *span)

    def __contains__(self, sub):
        return self.find(sub) != -1

    def index(self, sub, *span):
        at = self.find(sub, *span)
        if at < 0:
            raise ValueError("subsection not found")
        return at

    def count(self, sub):
        n, at = 0, self.find(sub)
        while at >= 0:
            n += 1
            at = self.find(sub, at + max(1, len(sub)))
        return n

    def startswith(self, prefix, start=0):
        return any(self._map[start:start + len(p)] == p for p in (prefix if isinstance(prefix, tuple) else (prefix,)))

    def decode(self, *args, **kwargs):
        return self._map[:].decode(*args, **kwargs)

    def __eq__(self, other):
        return bytes(self) == bytes(other)

    __hash__ = None


def read_archive(path):
    """path's bytes as a Mapped archive (an empty file as b""); on a Python without the buffer hook
    (before 3.12) read whole, as before."""
    import sys
    if sys.version_info < (3, 12):
        return Path(path).read_bytes()
    import mmap
    with open(path, "rb") as handle:
        if os.fstat(handle.fileno()).st_size == 0:
            return b""
        return Mapped(mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ))


def step_progress(fraction):
    """A tool that a preparation step runs says how far it is, when asked to (tools/prepare.py)."""
    if os.environ.get("BFE_STEP_PROGRESS"):
        print("@@" + json.dumps({"event": "progress", "progress": round(fraction, 3)}), flush=True)


def write_text_lf(path, text):
    """Write prepared text (JSON) with LF bytes on every platform: default
    text mode would translate newlines to CRLF on Windows, and a Windows
    preparation must produce the same bytes as a Linux one."""
    path.write_text(text, encoding="utf-8", newline="\n")


def holds(path, data):
    """Whether the file at path already holds exactly these bytes."""
    try:
        return os.stat(path).st_size == len(data) and Path(path).read_bytes() == data
    except OSError:
        return False


def same_bytes(first, second):
    """Whether two files hold the same bytes, read a megabyte at a time (a sound stream is hundreds of
    megabytes). Two links to one file (tools/zero_stream_cache.py) are not read at all."""
    try:
        one, other = os.stat(first), os.stat(second)
        if one.st_size != other.st_size:
            return False
        # Some network disks number no file, or give several one number: only a file that says it has more
        # than one name counts as linked.
        if one.st_ino and one.st_nlink > 1 and os.path.samestat(one, other):
            return True
        with open(first, "rb") as one, open(second, "rb") as other:
            while True:
                piece = one.read(1 << 20)
                if piece != other.read(1 << 20):
                    return False
                if not piece:
                    return True
    except OSError:
        return False


def atomic_write(path, data, label, *, sync=False):
    """Publish a complete file with ordinary creation permissions, including the caller's umask. With sync, its
    bytes are on disk before the rename and the rename is on disk after it (sync_folder), so that a power cut
    leaves the previous file or the new one, never a published name over bytes that were not written."""
    part = path.with_name(f".bfe-{label}-{uuid4().hex}.part")
    handle = part.open("xb")
    try:
        with handle:
            handle.write(data)
            if sync:
                handle.flush()
                os.fsync(handle.fileno())
        replace(part, path)
        if sync:
            sync_folder(path.parent)
    finally:
        unlink(part, missing_ok=True)


def sync_folder(folder):
    """Put the renames in folder on disk where the platform has a call for it: a POSIX file system keeps a
    folder's entries in the folder itself, which fsync flushes; Windows has no such call for a folder. A file
    system that cannot flush a folder (some network ones) is left as it is."""
    if os.name != "posix":
        return
    try:
        descriptor = os.open(folder, os.O_RDONLY)
    except OSError:
        return
    try:
        os.fsync(descriptor)
    except OSError:
        pass
    finally:
        os.close(descriptor)


def replace_durably(part, path):
    """part.replace(path) for a file written under a temporary name: its bytes on disk before the rename, the
    rename on disk after it."""
    with open(part, "r+b") as handle:
        os.fsync(handle.fileno())
    replace(part, path)
    sync_folder(Path(path).parent)


def child(base, *parts):
    """base/parts, each part matched without regard to case where the exact
    spelling isn't there, and spelled as on disk; None when one is missing.
    On disk because outputs record these paths (zero_addon.source_name):
    Windows finds "_LVL_PC" and "SIDE" in AddOn/Tat3, which spells them
    "_lvl_pc" and "Side", and must record what Linux does, or the content
    fingerprint differs."""
    at = Path(base)
    for part in parts:
        try:
            names = [entry.name for entry in at.iterdir()]
        except OSError:
            return None
        name = part if part in names else next((name for name in names if name.lower() == part.lower()), None)
        if name is None:
            return None
        at = at / name
    return at


# The reparse tags of a name surrogate (a symbolic link, a junction or another mount point) carry this bit.
NAME_SURROGATE = 0x20000000


def is_link(info):
    """Whether lstat information (os.lstat, Path.lstat, os.DirEntry.stat(follow_symlinks=False)) is that of a
    link: a symbolic link, or on Windows a junction or another name surrogate, which lead somewhere else.

    Any other Windows reparse point is the file or folder itself: OneDrive's files and folders, a deduplicated
    or a compressed file. Those carry the reparse point attribute too and are refused nowhere, as the client's
    library check (Rust's FileType::is_symlink) does not refuse them."""
    if stat.S_ISLNK(info.st_mode):
        return True
    if not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        return False
    return bool(getattr(info, "st_reparse_tag", 0) & NAME_SURROGATE)


def beneath(root, relative):
    """root/relative for a name that comes from game data, refused (ValueError) unless the file stays under
    root: the name has no drive or leading separator and no "..", and no folder on the way to it is a link (a
    symbolic link, a Windows junction or another name surrogate: is_link), which would lead somewhere else.

    Decided from the parts of the name and from what each folder is, never by comparing two spellings of a
    path the system resolved. Path.resolve() of a file that does not exist yet answers on Windows with or
    without the long-path prefix (two backslashes, a question mark, a backslash) depending on whether the
    file's folder appeared between its two lookups, as it does when another thread is writing beside it, and a
    path with the prefix never compares as lying under one without it. The root itself may be reached through
    links (a content folder on another drive): only what lies below it is checked."""
    name = PurePath(relative)
    parts = name.parts
    if not parts or name.anchor or ".." in parts:
        raise ValueError(f"output path escapes the family root: {relative}")
    at = Path(root)
    for part in parts[:-1]:
        at = at / part
        try:
            info = at.lstat()
        except (FileNotFoundError, NotADirectoryError):
            break  # Not made yet: nothing below it either.
        if is_link(info):
            raise ValueError(f"output path passes through a link: {relative}")
    return Path(root).joinpath(*parts)


def resolve(base, *parts):
    """base/parts, trying exact spelling first, then case-insensitive match
    on disk, falling back to exact base/parts when absent (for messages)."""
    direct = Path(base).joinpath(*parts)
    if direct.exists():
        return direct
    return child(base, *parts) or direct


def install_dir(game):
    """The folder holding Battlefront*.exe and AddOn: GameData in a normal
    install, or the mounted disc / direct-data root when Data/_LVL_PC or
    _LVL_PC sits directly inside it."""
    p = Path(game)
    if p.name.lower() == "_lvl_pc":
        if len(p.parents) >= 2 and p.parent.name.lower() == "data":
            return p.parents[1]
        if len(p.parents) >= 1:
            return p.parent
    return p


def install_root(game):
    """The folder the copy is installed in: the one holding GameData in a normal install (what paths shown to the
    player and recorded in prepared files start from, "GameData/..."), or the mounted disc or folder holding
    Data/_LVL_PC or _LVL_PC directly. A copy at the root of a drive has no folders above it to count."""
    folder = install_dir(game)
    return folder.parent if folder.name.lower() == "gamedata" else folder


def shown_from_install(text, game):
    """text with the install root's own path taken out of it, for the player (paths from GameData on)."""
    root, text = plain(install_root(game)), text.replace(EXTENDED + "UNC\\", "\\\\").replace(EXTENDED, "")
    return text.replace(root if root.endswith(os.sep) else root + os.sep, "")


def _has_lvl_markers(folder, prof):
    if not folder.is_dir():
        return False
    if prof.id == zero_family.SWBF2:
        return (child(folder, "side") is not None
                and all(child(folder, name) is not None
                        for name in ("common.lvl", "core.lvl", "mission.lvl", "ingame.lvl", "shell.lvl")))
    return child(folder, "SIDE") is not None and child(folder, "Common") is not None


def resolve_game_layout(root, prof):
    """Locate (install_dir, game_lvl_pc) under root: standard GameData/Data/_LVL_PC
    (exact spelling first, then case-insensitive), else a mounted disc or direct
    folder holding Data/_LVL_PC, _LVL_PC, or the level files directly."""
    exact_install = root / "GameData"
    exact_game = exact_install.joinpath(*prof.data_subpath)
    if exact_game.is_dir():
        return exact_install, exact_game
    gd = child(root, "GameData")
    if gd is not None:
        lvl = child(gd, *prof.data_subpath)
        if lvl is not None and lvl.is_dir():
            return gd, lvl
    for parts in (prof.data_subpath, (prof.data_subpath[-1],)):
        direct = child(root, *parts)
        if direct is not None and direct.is_dir():
            return root, direct
    if _has_lvl_markers(root, prof):
        return root, root
    fallback_install = gd or exact_install
    return fallback_install, child(fallback_install, *prof.data_subpath) or fallback_install.joinpath(*prof.data_subpath)


if FAMILY == zero_family.SWBF2:
    parent = INSTALL.parent.resolve()
    # Helpers start in the project directory. Give them the caller's exact
    # installation and output locations before the working directory changes.
    if os.environ.get("BFE_GAME_DIR"):
        os.environ["BFE_GAME_DIR"] = str(parent)
    if os.environ.get("BFE_CONTENT_DIR"):
        PUBLIC = extended(PUBLIC.absolute())
        os.environ["BFE_CONTENT_DIR"] = str(PUBLIC)
    INSTALL, GAME = resolve_game_layout(parent, PROFILE)
else:
    if not GAME.exists():
        INSTALL, GAME = resolve_game_layout(INSTALL.parent, PROFILE)
    PUBLIC = extended(PUBLIC.absolute() if os.name == "nt" else PUBLIC)


@contextmanager
def shared_lock(name):
    """Holds <PUBLIC>/.locks/<name>.lock exclusively across processes, so
    parallel extractions (tools/prepare.py) take turns writing what they
    share: a side's units, common/, the audio index and streams."""
    with file_lock(PUBLIC / ".locks" / f"{name}.lock"):
        yield


@contextmanager
def file_lock(path, *, blocking=True):
    """Hold the file exclusively. Optional sound maintenance can decline to wait for another writer."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a+b") as handle:
        if os.name == "nt":
            import msvcrt
            import time
            handle.seek(0)
            while True:
                try:
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    if not blocking:
                        raise
                    time.sleep(0.2)
            try:
                yield
            finally:
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | (fcntl.LOCK_NB if not blocking else 0))
            try:
                yield
            finally:
                fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
