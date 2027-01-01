"""The 2005 receipt's inventory of prepared files."""

from contextlib import contextmanager
import hashlib
import json
import os
import ntpath
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import stat
import tempfile
import threading

import ktx2
from zero_paths import is_link, plain, same_bytes
from zero_retry import replace, rmtree, unlink
from zero_sound_health import old_manifest_directory, original_part

MACHINERY = {".prepare.lock", ".locks", ".prepare-swbf2.json", ".prepare-swbf2.tmp", ".prepare.json",
             ".prepare.tmp", ".bfe-family.json", ".bfe-import.json", "missions.json"}
BODY = re.compile(r"scripts/([0-9a-f]{64})\.luac")
HUD_IMAGE = re.compile(r"maps/[^/]+/hud/([0-9a-f]{64})\.png")
RECORDS = {"map": "map.json", "side": "units.json", "common": "common.json"}
# The loading screen and the battle interface the shared step writes beside the shared animations: without
# them the menus offer no 2005 battle and a battle has no HUD.
INTERFACE_RECORDS = ("common/shell/load2.json", "common/hud/presentation.json")
# What the 2005 loading screen writes in common/shell: anything else there is the 2004 shell.
LOADING_SCREEN = {"load2.json", "load"}


def _system_files():
    names, prefixes = set(), []
    text = Path(__file__).with_name("system-files.txt").read_text(encoding="utf-8")
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if not line.isascii():
            raise ValueError(f"system-files.txt names a file in other than ASCII: {line!r}")
        if line.endswith("*"):
            prefixes.append(line[:-1].lower())
        else:
            names.add(line.lower())
    return frozenset(names), tuple(prefixes)


SYSTEM_NAMES, SYSTEM_PREFIXES = _system_files()


def system_file(name):
    """Whether a file of this name is one an operating system or a file browser drops into a folder it shows
    (Thumbs.db, desktop.ini, .DS_Store, ...): tools/system-files.txt, which the client's library check builds
    in, so that both leave the same files out of a library. Never a product, never a reason to prepare again."""
    if not name.isascii():
        return False
    low = name.lower()
    return low in SYSTEM_NAMES or low.startswith(SYSTEM_PREFIXES)


def _system_entry(path):
    """A regular file of a system file's name (a folder of that name is not one)."""
    return system_file(path.name) and stat.S_ISREG(path.lstat().st_mode)


class PayloadReadError(OSError):
    """An interior read failed after the receipts and marker identified the 2005 tree."""


class OutputConflict(ValueError):
    """Files the step cannot account for. Retrying alone cannot resolve this."""

    def __init__(self, root, files):
        # Moving a blocking folder also moves every unlisted file inside it.
        names = dict.fromkeys(files)
        self.files = [rel for rel in names if not any(p.as_posix() in names for p in PurePosixPath(rel).parents)]
        super().__init__(f"{self.message(self.files[0])} The prepared folder is {plain(root)}.")

    @staticmethod
    def message(rel):
        return (f"Move {rel} to a backup outside the prepared folder, then run preparation again. "
                "The path changed or was not produced by this preparation.")

    def failures(self, key):
        return [{"id": key, "error": self.message(rel), "cause": "conflict", "file": rel} for rel in self.files]


