"""Per-user verification records for prepared sound. No audio dependencies."""

from collections import namedtuple
import contextlib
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

from zero_paths import atomic_write, plain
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
Handoff = namedtuple("Handoff", "path id")
# Held by whoever changes the records, here or in the client (sound_health.rs, Records::hold), from looking at the
# note to the last change. The client holds it while it moves a library into place.
LOCK = ".lock"
LOCK_WAIT = 30.


@contextlib.contextmanager
def records_lock(folder, create=True):
    """Hold the records in `folder`. Gives whether they are: not when another program has them all of LOCK_WAIT, or
    the folder cannot be written (or is not there, without `create`)."""
    try:
        if create:
            folder.mkdir(parents=True, exist_ok=True)
        handle = (folder / LOCK).open("a+b")
    except OSError:
        handle = None
    if handle is None:
        yield False
        return
    with handle:  # Closing it lets go.
        yield _hold(handle)


def _hold(handle):
    """The kind of lock Rust's File::try_lock takes: of the file on Windows, flock elsewhere."""
    until = time.monotonic() + LOCK_WAIT
    while True:
        try:
            if os.name == "nt":
                import msvcrt
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except OSError as error:
            if error.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK) or time.monotonic() >= until:
                return False
        time.sleep(.02)


def own_folder(root, rel):
    """The folder `rel` of the prepared folder `root`, None unless it and every folder on the way are `root`'s own:
    what is behind a link (a junction too) is not this folder's. Looked up at each call, before each reading and
    removal."""
    try:
        path = root.resolve()
        for part in rel.split("/"):
            path /= part
            info = os.lstat(path)
            if is_link(info) or not stat.S_ISDIR(info.st_mode):
                return None
        return path
    except OSError:
        return None


def own_file(root, place):
    """The plain file `place` of the prepared folder `root`, None when there is none of its own (own_folder)."""
    folder, name = place.rsplit("/", 1)
    folder = own_folder(root, folder)
    try:
        return folder / name if folder and stat.S_ISREG(os.lstat(folder / name).st_mode) and not linked(folder / name) else None
    except OSError:
        return None


def linked(path):
    """Whether `path` is a link, or cannot be told not to be one."""
    try:
        return is_link(os.lstat(path))
    except OSError:
        return True


def is_link(info):
    """Whether os.lstat's `info` is of a link, on Windows of any kind that leads elsewhere (a name surrogate)."""
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, "st_reparse_tag", 0) & 0x20000000)


def note_bytes(root, place):
    """The note `place`, None when it is not this folder's own (own_file) or cannot be read now."""
    path = own_file(root, place)
    try:
        return retried(path.read_bytes) if path else None
    except OSError:
        return None


def note_says(data):
    """What a note's bytes say: the record's name, that of the place the folder is moved to, and the move's id. None
    when that is not what they are."""
    try:
        note = json.loads(data)
        said = note["record"], note["target"], note["id"]
        return said if all(re.fullmatch(r"[0-9a-f]{64}", text) for text in said) else None
    except (ValueError, KeyError, TypeError):
        return None


def note_place(root):
    """The place of the first note there is, whatever it is: the nearest to the sound counts."""
    return next((place for place in NOTES if os.path.lexists(root / place)), None)


# There is a note, and it gives the folder nothing (handoff): it was read and is not this folder's, or it could not
# be read, and then it may well be.
FOREIGN, UNREAD = Handoff(None, "foreign"), Handoff(None, "unread")


def handoff(root):
    """What the client noted in a rebuilt folder before moving it into place: the path of the record made for it
    where it was prepared, and the move's own id. None without a note, and where the folder is still in that place.

    While the note is there, the record under the folder's own name is the folder's only if it has "adopted" with
    that id: a record is written with it in one step, so there is no moment when it is unclear whose it is.
    Otherwise it is of the library that was replaced, and so is always what encoders left beside it: this
    folder's encoders go on leaving theirs beside the record the note names.

    FOREIGN for a note that names another place, as in a copy of a library, or that says nothing. The record it names
    is another library's and is left alone. UNREAD for one that cannot be read now or is behind a link. The folder's
    own record is not known to be of these files then: a copy can have another file's size and time. So while such a
    note is there no record is gone by and none is saved. A FOREIGN one goes when load() starts over. What the note
    is comes from one reading of it, and one not read is never removed."""
    place = note_place(root)
    if place is None:
        return None
    path, data = record_path(root), note_bytes(root, place)
    if data is None:
        return UNREAD
    note = note_says(data)
    if note and note[0] == path.stem:
        return None
    return Handoff(path.with_name(note[0] + ".json"), note[2]) if note and note[1] == path.stem else FOREIGN


def read_record(path):
    """The record at `path`, {} when there is none. An OSError or a ValueError when there is one that cannot be read:
    which library it is of is not known then, and it is not the same as none."""
    try:
        record = json.loads(retried(path.read_bytes))
    except FileNotFoundError:
        return {}
    if not isinstance(record, dict):
        raise ValueError("not a record")
    return record


def load(root):
    """The folder's record. Its "adopted" is the move that put the library in its place (handoff), also after the
    note is gone: save() goes by it. A record that could not be read is not taken for none: the empty one given for
    it has an id of no move, and save() refuses it."""
    path = record_path(root)
    with records_lock(path.parent, create=note_place(root) is not None) as held:  # Read also where nothing can be written.
        given = handoff(root)
        try:
            if given not in (FOREIGN, UNREAD):
                return current(root, given)
        except OSError as error:
            print(f"Could not read the record of verified sound: {error}")
            return empty_record()
        except ValueError as error:  # It never will be.
            print(f"The record of verified sound is damaged: {error}")
        if given == UNREAD:
            print(f"All sound is verified again: {root / note_place(root)} cannot be read or is behind a link, and says "
                  "whose the record is")
        return start_over(root, given) if held and given != UNREAD else empty_record()


