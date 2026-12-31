"""Per-user verification records for prepared sound. No audio dependencies."""

import errno
import hashlib
import json
import os
from pathlib import Path
import re
import tempfile
import shutil
import sys
import time
from uuid import uuid4

from zero_paths import atomic_write, plain
from zero_retry import replace, unlink

VERSION = 2
TEMPORARY_FAILURE = 75


def permission_failure(error):
    return (isinstance(error, PermissionError)
            or isinstance(error, OSError) and error.errno in (errno.EACCES, errno.EPERM, errno.EROFS))


def retryable_io(error):
    return (isinstance(error, OSError) and not permission_failure(error)
            and not isinstance(error, (FileNotFoundError, NotADirectoryError, IsADirectoryError)))


def extraction_status(main):
    """Tell the scheduling process which extraction errors can clear on their own."""
    if os.environ.get("BFE_SOUND_REPAIR") != "1":
        return main()
    try:
        return main()
    except OSError as error:
        if not retryable_io(error):
            raise
        print(error, file=sys.stderr)
        return TEMPORARY_FAILURE


ASCII_LOWER = str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ/", "abcdefghijklmnopqrstuvwxyz\\")


def spelling(path, windows=os.name == "nt"):
    """A resolved path as the record's name is made from it. On Windows without the long form's prefix, and of
    its letters only A to Z lowered: how other letters are lowered differs between Windows (os.path.normcase),
    Python and Rust, and a resolved path has them as they are on the disk."""
    return plain(path).translate(ASCII_LOWER) if windows else plain(path)


def record_path(root):
    """The record of the prepared folder `root`: its name is the SHA-256 of the folder's resolved path. The
    client finds it the same way when it moves a finished rebuild into place, so that the record follows the
    folder (rust/bfe-desktop/src/sound_health.rs): the two change together."""
    cache = Path(os.environ.get("XDG_CACHE_HOME") or os.environ.get("LOCALAPPDATA") or Path.home() / ".cache")
    key = hashlib.sha256(os.fsencode(spelling(root.resolve()))).hexdigest()
    return cache / "battlefront-eternal" / "sound" / (key + ".json")


def earlier_path(root):
    """The record's name before spelling(), which another one has only where the path has capital letters beyond
    A to Z."""
    key = hashlib.sha256(os.fsencode(os.path.normcase(plain(root.resolve())))).hexdigest()
    return record_path(root).with_name(key + ".json")


def handoff(root):
    """What the client noted in a rebuilt folder before moving it into place (rust/bfe-desktop/src/sound_health.rs):
    (the path of the record made for it where it was prepared, whether there was one). None without a note, and
    where the folder is still in that place. While the note is there, the record under the folder's own name is
    of the library that was replaced, unless the client moved the other there and had no time to remove the note."""
    try:
        note = json.loads((root / ".locks" / "sound-record.json").read_bytes())
        name, saved = note["record"], note["saved"]
        if not re.fullmatch(r"[0-9a-f]{64}", name) or not isinstance(saved, bool):
            return None
    except (OSError, ValueError, KeyError, TypeError):
        return None
    path = record_path(root)
    return None if name == path.stem else (path.with_name(name + ".json"), saved)


def load(root):
    path = record_path(root)
    given = handoff(root)
    if given:
        if given[0].exists():
            path = given[0]
        elif not given[1]:
            return {"version": VERSION}
    elif not path.exists():
        path = earlier_path(root)
    try:
        record = json.loads(path.read_bytes())
        if isinstance(record, dict) and record.get("version") == VERSION:
            return record
    except (OSError, ValueError):
        pass
    return {"version": VERSION}


def can_record(root):
    """Check only when work is pending. Skip expensive verification if its result cannot be saved."""
    folder = record_path(root).parent
    try:
        folder.mkdir(parents=True, exist_ok=True)
        # A replacement and the previous verdicts must fit side by side.
        if shutil.disk_usage(folder).free < max(4 << 20, stamp(record_path(root))[0] or 0):
            raise OSError("insufficient free space for the sound verification record")
        with tempfile.TemporaryFile(dir=folder) as probe:
            probe.write(b"1")
            probe.flush()
        return True
    except OSError as error:
        print(f"Sound maintenance cannot save verification results in {folder}: {error}")
        return False


def retry_due(saved, audio, preparing=False, key="retryEnhanced"):
    retry = saved.get(key)
    if not isinstance(retry, dict):
        return False
    return (preparing or time.time() >= retry["after"]
            or shutil.disk_usage(audio).free > retry["free"] + (1 << 20))