def destination_origin(root, *, initializing=False, client_handover=None):
    """Identify the destination before opening its lock, and again while holding it."""
    def refuse(detail):
        raise ValueError(f"Cannot prepare the 2005 game in {root}: {detail}. The folder was left intact.")

    def record(path):
        check_existing(path, directory=False)
        try:
            return json.loads(path.read_bytes())
        except (ValueError, UnicodeError):
            return None

    from prepare import COMMON_VERSION, MAP_IMPORT_VERSION, SIDE_EXPORT_VERSION, STATE_VERSION
    from zero_mission2 import PREPARED_VERSION
    check_existing(root, directory=True)
    if not root.exists():
        return "empty"
    names = {p.name for p in root.iterdir() if not _system_entry(p)}
    for name in (".prepare.lock", ".prepare-swbf2.json", ".prepare.json", ".bfe-family.json"):
        check_existing(root / name, directory=False)
    if not names or initializing and names == {".prepare.lock"}:
        return "empty"
    if (names == {".prepare.lock", ".bfe-family.json"}
            and record(root / ".bfe-family.json") == {"family": "swbf2", "format": 1}
            and (initializing or client_handover and client_handover(root / ".prepare.lock"))):
        return "empty"
    if ".bfe-family.json" in names:
        marker = record(root / ".bfe-family.json")
        if isinstance(marker, dict) and marker.get("family", "swbf2") != "swbf2":
            refuse("the marker names a different game")
    origin = None
    for name in (".prepare.json", ".prepare-swbf2.json"):
        if name not in names:
            continue
        data = record(root / name)
        if not isinstance(data, dict):
            refuse(f"{name} is not a 2005 record")
        stamps = ("version", "mapImportVersion", "muzzleVersion", "commonVersion")
        if (name == ".prepare.json" and data.get("complete") is True
                and all(type(data.get(k)) is int for k in stamps)
                and tuple(data[k] for k in stamps) == (STATE_VERSION, MAP_IMPORT_VERSION, SIDE_EXPORT_VERSION, COMMON_VERSION)
                and data.get("skipped") == [] and data.get("failed") == []):
            refuse("the released game accepts .prepare.json as a current 2004 record")
        generation = data.get("swbf2Version")
        if data.get("family") != "swbf2" or type(generation) is not int or not 0 < generation <= PREPARED_VERSION:
            refuse(f"{name} does not identify a supported 2005 generation")
        if name == ".prepare.json":
            game = data.get("game")
            if (data.get("version") != STATE_VERSION or not isinstance(game, str)
                    or not (PurePosixPath(game).is_absolute() or PureWindowsPath(game).is_absolute())
                    or type(data.get("complete")) is not bool or not isinstance(data.get("done"), list)
                    or not all(isinstance(step, str) for step in data["done"])):
                refuse("the old record does not match an early 2005 preparation")
            origin = "early"
        elif not origin:
            origin = "dedicated"
    if not origin:
        refuse("the nonempty folder has no 2005 preparation record")
    read_error = None

    @contextmanager
    def check_payload():
        nonlocal read_error
        try:
            yield
        except OSError as error:
            # Continue checking other products. A foreign product vetoes even a lock probe.
            if read_error is None:
                read_error = error

    # A genuine receipt cannot authorize overwriting a different game's payload.
    for folder, leaf, released_keys in (("common", "common.json", ("holograms", "rasterHud")),
                                         ("maps", "map.json", ("world", "missions")),
                                         ("sides", "units.json", ("firstPersonBones", "wantedEffects"))):
        parent = root / folder
        with check_payload():
            check_existing(parent, directory=True)
            if not parent.is_dir():
                continue
            if folder == "common":
                # The 2004 shell (its catalog, movies, ...) shares the folder name with the 2005 loading
                # screen, which writes only its manifest and its pictures there.
                shell = parent / "shell"
                if "shell" in {p.name for p in parent.iterdir()} and (
                        not shell.is_dir()
                        or {p.name for p in shell.iterdir() if not _system_entry(p)} - LOADING_SCREEN):
                    refuse("the folder contains the 2004 shell")
                rows = [parent]
            else:
                rows = [p for p in parent.iterdir() if not _system_entry(p)]
            for directory in rows:
                with check_payload():
                    check_existing(directory, directory=True)
                    path = directory / leaf
                    check_existing(path, directory=False)
                    if path.is_file():
                        data = record(path)
                        if isinstance(data, dict) and (data.get("family", "swbf2") != "swbf2"
                                or "family" not in data and all(k in data for k in released_keys)):
                            refuse(f"{path.relative_to(root)} identifies 2004 content")
    if read_error is not None:
        raise PayloadReadError(str(read_error)) from read_error
    return origin


def same_game(saved, game):
    """The recorded folder is this one: an absolute spelling of the same
    folder (the same spelling, or reached by another: a link, another case
    or separator on a folding disk, an 8.3 alias), as the client's own
    record check reads it. A relative or unreadable spelling names no copy
    here, and a damaged one only loses the resume, never the run. Both
    games' records use it."""
    if not isinstance(saved, str) or not saved or not os.path.isabs(saved):
        return False
    if saved == str(game):
        return True
    try:
        return os.path.samefile(saved, game)
    except (OSError, ValueError):
        return False


def moved_here(saved, game):
    """The copy the record names moved: its folder is gone (the game reinstalled elsewhere, another drive
    letter, a renamed user, the library taken to another computer, by either system's spelling) and `game`,
    a copy of the same game, is here. Its record is this copy's: what was prepared stands (the preparation
    still checks what it reads from the copy, such as the missions' inputs) and the record names the new
    place from now on. A folder that is still there is another copy."""
    if not isinstance(saved, str) or not saved:
        return False
    if not (PurePosixPath(saved).is_absolute() or PureWindowsPath(saved).is_absolute()):
        return False
    try:
        return not os.path.exists(saved) and Path(game).is_dir()
    except (OSError, ValueError):
        return False


def same_or_moved(saved, game):
    """The record's copy is this one, by another spelling or moved here (same_game, moved_here)."""
    return same_game(saved, game) or moved_here(saved, game)


def maps_compatible(recorded, current):
    """Generations 17 to 21 only changed 2004 maps (see swbf2_tree.rs)."""
    return type(recorded) is int and (recorded == current or 16 <= recorded < current <= 21)