def empty_record():
    """One with an id of its own, as of a move no other record is of."""
    return {"version": VERSION, "adopted": uuid4().hex + uuid4().hex}


def current(root, given):
    """The record that `given`, a move to this folder or None, leaves it. Raises what read_record does."""
    path = record_path(root)
    record = read_record(path)
    if given and record.get("adopted") != given.id:
        record = {**read_record(given.path), "adopted": given.id}
    elif not given and not record:
        record = read_record(earlier_path(root))
    if record.get("version") == VERSION:
        return record
    return {"version": VERSION, **({"adopted": record["adopted"]} if "adopted" in record else {})}


def start_over(root, given):
    """With the records held: a folder whose record is damaged or another library's gets an empty one, so that
    everything is verified and nothing read before is saved over it. Of a move to this folder (`given`) it is that
    move's record, and the next save finishes the move. Otherwise what is beside the record goes, and last a FOREIGN
    note: a copy made here later brings another, and starts over again."""
    path, record = record_path(root), empty_record()
    if given and given.path:
        record["adopted"] = given.id
        write_record(path, record)
    elif write_record(path, record) and forget_encodes(fresh_files(path)) and given == handoff(root) == FOREIGN:
        # Looked at again: a library moved here meanwhile has a note of its own.
        forget_encodes(filter(None, [own_file(root, note_place(root) or NOTES[0])]))
    return record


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
        with records_lock(folder) as held:
            if not held:
                raise OSError("another program is using the records, or they cannot be locked")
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
    """Whether the record was written: the next load gives it, whatever else is still to be done. `record`: one
    load() gave, changed. It is not written when the library was replaced since, or when that cannot be told: the
    record is then about files that are gone. `taken`: what encoders left (remembered_encodes) that the record now has."""
    path = record_path(root)
    with records_lock(path.parent) as held:
        if not held:
            print("Could not remember sound verification: the records are in use or cannot be written")
            return False
        given = handoff(root)
        try:
            # Read also when the note says which move it is: what is there and cannot be read is not written over.
            known = given not in (FOREIGN, UNREAD) and record.get("adopted") == current(root, given).get("adopted")
        except (OSError, ValueError) as error:
            print(f"Could not remember sound verification: the record there cannot be read ({error})")
            return False
        if not known:
            print("The library was replaced while its sound was verified: the new one is verified on its own")
            return False
        if not write_record(path, record):
            return False
        forget_encodes(taken)
        if given:
            settle(root, given)
        if (earlier := earlier_path(root)) != path:
            forget_encodes([earlier])
        return True


def settle(root, given):
    """Once the folder's own record is written, remove what the replaced library left beside it, the record it
    was made from, and last the note. Whatever cannot be removed keeps the note, by which it is told apart, and
    so does what encoders left for a verification still to come. The next save tries again. Called with the
    records held; only this move's note is removed, whatever is in its place by now."""
    if forget_encodes([given.path, *fresh_files(record_path(root))]) and not fresh_files(given.path):
        for place in NOTES:
            note = note_says(note_bytes(root, place))
            if note and note[2] == given.id and (path := own_file(root, place)):
                forget_encodes([path])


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
    file of its own beside the record: no writer reads or replaces another's."""
    if not verified:
        return True
    with records_lock(record_path(root).parent) as held:  # Or the note could go between looking at it and this.
        path = fresh_owner(root)
        return held and write_record(path.with_name(f"{path.stem}.{uuid4().hex}.fresh.json"),
                                     {"version": VERSION, "streams": verified})


def fresh_owner(root):
    """The record that what this folder's encoders leave is beside (handoff)."""
    given = handoff(root)
    return given.path if given and given.path else record_path(root)


def fresh_files(path):
    """What remember_encodes left beside the record `path`."""
    return sorted(path.parent.glob(path.stem + ".*.fresh.json"))


def remembered_encodes(root):
    """({file: [[size, time], ...]}, the files read): what remember_encodes kept and no verification has taken
    into the record yet. None of a folder in doubt (handoff): they can be another library's."""
    found, read = {}, []
    with records_lock(record_path(root).parent, create=False):
        parts = [] if handoff(root) in (FOREIGN, UNREAD) else fresh_files(fresh_owner(root))
    for part in parts:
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


def clean_original_temporaries(audio):
    """Remove only staging files in the original banks, with the preparation lock held."""
    if own_folder(audio.parent, audio.name) is None:
        return
    for directory, children, files in os.walk(audio):
        folder = Path(directory)
        if folder == audio:
            children[:] = [name for name in children if name != "enhanced" and not linked(folder / name)]
        else:
            for name in children:
                path = folder / name
                if not old_manifest_directory(path.relative_to(audio.parent).as_posix()) or linked(path):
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
    """Called under the preparation lock before starting any encoders, for `audio/enhanced` of a prepared folder. What
    is behind a link, there or on the way, is not entered."""
    folder = own_folder(enhanced.parents[1], f"{enhanced.parent.name}/{enhanced.name}")
    for directory, children, files in os.walk(folder) if folder else ():
        children[:] = [name for name in children if not linked(Path(directory) / name)]
        for name in files:
            if (re.fullmatch(r"\.[0-9a-f]{32}\.(?:part|opus)", name)
                    or re.fullmatch(r"[^/]+\.json\.[a-z0-9_]{8}\.part", name)):
                try:
                    (Path(directory) / name).unlink(missing_ok=True)
                except OSError as error:
                    print(f"Could not remove interrupted sound encode {name}: {error}")
