"""Per-user verification records for prepared sound. No audio dependencies."""

from collections import namedtuple
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import tempfile
import shutil
import stat
import sys
import time
from uuid import uuid4

from zero_paths import atomic_write, extended, file_lock, plain
from zero_retry import retried, unlink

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


# The client's note in a rebuilt folder (rust/bfe-desktop/src/sound_health.rs): with the Enhanced sound it is
# about, so both move into place in one step, or where there is none in .locks.
NOTE = ".sound-record.json"
NOTES = (f"audio/enhanced/{NOTE}", f".locks/{NOTE}")
Handoff = namedtuple("Handoff", "path id note receipt")


def ordinary_path(root, relative):
    """The prepared root may be reached through a link. Follow no links or junctions below it."""
    if Path(relative).anchor or ".." in Path(relative).parts:
        raise ValueError("Invalid sound path")
    path = root
    for part in Path(relative).parts:
        path /= part
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError("Linked sound folder")
    return path


def handoff(root):
    """What the client noted in a rebuilt folder before moving it into place: the path of the record made for it
    where it was prepared, and the move's own id. None without a note, and where the folder is still in that place.

    While the note is there, the record under the folder's own name is the folder's only if it has "adopted" with
    that id: a record is written with it in one step, so there is no moment when it is unclear whose it is.
    Otherwise it is of the library that was replaced, and so is always what encoders left beside it: this
    folder's encoders go on leaving theirs beside the record the note names."""
    path = record_path(root)
    for place in NOTES:
        try:
            location = ordinary_path(root, place)
            note = json.loads(retried(location.read_bytes))
            name, ident = note["record"], note["id"]
            if not (re.fullmatch(r"[0-9a-f]{64}", name) and re.fullmatch(r"[0-9a-f]{64}", ident)):
                continue
        except (FileNotFoundError, NotADirectoryError, ValueError, KeyError, TypeError):
            continue
        if name == path.stem:
            return None
        receipt = extended(path.with_name(f"{path.stem}.{ident}.move"))
        # A copied folder carries the note but has no local receipt for this destination.
        source = path.with_name(name + ".json") if read_record(receipt) == note else None
        return Handoff(source, ident, location, receipt)
    return None


def read_record(path):
    try:
        record = json.loads(retried(path.read_bytes))
    except (FileNotFoundError, ValueError):
        return {}
    return record if isinstance(record, dict) else {}


def audio_id(root):
    """A swap replaces this folder even for the 2004 game, whose root stays in place."""
    try:
        info = (root / "audio").stat()
        return info.st_dev, info.st_ino
    except OSError:
        return None


class Record(dict):
    """A verification in progress belongs to the audio folder where it started."""
    readable = True


def copy_stamp(given):
    """A second copy can bring the same note and file times to the same path. Keep the first copy's
    verification only while its own note is still there. Never change the unreceipted note."""
    info = given.note.lstat()
    return [info.st_dev, info.st_ino, info.st_ctime_ns]


def current(root, path, given):
    """No lock on the common read path. A transient I/O error must reach the caller."""
    record = read_record(path)
    if given:
        if not given.path and record.get("copiedNote") != copy_stamp(given):
            return {}
        if record.get("adopted") != given.id:
            return read_record(given.path) if given.path else {}
    elif not path.exists():
        record = read_record(earlier_path(root))
    return record


def load(root):
    identity = audio_id(root)
    try:
        given = handoff(root)
        record = current(root, record_path(root), given)
    except OSError:
        # A temporarily unavailable record might already contain newer verdicts.
        result = Record(version=VERSION)
        result.readable = False
        return result
    adopted = record.pop("adopted", None)
    record.pop("copiedNote", None)
    result = Record(record if record.get("version") == VERSION else {"version": VERSION})
    result.identity = identity
    result.move = given.id if given else adopted
    return result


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
        with file_lock(folder.with_name("sound.lock"), blocking=False):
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