class Receipt:
    """Read only the fields that affect a 2005 resume. Publish a stable, atomic receipt."""

    def __init__(self, path, game):
        from prepare import COMMON_VERSION, MAP_IMPORT_VERSION, SIDE_EXPORT_VERSION, STATE_VERSION
        self.path = path
        self.lock = threading.RLock()  # The textures step saves beside the steps that end.
        try:
            saved = json.loads(path.read_bytes())
        except (FileNotFoundError, ValueError):
            saved = {}
        if (not isinstance(saved, dict) or saved.get("family") != "swbf2" or not same_or_moved(saved.get("game"), game)
                or saved.get("version") != STATE_VERSION or not isinstance(saved.get("done"), list)
                or not all(isinstance(k, str) for k in saved["done"])):
            saved = {}
        done = saved.get("done", [])
        if not maps_compatible(saved.get("mapImportVersion"), MAP_IMPORT_VERSION):
            done = [k for k in done if not k.startswith("map:")]
        for field, version, prefix in (("muzzleVersion", SIDE_EXPORT_VERSION, "side:"),
                                       ("commonVersion", COMMON_VERSION, "common")):
            if saved.get(field) != version:
                done = [k for k in done if not k.startswith(prefix)]
        # The same copy keeps the spelling it was recorded with; one that moved here is recorded where it is now.
        recorded_game = saved.get("game") if saved and same_game(saved.get("game"), game) else str(game)
        self.data = dict(version=STATE_VERSION, game=recorded_game, family="swbf2", done=done,
                         mapImportVersion=MAP_IMPORT_VERSION, muzzleVersion=SIDE_EXPORT_VERSION,
                         commonVersion=COMMON_VERSION, swbf2Version=saved.get("swbf2Version"),
                         missionInputs=saved.get("missionInputs"), outputs=saved.get("outputs"),
                         previousOutputs=saved.get("previousOutputs"), sharedFiles=saved.get("sharedFiles"),
                         addOns=[], skippedAddOns=[], failed=[], skipped=[], failures=[])
        # What the tree was prepared with (the Enhanced sound or not) stays in every rewrite of the record until
        # the run's end writes it anew: an update stopped half way is resumed with the same choice.
        if isinstance(saved.get("extras"), dict):
            self.data["extras"] = saved["extras"]

    def done(self, key):
        return key in self.data["done"]

    def mark(self, key):
        with self.lock:
            self.data["done"].append(key)
            self.save()

    def save(self, **fields):
        with self.lock:
            self._save(fields)

    def _save(self, fields):
        self.data.update(fields)
        data = json.dumps(self.data, indent=1, sort_keys=True).encode("utf-8")
        if self.path.exists() and self.path.read_bytes() == data:
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temp = self.path.with_suffix(".tmp")
        unlink(temp, missing_ok=True)
        with temp.open("xb") as target:
            target.write(data)
        replace(temp, self.path)


def workspace(root):
    """A surviving extractor can only write into its own run's working directory."""
    locks = root / ".locks"
    locks.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(prefix="products-", dir=locks)


def new_workspace(root):
    """The working folder of one step's run, kept until the step's products are installed; one a stopped run
    left behind is removed by clear_workspaces at the next start."""
    locks = root / ".locks"
    locks.mkdir(parents=True, exist_ok=True)
    return Path(tempfile.mkdtemp(prefix="products-", dir=locks))


def clear_workspaces(root):
    locks = root / ".locks"
    if locks.is_dir():
        for path in locks.iterdir():
            if re.fullmatch(r"products-[a-z0-9_]{8}", path.name) and path.is_dir():
                rmtree(path)


def check_kind(path, info):
    """A plain file or folder: not a link (a symbolic link, a junction), not a device or a pipe. A OneDrive,
    deduplicated or compressed file is one (zero_paths.is_link)."""
    if is_link(info) or not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
        raise ValueError(f"Expected a plain file or folder at {path}")


def check_existing(path, *, directory):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return
    check_kind(path, info)
    if directory != stat.S_ISDIR(info.st_mode):
        raise ValueError(f"Unexpected file type at {path}")


def _reserved(name):
    return ntpath.isreserved(name) if hasattr(ntpath, "isreserved") else PureWindowsPath(name).is_reserved()


def component(name):
    if (not isinstance(name, str) or not name or name in (".", "..") or name.endswith((" ", "."))
            or any(ord(c) < 32 or c in '/\\:<>"|?*' for c in name) or _reserved(name)):
        raise ValueError(f"Invalid prepared file name {name!r}")
    return name


def relative_name(name):
    if not isinstance(name, str):
        raise ValueError("Invalid prepared path")
    for part in name.split("/"):
        component(part)
    return name


# Drawing-only extras the receipt does not list: the list of suns, which a preparation writes with the shared
# step and the menu's content additions add to a library prepared before it existed (tools/zero_sun.py). A
# library plays with or without them, so they never decide whether a step is done. The client's own check of a
# library leaves the same folder out (UNLISTED in rust/bfe-desktop/src/swbf2_tree.rs): one rule on both sides.
STEP_EXTRAS = ("common/sky",)
# Voice streams are installed once after the maps, outside individual steps.
UNLISTED = (*STEP_EXTRAS, "audio/voices")


def unlisted(rel):
    return any(rel == top or rel.startswith(top + "/") for top in UNLISTED)


# The optional drawing-only packs' folders, each written by optional steps of its own (step keys "<folder>:...") and
# listed with the shared files once its step ends, never in the receipt's plan: the water of a world without a
# terrain grid, the pieces units break into, the pulse values of the maps' energy materials (energy/<map>.json),
# the props attached to placed objects, a map's haze, its sky's colours, the list of the menu's movies, the aiming
# reticle's shapes and the menu's music.
# A library plays without them, and a pack stopped before it was listed is built again by its own
# step, so a file there never decides whether a core step is done. The client's check of a library walks past the
# same folders (OPTIONAL_PACKS in rust/bfe-desktop/src/swbf2_tree.rs): one rule on both sides.
OPTIONAL_PACKS = ("water", "pieces", "energy", "attached", "haze", "domes", "movies", "reticles", "music")


# The list the encoder keeps in each textures folder (tools/ktx2.py).
COPY_LIST = "ktx2.json"


def texture_folder(folder):
    """Whether a folder of the library holds textures of a core step, which the textures step encodes."""
    parts = folder.split("/")
    return parts[0] in ("maps", "sides", "common") and len(parts) > 1 and parts[-1] == "textures"