def retry_later(audio, reason):
    return {"after": time.time() + 300, "free": shutil.disk_usage(audio).free, "reason": str(reason)}


def save(root, record):
    """Whether the record was written."""
    path = record_path(root)
    if not write_record(path, record):
        return False
    settle(root)
    if (earlier := earlier_path(root)) != path:
        forget_encodes([earlier])
    return True


def settle(root):
    """Finish what the client could not after moving a rebuilt folder into place, once the folder's own record
    is written: what encoders left for the next verification takes the folder's name, and the note and the
    record it names go. The note goes first: without the record it names it would be taken for having none."""
    given = handoff(root)
    if not given:
        return
    path = record_path(root)
    try:
        for part in fresh_files(given[0]):
            replace(part, part.with_name(path.stem + part.name.removeprefix(given[0].stem)))
        unlink(root / ".locks" / "sound-record.json", missing_ok=True)
        unlink(given[0], missing_ok=True)
    except OSError as error:
        print(f"Could not finish moving the sound record: {error}")


def write_record(path, record):
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        atomic_write(path, json.dumps(record, separators=(",", ":")).encode(), "verdict", sync=True)
        return True
    except OSError as error:
        print(f"Could not remember sound verification: {error}")
        return False


def remember_encodes(root, verified):
    """Keep the size and time of streams checked whole before they were published ({file: [size, time]}), for the
    verification that ends the preparation. Battles are made by several processes at once, so each call writes a
    file of its own beside the record: no writer reads or replaces another's, and none needs a lock."""
    if not verified:
        return True
    path = record_path(root)
    return write_record(path.with_name(f"{path.stem}.{uuid4().hex}.fresh.json"), {"version": VERSION, "streams": verified})


def fresh_files(path):
    """What remember_encodes left beside the record `path`."""
    return sorted(path.parent.glob(path.stem + ".*.fresh.json"))


def remembered_encodes(root):
    """({file: [[size, time], ...]}, the files read): what remember_encodes kept and no verification has taken
    into the record yet."""
    found, read = {}, []
    given = handoff(root)
    for part in fresh_files(record_path(root)) + (fresh_files(given[0]) if given else []):
        try:
            data = json.loads(part.read_bytes())
            rows = data["streams"].items() if data["version"] == VERSION else ()
            for name, value in rows:
                found.setdefault(name, []).append(value)
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            pass  # Its streams are read again.
        read.append(part)
    return found, read


def forget_encodes(paths):
    for path in paths:
        try:
            unlink(path, missing_ok=True)
        except OSError as error:
            print(f"Could not remove {path.name}: {error}")


def stamp(path):
    try:
        info = os.stat(path)
        return [info.st_size, info.st_mtime_ns]
    except OSError:
        return [None, None]


def uses_stamps(record):
    """Whether a saved manifests record is of the kind written before content digests: size and time for each
    manifest."""
    if not isinstance(record, dict):
        return False
    entries = [value for key, value in record.items() if key.rsplit("/", 1)[-1] in MANIFESTS]
    return bool(entries) and all(isinstance(value, list) and value[:1] != ["sha256"] for value in entries)


def manifests_read(audio):
    """Whether the index and every manifest read as JSON: the check that lets a record of the earlier kind take
    content digests without running the whole step again."""
    for path in [audio / "index.json", *audio.glob("*/sound.json")]:
        try:
            json.loads(path.read_bytes())
        except (OSError, ValueError):
            return False
    return True


def archive_inputs(game):
    """Watch the installation's source files only while an extraction is blocked."""
    from zero_addon import add_ons
    result = {}
    for root in [game, *(pack.root for pack in add_ons(game))]:
        for directory, _, files in os.walk(root):
            for name in files:
                if name.lower().endswith((".lvl", ".bnk")):
                    path = Path(directory) / name
                    result[str(path)] = [*stamp(path), os.access(path, os.R_OK)]
    return result


def content(path):
    """A file's content digest. A size and a time cannot show bytes lost under them: a write that a power cut
    caught before the file system flushed it can leave a file of the right size and time holding zeros."""
    try:
        return ["sha256", hashlib.sha256(Path(path).read_bytes()).hexdigest()]
    except OSError:
        return [None, None]


MANIFESTS = ("sound.json", "index.json")