def save(root, record, taken=()):
    """Whether the record was written: the next load gives it, whatever else is still to be done. `taken`: what
    encoders left (remembered_encodes) that the record now has."""
    path = record_path(root)
    try:
        with file_lock(path.parent.with_name("sound.lock"), blocking=False):
            return save_locked(root, path, record, taken)
    except OSError as error:
        print(f"Could not remember sound verification: {error}")
        return False


def save_locked(root, path, record, taken):
    if isinstance(record, Record) and (not record.readable or audio_id(root) != record.identity):
        return False
    given = handoff(root)
    # Check that the record can still be read before replacing it or consuming pending checks.
    adopted = current(root, path, given).get("adopted")
    move = given.id if given else adopted
    if isinstance(record, Record) and record.move != move:
        return False
    if move:
        record = {**record, "adopted": move}
        if given and not given.path:
            record["copiedNote"] = copy_stamp(given)
    if not write_record(path, record):
        return False
    forget_encodes(taken)
    if given and given.path:
        settle(root, given)
    if (earlier := earlier_path(root)) != path:
        forget_encodes([earlier])
    return True


def settle(root, given):
    """Once the folder's own record is written, remove what the replaced library left beside it, the record it
    was made from, and last the note. Whatever cannot be removed keeps the note, by which it is told apart, and
    so does what encoders left for a verification still to come. The next save tries again."""
    if forget_encodes([given.path, *fresh_files(record_path(root))]) and not fresh_files(given.path):
        if handoff(root) == given and forget_encodes([given.note]):
            forget_encodes([given.receipt])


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
    path = fresh_owner(root)
    if path is None:
        return False
    return write_record(path.with_name(f"{path.stem}.{uuid4().hex}.fresh.json"), {"version": VERSION, "streams": verified})


def fresh_owner(root):
    """The record that what this folder's encoders leave is beside (handoff)."""
    try:
        given = handoff(root)
    except OSError:
        return None
    if given and not given.path:
        # No local receipt. Ignore any encodes the previous folder left here.
        return None
    return given.path if given else record_path(root)


def fresh_files(path):
    """What remember_encodes left beside the record `path`."""
    return sorted(path.parent.glob(path.stem + ".*.fresh.json")) if path is not None else []


def remembered_encodes(root):
    """({file: [[size, time], ...]}, the files read): what remember_encodes kept and no verification has taken
    into the record yet."""
    found, read = {}, []
    for part in fresh_files(fresh_owner(root)):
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
    """Remove the files; whether all of them are gone."""
    gone = True
    for path in paths:
        try:
            unlink(path, missing_ok=True)
        except OSError as error:
            print(f"Could not remove {path.name}: {error}")
            gone = False
    return gone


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
            if name != NOTE:  # It comes and goes without a change to the sound.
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


def own_directory(root, folder):
    """Only visit ordinary folders below the prepared root during cleanup."""
    try:
        return ordinary_path(root, folder.relative_to(root)).is_dir()
    except (OSError, ValueError):
        return False


def clean_original_temporaries(audio):
    """Remove only staging files in the original banks, with the preparation lock held."""
    if not own_directory(audio.parent, audio):
        return
    for directory, children, files in os.walk(audio):
        folder = Path(directory)
        if folder == audio:
            children[:] = [name for name in children if name != "enhanced" and own_directory(audio.parent, folder / name)]
        else:
            for name in children:
                path = folder / name
                if not old_manifest_directory(path.relative_to(audio.parent).as_posix()) or not own_directory(audio.parent, path):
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
    root = enhanced.parent.parent
    if not own_directory(root, enhanced):
        return
    for directory, children, files in os.walk(enhanced):
        children[:] = [name for name in children if own_directory(root, Path(directory) / name)]
        for name in files:
            if (re.fullmatch(r"\.[0-9a-f]{32}\.(?:part|opus)", name)
                    or re.fullmatch(r"[^/]+\.json\.[a-z0-9_]{8}\.part", name)):
                try:
                    (Path(directory) / name).unlink(missing_ok=True)
                except OSError as error:
                    print(f"Could not remove interrupted sound encode {name}: {error}")