def texture_copies(rows):
    """The paths among a core step's rows that are KTX2 copies of its textures: each .ktx2 beside its PNG, and
    the list of a folder with PNGs. The textures step makes them after the core (tools/zero_textures2.py), so
    they never decide whether the core step is done. The client's check of a library passes over the same files
    when no row lists them (texture_copy in rust/bfe-desktop/src/swbf2_tree/texture_copies.rs)."""
    if not isinstance(rows, list):
        return set()
    names = {row[0] for row in rows if isinstance(row, list) and row and isinstance(row[0], str)}
    folders = {folder for folder, _, name in (rel.rpartition("/") for rel in names)
               if name.endswith(".png") and texture_folder(folder)}
    return {rel for rel in names if rel.rpartition("/")[0] in folders
            and (rel.endswith("/" + COPY_LIST) or rel.endswith(".ktx2") and f"{rel[:-5]}.png" in names)}


def without_copies(rows):
    copies = texture_copies(rows)
    return [row for row in rows if not (isinstance(row, list) and row and isinstance(row[0], str)
                                          and row[0] in copies)] if copies else rows


def _describes(root, folder, record, sizes):
    """Whether an encoder's list is well formed and its folder is as it says: each PNG it names is there, beside
    a whole copy of its size or left out for a reason that is true of it. A list of another shape raises. The client's rule for a list no row names is the
    same (rust/bfe-desktop/src/swbf2_tree/texture_copies.rs)."""
    files, skipped = record["files"], record["skipped"]
    return (type(record["version"]) is int and record["version"] == 1 and not files.keys() & skipped.keys()
            and all("/" not in png and png.endswith(".png") and f"{folder}/{png}" in sizes
                    and ktx2.left_out(root / folder / png, why) for png, why in skipped.items())
            and all("/" not in png and png.endswith(".png") and f"{folder}/{png}" in sizes
                    and copy["ktx2"] == f"{png[:-4]}.ktx2" and re.fullmatch("[0-9a-f]{40}", copy["sha1"])
                    and all(type(copy[field]) is int for field in ("bytes", "width", "height"))
                    and sizes.get(f"{folder}/{copy['ktx2']}") == copy["bytes"]
                    and ktx2.whole(root / folder / copy["ktx2"], copy["bytes"], copy["width"], copy["height"])
                    for png, copy in files.items()))


def copy_lists(root, rows):
    """The encoder's lists among a core step's rows that describe their folders as they are on disk, by folder."""
    sizes = {row[0]: row[1] for row in rows}
    found = {}
    for rel in texture_copies(rows):
        folder, _, name = rel.rpartition("/")
        if name != COPY_LIST:
            continue
        try:
            record = json.loads((root / rel).read_bytes())
            if _describes(root, folder, record, sizes):
                found[folder] = record
        except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
            continue
    return found


def listed_copies(record):
    """The names in its folder that an encoder's list (copy_lists) answers for, itself among them."""
    return {COPY_LIST, *(copy["ktx2"] for copy in record["files"].values())} if record else set()


def _encoded_from(root, folder, record):
    """Whether an encoder's list (copy_lists) was made from the PNGs that are in the folder now."""
    try:
        return all(hashlib.sha1((root / folder / png).read_bytes()).hexdigest() == copy["sha1"]
                   for png, copy in record["files"].items())
    except OSError:
        return False


def unproven_lists(root, rows, recorded):
    """The encoder's lists among a core step's rows that nothing shows to be right: they do not describe their
    folders, or the receipt's rows (recorded, by path) lack them and the PNGs are not those they were made from."""
    lists = copy_lists(root, rows)
    found = set()
    for row in rows:
        folder, _, name = row[0].rpartition("/")
        if name == COPY_LIST and texture_folder(folder) and not (folder in lists and (
                recorded.get(row[0]) == row or _encoded_from(root, folder, lists[folder]))):
            found.add(row[0])
    return found & texture_copies(rows)


def _copies_stand(root, work, folder, record, written):
    """Whether every PNG an encoder's list names is written again as it was: the encoded ones by their hash, those
    it left out by the bytes they still have in the library (a new size can make one a texture to encode)."""
    return (f"{folder}/{COPY_LIST}" not in written
            and all(f"{folder}/{png}" in written for png in (*record["files"], *record["skipped"]))
            and _encoded_from(work, folder, record)
            and all(same_bytes(work / folder / png, root / folder / png) for png in record["skipped"]))


def listed(rows):
    """A receipt's rows of one step without those of files the inventory leaves out (a receipt written
    before the inventory left them out lists the suns with the shared step)."""
    if not isinstance(rows, list):
        return rows
    return [row for row in rows if not (isinstance(row, list) and row and isinstance(row[0], str) and unlisted(row[0]))]


def install_unlisted(root, work):
    """Move the unlisted files a step wrote in its working folder into the library (the shared step's list
    of suns), so a new preparation has them at once."""
    for top in STEP_EXTRAS:
        source = work / top
        if not source.is_dir():
            continue
        for path in sorted(source.rglob("*")):
            info = path.lstat()
            check_kind(path, info)
            if stat.S_ISREG(info.st_mode) and not path.name.startswith(".bfe-"):
                target = root / path.relative_to(work)
                check_existing(target, directory=False)
                target.parent.mkdir(parents=True, exist_ok=True)
                replace(path, target)