def listing(folder, folders=None):
    """Every file under folder with its size and time, {name from folder with "/": [size, time]}, read from the
    folders' own lists: one reading a folder, not a call a file.

    A 2005 library's Enhanced sound is a hundred thousand files, most of them a battle's link to a shared
    stream. Asking the system about each of them, several times over, was minutes of a player's update on a
    Windows computer whose check then found nothing to repair. A folder's list carries each file's size and
    time on Windows; elsewhere the cost is the call a file it always was. The names of the folders read are
    added to `folders` when it is given ("" for folder itself, then "name/"). A folder that is a link is not
    entered and a link to a folder is no file, as os.walk has it; a folder that cannot be read is skipped."""
    found = {}
    pending = [("", folder)]
    while pending:
        prefix, path = pending.pop()
        try:
            with os.scandir(path) as entries:
                if folders is not None:
                    folders.append(prefix)
                for entry in entries:
                    try:
                        if entry.is_dir(follow_symlinks=False):
                            pending.append((f"{prefix}{entry.name}/", entry.path))
                        elif not entry.is_dir():
                            info = entry.stat()
                            found[prefix + entry.name] = [info.st_size, info.st_mtime_ns]
                    except OSError:
                        found[prefix + entry.name] = [None, None]
        except OSError:
            continue
    return found


def inputs(audio, enhanced=False, digests=True):
    """File metadata, and for the original sound's manifests and index (about 8 MB in all) their contents, which
    the start-up step rewrites in place. Include source banks so restoring one permits another repair."""
    paths = [audio / "index.json", *audio.glob("*/sound.json"), *audio.glob("*/bank.bin")]
    if enhanced:
        paths.extend((audio / "streams").glob("*"))
    result = {p.relative_to(audio).as_posix(): content(p) if digests and not enhanced and p.name in MANIFESTS else stamp(p)
              for p in paths}
    if not enhanced:
        # A killed writer can leave a sibling without changing the published file.
        result["@folders"] = {p.relative_to(audio).as_posix(): [*stamp(p), os.access(p, os.W_OK)]
                              for p in (audio, *audio.iterdir())
                              if p.is_dir() and p.name != "enhanced" and not p.is_symlink()}
    if enhanced:
        result["@sampleTreatments"] = 2
        folders = []
        for name, value in listing(audio / "enhanced", folders).items():
            result["enhanced/" + name] = value
        for prefix in folders:
            if not os.access(audio / "enhanced" / prefix, os.W_OK):
                result[f"enhanced/{prefix}@writable"] = False
    return result


def original_part(rel):
    return (rel == "audio/index.json.part"
            or re.fullmatch(r"audio/streams/[^/]+\.(?:bin|json)\.[0-9]+\.part", rel)
            or re.fullmatch(r"audio/[^/]+/\.bfe-bank-[a-z0-9_]{8}\.part", rel)
            or re.fullmatch(r"audio/[^/]+/\.bfe-(?:bank|manifest)-[0-9a-f]{32}\.part", rel))


def old_manifest_directory(rel):
    return re.fullmatch(r"audio/[^/]+/tmp[a-z0-9_]{8}", rel)


def clean_original_temporaries(audio):
    """Remove only staging files in the original banks, with the preparation lock held."""
    if audio.is_symlink():
        return
    for directory, children, files in os.walk(audio):
        folder = Path(directory)
        if folder == audio:
            children[:] = [name for name in children if name != "enhanced"]
        else:
            for name in children:
                path = folder / name
                if not old_manifest_directory(path.relative_to(audio.parent).as_posix()) or path.is_symlink():
                    continue
                try:
                    entries = list(path.iterdir())
                    if all(p.name == "sound.json" and p.is_file() and not p.is_symlink() for p in entries):
                        for p in entries:
                            p.unlink()
                        path.rmdir()
                except OSError as error:
                    print(f"Could not remove interrupted sound manifest {path}: {error}")
            children.clear()
        for name in files:
            path = folder / name
            if original_part(path.relative_to(audio.parent).as_posix()) and not path.is_symlink() and path.is_file():
                try:
                    path.unlink()
                except OSError as error:
                    print(f"Could not remove interrupted sound file {path}: {error}")


def clean_temporaries(enhanced):
    """Called under the preparation lock before starting any encoders."""
    if enhanced.is_symlink():
        return
    for directory, _, files in os.walk(enhanced):
        for name in files:
            if (re.fullmatch(r"\.[0-9a-f]{32}\.(?:part|opus)", name)
                    or re.fullmatch(r"[^/]+\.json\.[a-z0-9_]{8}\.part", name)):
                try:
                    (Path(directory) / name).unlink(missing_ok=True)
                except OSError as error:
                    print(f"Could not remove interrupted sound encode {name}: {error}")