def group(rel):
    top, *parts = rel.split("/")
    low = top.lower()
    if (low in MACHINERY or low.startswith(".bfe-family.json.") and low.endswith(".tmp")
            or (top == "audio" and parts[:1] == ["enhanced"]) or unlisted(rel)):
        return None
    if top == "maps" and len(parts) >= 3 and parts[1] == "effects":
        return "effects:" + parts[0]
    if top in ("maps", "sides") and len(parts) >= 2:
        return ("map:" if top == "maps" else "side:") + parts[0]
    return "common" if top in ("common", "firstperson") else "*"


# What an addition of the suns stopped half way leaves beside the list (tools/zero_sun.py).
SUNS_PART = re.compile(r"common/sky/\.bfe-suns-[0-9a-f]{32}\.part")


def interrupted_file(rel):
    return rel == ".prepare-swbf2.tmp" or original_part(rel) or SUNS_PART.fullmatch(rel) is not None


def interrupted_directory(rel):
    if re.fullmatch(r"(?:scripts|maps/[^/]+/scripts)/tmp[a-z0-9_]{8}", rel):
        return "body"
    if old_manifest_directory(rel):
        return "sound.json"
    return None


def _file_row(path, rel, info):
    row = [rel, info.st_size]
    if BODY.fullmatch(rel) or rel.startswith("firstperson/"):
        with path.open("rb") as payload:
            row.append(hashlib.file_digest(payload, "sha256").hexdigest())
    return row


def inventory(root, *, verify_links=True, leftovers=None, standalone=False):
    """Read names from disk. Receipt strings are never used for filesystem access."""
    result = {}
    seen = set()
    # The dedicated server keeps mods beside a standalone library's maps.
    # Its mod records, sources and overlays never belong to the stock receipt.
    server_dir = os.environ.get("BFE_STANDALONE_SERVER_DIR")
    standalone = standalone or bool(server_dir and Path(server_dir) == root)

    def visit(folder):
        with os.scandir(folder) as children:
            for child in children:
                path = Path(child.path)
                rel = path.relative_to(root).as_posix()
                info = child.stat(follow_symlinks=False)
                if stat.S_ISREG(info.st_mode) and system_file(child.name):
                    continue
                check_kind(path, info)
                if standalone and rel == "mods" and stat.S_ISDIR(info.st_mode):
                    continue
                if rel.lower() == "bfe-content-manifest.json":
                    raise ValueError(f"Reserved archive name in prepared content: {rel}")
                if interrupted_file(rel) and stat.S_ISREG(info.st_mode):
                    if leftovers is not None:
                        leftovers.append(path)
                    continue
                if stat.S_ISDIR(info.st_mode) and (temp_name := interrupted_directory(rel)):
                    contents = list(path.iterdir())
                    if all(item.name == temp_name and stat.S_ISREG(item.lstat().st_mode) for item in contents):
                        for item in contents:
                            check_kind(item, item.lstat())
                        if leftovers is not None:
                            leftovers.extend([*contents, path])
                        continue
                key = group(rel)
                if key is None and not verify_links:
                    continue
                if key is not None:
                    component(child.name)
                    if rel.lower() in seen:
                        raise ValueError(f"Duplicate prepared path {rel}")
                    seen.add(rel.lower())
                if stat.S_ISDIR(info.st_mode):
                    visit(path)
                elif key is not None:
                    if rel.startswith("scripts/") and not BODY.fullmatch(rel):
                        raise ValueError(f"Expected a content-addressed script body at {rel}")
                    result.setdefault(key, []).append(_file_row(path, rel, info))

    check_existing(root, directory=True)
    if root.exists():
        visit(root)
    return {key: sorted(rows) for key, rows in result.items()}


def matches(rows, actual):
    """Order is immaterial. Sizes are integers, script hashes mandatory and content-addressed."""
    if not isinstance(rows, list) or len(rows) != len(actual):
        return False
    expected = {row[0]: row for row in actual}
    for row in rows:
        if not isinstance(row, list) or len(row) not in (2, 3):
            return False
        try:
            relative_name(row[0])
        except ValueError:
            return False
        if type(row[1]) is not int or row[1] < 0 or expected.pop(row[0], None) != row:
            return False
        if len(row) == 3 and not row[0].startswith("firstperson/") and row[0] != f"scripts/{row[2]}.luac":
            return False
    return not expected


def private_record(key):
    if key == "common":
        return "common/common.json"
    kind, _, name = key.partition(":")
    return f"{'maps' if kind == 'map' else 'sides'}/{name}/{RECORDS[kind]}"


def records_of(record):
    """The descriptor paths a step publishes last: none, one, or one per mission."""
    return () if not record else (record,) if isinstance(record, str) else tuple(record)


def core_present(key, rows, record=None):
    sizes = dict((row[0], row[1]) for row in rows)
    required = list(records_of(record)) or [private_record(key)]
    if key == "common":
        required.extend(("firstperson/manifest.json", "firstperson/anims.bin", *INTERFACE_RECORDS))
    if key.startswith("map:"):
        required.extend(f"maps/{key[4:]}/{rel}" for rel in ("geom.bin", "hud/catalog.json"))
    return all(sizes.get(path, 0) > 0 for path in required)


def named_image_matches(path):
    check_existing(path, directory=False)
    # RGBA at the published pixel limit plus PNG rows and container overhead.
    return (0 < path.stat().st_size <= (17 << 20)
            and hashlib.sha256(path.read_bytes()).hexdigest() == path.stem)


def shared_present(root, rows, banks):
    """Check the required bank, stream index and stored sample spans against plain files we enumerated."""
    if not banks:
        return True
    sizes = {row[0]: row[1] for row in rows}
    if not sizes.get("audio/index.json"):
        return False
    def read(name):
        if sizes.get(name, 0) <= 0:
            raise ValueError(f"Missing required sound record {name}")
        return json.loads((root / name).read_bytes())
    try:
        streams = set()
        for name in banks:
            bank = "audio/" + component(name)
            sound = read(bank + "/sound.json")
            length = sizes[bank + "/bank.bin"]
            if any(offset + frames * 2 > length for offset, frames, _ in sound["samples"].values()):
                return False
            streams.update(component(s) for s in sound["streams"])
        for name in streams:
            stream = "audio/streams/" + name
            length = sizes[stream + ".bin"]
            if any(offset + size > length for offset, size, _, _ in read(stream + ".json")["segments"].values()):
                return False
    except (KeyError, TypeError, AttributeError, ValueError):
        return False
    return True


def first_person_complete(root, rows):
    sizes = {r[0]: r[1] for r in rows}
    try:
        if not 0 < sizes.get("firstperson/manifest.json", 0) <= 8 << 20:
            return False
        manifest = json.loads((root / "firstperson/manifest.json").read_bytes())
        if manifest.get("version") != 2:
            return False
        names = [manifest["animsData"], *manifest["textures"].values()]
        for rig in manifest["rigs"].values():
            rel = rig["file"]
            if not rel.endswith(".json"):
                return False
            stem = rel[:-5]
            names.extend((rel, stem + ".bin", stem + "_index.bin"))
        return all(sizes.get("firstperson/" + relative_name(rel), 0) > 0 for rel in names)
    except (AttributeError, KeyError, OSError, TypeError, ValueError):
        return False


SOUND_INDEX = "audio/index.json"


def _output_path(root, rel, checked, conflicts):
    """Check parents first so a file blocking a folder is reported by its own name."""
    parts = relative_name(rel).split("/")
    path = root
    for index, name in enumerate(parts):
        path = path / name
        directory = index < len(parts) - 1
        if directory and path in checked:
            continue
        try:
            info = path.lstat()
        except FileNotFoundError:
            return root / rel
        check_kind(path, info)
        if directory != stat.S_ISDIR(info.st_mode):
            # The spelling requested by the extractor can differ from the one
            # the player sees on a folding disk. Report the latter.
            actual = root
            for part in parts[:index + 1]:
                actual = next((p for p in actual.iterdir() if p.name.lower() == part.lower()), actual / part)
            conflicts.append(actual.relative_to(root).as_posix())
            return None
        if directory:
            checked.add(path)
    return path


class _Backups:
    """One fresh folder per publication, only if there is something to keep."""

    def __init__(self, root, key):
        self.root, self.key = root, key
        self.directory = None

    def path(self, rel):
        if self.directory is None:
            locks = self.root / ".locks"
            check_existing(locks, directory=True)
            locks.mkdir(exist_ok=True)
            self.directory = Path(tempfile.mkdtemp(prefix="retired-", dir=locks))
            print(f"Keeping earlier files of {self.key} in {plain(self.directory)}", flush=True)
        # A nested common/common.json would identify a second library to the client.
        target = self.directory / (rel + ".bak")
        target.parent.mkdir(parents=True, exist_ok=True)
        return target


def keep_aside(root, key, names):
    """Move files of the library that no step may claim to a backup."""
    backups = _Backups(root, key)
    for rel in names:
        replace(root / rel, backups.path(rel))


def merge_sound_index(root, work, *, backups=None, writers=None):
    """Add the sound index entries one step wrote (missions and maps to their sound sub-levels) to the
    installed index, which keeps the other steps' entries. Returns the installed index's row."""
    target = root / SOUND_INDEX
    check_existing(target, directory=False)
    installed = None
    try:
        installed = target.read_bytes()
        index = json.loads(installed)
    except (FileNotFoundError, ValueError, UnicodeError):
        index = {}
    added = json.loads((work / SOUND_INDEX).read_bytes())
    if not isinstance(index, dict):
        index = {}
    if not isinstance(added, dict):
        raise ValueError("The sound index a step wrote is not a record.")
    for field, entries in added.items():
        if isinstance(entries, dict) and isinstance(index.get(field), dict):
            index[field].update(entries)
        else:
            index[field] = entries
    data = json.dumps(index, indent=1, sort_keys=True).encode("utf-8")
    # An index that already reads so stays, with its time (publish_shared).
    if data != installed:
        # Keep the original bytes, including a damaged index. Leave the live
        # index in place until the merged one is ready: cached maps need it.
        if backups and installed is not None and (writers is None or writers.last_index != installed):
            with backups.path(SOUND_INDEX).open("xb") as backup:
                backup.write(installed)
        target.parent.mkdir(parents=True, exist_ok=True)
        temp = target.with_name("index.json.part")
        temp.write_bytes(data)
        replace(temp, target)
        if writers is not None:
            writers.last_index = data
    return [SOUND_INDEX, len(data)]


class MapFiles:
    """Choose the greatest map ID that produced each shared file, including maps kept from the receipt."""

    def __init__(self, directory, kept, *, previous=(), recorded=None):
        self.directory = Path(directory) / "map-files"
        self.writers = {rel: key for key in sorted(kept) if key.startswith("map:") for rel in kept[key]}
        self.pending = {}
        self.last_index = None
        self.equal = set()
        self.previous = {row[0].lower(): row for row in previous}
        self.recorded = recorded or {}

    def align(self, root, rows):
        # A stream kept byte for byte must still have the new spelling. Otherwise
        # cleanup can mistake the old name for a file no map uses any more.
        changed, conflicts = {}, []
        for rel, *_ in rows:
            old = self.previous.get(rel.lower())
            if not old or old[0] == rel:
                continue
            source = _output_path(root, old[0], set(), conflicts)
            if source is None:
                continue
            target = root / rel
            # On a case-sensitive disk a distinct file needs its own proof.
            if target.exists():
                verified = target.samefile(source)
            else:
                verified = (matches([self.recorded.get(old[0])], [old])
                            and _file_row(source, old[0], source.lstat()) == old)
            if not verified or old[0] in self.writers:
                conflicts.append(old[0])
            else:
                changed[rel] = old
        if conflicts:
            raise OutputConflict(root, conflicts)
        if changed:
            _align_folders(root, changed.values(), changed)
            for rel, old in changed.items():
                if PurePosixPath(old[0]).name != PurePosixPath(rel).name:
                    replace(root / old[0], root / rel)
                self.previous[rel.lower()] = [rel, *old[1:]]

    def offer(self, key, row, source, target):
        rel = row[0]
        if key < self.writers.get(rel, ""):
            unlink(source)
        else:
            self.writers[rel] = key
            if not target.exists():
                replace(source, target)
            elif self.same(source, target):
                unlink(source)
                if self.pending.pop(rel, None) is not None:
                    unlink(self.directory / rel)
            else:
                # Keep the installed bytes until all maps have had their turn. A lower map may differ
                # even when the winning map will write exactly what the player already has.
                candidate = self.directory / rel
                candidate.parent.mkdir(parents=True, exist_ok=True)
                replace(source, candidate)
                self.pending[rel] = row
        return [rel, target.stat().st_size, *row[2:]]

    def same(self, source, target):
        """same_bytes, once for each pair of files. An update finds an era's music installed and compares every
        map's link to the run's one copy of it (tools/zero_stream_cache.py) with that same installed file."""
        try:
            stats = os.stat(source), os.stat(target)
        except OSError:
            return False
        pair = tuple((s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns) for s in stats)
        if pair in self.equal:
            return True
        equal = same_bytes(source, target)
        # A file with one name goes away here and its number can name another: only the run's copy is known again.
        if equal and stats[0].st_ino and stats[0].st_nlink > 1:
            self.equal.add(pair)
        return equal

    def waits_for(self, key):
        return any(self.writers[rel] == key for rel in self.pending)

    def publish(self, root):
        # The winners are known now. Protect existing files just as for a
        # direct publication, without backing up any losing candidates.
        return publish_shared(root, self.directory, [self.pending[rel] for rel in sorted(self.pending)])


def publish_shared(root, work, rows, *, map_key=None, writers=None):
    """Install the shared files one step wrote (its sound banks and streams, its script bodies) and merge its
    sound index into the installed one, last. Returns the rows installed, the index's as installed.

    Sound that a step wrote again exactly as it is installed stays where it is, with its time. An update of the
    maps prepares every map again and each writes its era's sound: the same bytes. Replaced, every one of those
    files looked changed, and the Enhanced sound made from them (a hundred thousand files of a 2005 library) was
    verified from nothing: five minutes on a player's computer for an update that had changed no sound."""
    checked, conflicts = set(), []
    for rel, *rest in rows:
        _output_path(root, rel, checked, conflicts)
        if len(rest) == 2 and rel != f"scripts/{rest[1]}.luac":
            raise ValueError(f"Script body does not match its SHA-256 name: {rel}")
    if conflicts:
        raise OutputConflict(root, conflicts)
    if writers is not None:
        writers.align(root, rows)
    backups = _Backups(root, map_key or "*")
    installed = []
    for row in sorted(rows, key=lambda row: row[0] == SOUND_INDEX):
        rel = row[0]
        if rel == SOUND_INDEX:
            # The map and its missions have their own keys here. One sorted index lists them all.
            installed.append(merge_sound_index(root, work, backups=backups, writers=writers))
            continue
        target = root / rel
        check_existing(target, directory=False)
        target.parent.mkdir(parents=True, exist_ok=True)
        if writers is not None:
            row = writers.offer(map_key, row, work / rel, target)
        elif same_bytes(work / rel, target):
            unlink(work / rel)
        else:
            if target.exists():
                replace(target, backups.path(rel))
            replace(work / rel, target)
        installed.append(row)
    return installed


def retire_previous(root, key, previous, recorded, *, work=None, written=None, check_only=False):
    """Check all the old files before moving any. Only names found on disk select files.

    A size-only row identifies the old product but cannot detect an edit of the same length.
    Keep differing bytes under a fresh name outside the inventory, exports and workspace cleanup.
    Move them before publication since an old spelling can name the new file on a folding disk.
    """
    known = {}
    for row in recorded if isinstance(recorded, list) else ():
        if isinstance(row, list) and row and isinstance(row[0], str):
            name = row[0].lower()
            known[name] = None if name in known else row
    current = {rel.lower(): rel for rel in written or ()}
    preserve, remove, respell, unchanged, conflicts = [], [], [], set(), []
    # Extraction can take minutes. Check the paths again before comparing or
    # moving files, including folders that were absent at the initial scan.
    checked = set()
    # The KTX2 copies of the step's textures: kept while their PNGs stay as they were encoded, else removed
    # with no backup (the textures step makes them again from the new PNGs). A copy no list answers for can be
    # anyone's: it is kept in the backup.
    copies = {}
    for folder, record in copy_lists(root, previous).items():
        stand = written is not None and work is not None and _copies_stand(root, work, folder, record, written)
        copies.update((f"{folder}/{name}", stand) for name in listed_copies(record))
    loose = texture_copies(previous) - copies.keys()

    for row in previous:
        rel = row[0]
        if group(rel) != key:
            conflicts.append(rel)
            continue
        new = current.pop(rel.lower(), None)
        path = _output_path(root, rel, checked, conflicts)
        if path is None:
            continue
        # A current product can replace the same path even without a receipt (a stop
        # mid-install, or a library from before inventories). Keep any differing bytes.
        # A case variant is the same path only on a disk where the two names alias.
        replacing = new == rel
        if new and not replacing:
            target = _output_path(root, new, checked, conflicts)
            if target is None:
                continue
            replacing = target.exists()
        if replacing:
            if new != rel and not (root / new).samefile(path):
                conflicts.append(new)
                continue
            if same_bytes(work / new, path):
                if new == rel:
                    unchanged.add(rel)
                else:
                    respell.append((path, root / new))
                continue
        elif rel in copies:
            if copies[rel]:
                written[rel] = row
            else:
                remove.append(path)
            continue
        elif rel not in loose:
            if key == "*" and rel.split("/", 1)[0] not in ("audio", "scripts"):
                written[rel] = row
                continue
            if not matches([known.get(rel.lower())], [row]):
                conflicts.append(rel)
                continue
        if _file_row(path, rel, path.lstat()) != row:
            conflicts.append(rel)
            continue
        if not replacing and (HUD_IMAGE.fullmatch(rel) or BODY.fullmatch(rel)):
            if HUD_IMAGE.fullmatch(rel) and not named_image_matches(path):
                conflicts.append(rel)
                continue
            remove.append(path)
        else:
            preserve.append(rel)
    # A new target that already exists was absent from this step's inventory.
    for rel in current.values():
        path = _output_path(root, rel, checked, conflicts)
        if path is not None and path.exists():
            conflicts.append(rel)
    if conflicts:
        raise OutputConflict(root, conflicts)
    if check_only:
        return
    # The encoder's lists go first, before the PNGs they name change.
    lists = [path for path in remove if path.name == COPY_LIST]
    for path in lists:
        unlink(path)
    remove = [path for path in remove if path not in lists]
    backups = _Backups(root, key)
    for rel in preserve:
        replace(root / rel, backups.path(rel))
    for path in remove:
        unlink(path)
    # macOS keeps the old spelling of a file that another one replaces.
    for path, target in respell:
        if path.name != target.name:
            replace(path, target)
    return unchanged


def _align_folders(root, previous, written):
    """Replacing a file sets its spelling on Windows but keeps its parent folder's.
    Use the extractor's spelling for the receipt and for a later export to a case-sensitive disk."""
    def folders(names):
        return {p.as_posix().lower(): p for name in names for p in PurePosixPath(name).parents if p.name}

    def only_system_files(folder):
        for child in folder.iterdir():
            info = child.lstat()
            check_kind(child, info)
            if stat.S_ISDIR(info.st_mode):
                if not only_system_files(child):
                    return False
            elif not system_file(child.name):
                return False
        return True

    old = folders(row[0] for row in previous)
    children = {}
    # Parents first. A stop after the last file was moved can leave an empty
    # folder in the old spelling, which the file inventory no longer sees.
    for folded, folder in sorted(folders(written).items()):
        target = root / folder
        if folded in old:
            path = target.with_name(old[folded].name)
        else:
            parent = target.parent
            if parent not in children:
                check_existing(parent, directory=True)
                children[parent] = {p.name.lower(): p for p in parent.iterdir()} if parent.exists() else {}
            path = children[parent].get(folder.name.lower())
        if path is None or path.name == folder.name:
            continue
        check_existing(path, directory=True)
        check_existing(target, directory=True)
        # Carry empty folders and system files with a change of spelling.
        if target.exists() and not target.samefile(path):
            raise OutputConflict(root, [path.relative_to(root).as_posix()])
        if (folded not in old or not target.exists()) and not only_system_files(path):
            raise OutputConflict(root, [path.relative_to(root).as_posix()])
        replace(path, target)


def publish(root, work, key, rows, previous, recorded, *, record=None):
    """Install only files actually emitted in an empty work folder on the same volume."""
    by_name = {row[0]: row for row in rows}
    if key == "common" and not first_person_complete(work, rows):
        raise ValueError("Incomplete first-person files for common.")
    if key != "*" and not core_present(key, rows, record):
        raise ValueError(f"It finished without writing nonempty required files for {key}.")
    for row in rows:
        rel = row[0]
        if len(row) == 3 and not rel.startswith("firstperson/") and rel != f"scripts/{row[2]}.luac":
            raise ValueError(f"Script body does not match its SHA-256 name: {rel}")
    unchanged = retire_previous(root, key, previous, recorded, work=work, written=by_name)
    _align_folders(root, previous, by_name)
    # Install the resources an effect pack references before exposing its descriptor.
    last = records_of(record)
    ordered = sorted(rows, key=lambda row: row[0] in last) if last else rows
    for rel, *_ in ordered:
        if rel in unchanged:
            continue
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        replace(work / rel, target)
    return sorted(by_name.values())
