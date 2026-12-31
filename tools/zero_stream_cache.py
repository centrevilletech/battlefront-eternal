"""One preparation's copies of the original sound streams, each read from its archive once.

The 2005 maps are prepared side by side, each in an empty working folder of its own, and an era's maps all
open the same streams of the same archive (its music alone is 300 MB). tools/zero_mission2.py names a folder of
its run in $BFE_STREAM_CACHE, on the prepared folder's own disk: the first map that needs a stream writes it
there, and every map's working folder gets a hard link to that file. On disks without links the preparation
skips the cache. A link that fails after the initial check falls back to a copy.

An entry belongs to one archive as it is on disk (its path, identity, size and time) and one stream name, so
an add-on's stream of the same name is another entry. Nothing writes to an entry after its record: a record
that does not match its files (a writer that stopped, a damaged file) has the entry made again. The record is
beside the entry's folder, where no stream's name reaches it.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile

from zero_paths import file_lock, replace_durably, write_text_lf
from zero_retry import replace, rmtree, unlink

# How often a stream is asked for again when its archive is replaced meanwhile.
ATTEMPTS = 3


class ArchiveReplaced(OSError):
    def __init__(self, source):
        super().__init__(f"{source} changed while its streams were read")


def folder():
    """The run's folder of streams, or None outside a preparation that keeps one."""
    name = os.environ.get("BFE_STREAM_CACHE", "").strip()
    return Path(name) if name else None


def supports_links(directory):
    """Probe the preparation's own volume before setting aside space for shared files."""
    try:
        with tempfile.TemporaryDirectory(dir=directory) as scratch:
            source = Path(scratch) / "source"
            source.touch()
            os.link(source, source.with_name("link"))
            return source.stat().st_nlink > 1
    except (OSError, NotImplementedError):
        return False


def identity(source):
    """The archive at source as it is on disk now: another file there, or new contents, is another archive."""
    info = os.stat(source)
    return (os.path.normcase(os.path.realpath(source)), info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns)


def entry_name(archive, name):
    return hashlib.sha256(json.dumps([*archive, name]).encode("utf-8")).hexdigest()[:32]


def record_path(entry):
    return entry.with_name(f"{entry.name}.ready")


def _stamp(path):
    info = os.stat(path)
    return [info.st_size, info.st_mtime_ns]


def _segments(entry, files):
    """The segment count a finished entry records, or None when it is not whole."""
    try:
        record = json.loads(record_path(entry).read_bytes())
        whole = record["files"] == {file: _stamp(entry / file) for file in files}
        return record["segments"] if whole and type(record["segments"]) is int else None
    except (OSError, ValueError, KeyError, TypeError):
        return None


def link_or_copy(source, target):
    """Put source's bytes at target: a hard link, or a copy where the disk makes none."""
    part = target.with_name(f"{target.name}.{os.getpid()}.part")
    unlink(part, missing_ok=True)
    try:
        os.link(source, part)
    except (OSError, NotImplementedError):
        shutil.copyfile(source, part)
        replace_durably(part, target)
        return
    replace(part, target)
    # Renaming one link of a file over another does nothing on POSIX, and leaves both.
    unlink(part, missing_ok=True)


def place(cache, source, name, out_dir, write):
    """Put the stream `name` of the archive `source` in out_dir, from the cache. write(folder) writes its .bin
    and .json into a folder and returns its segment count, or None when the archive has no such stream, with the
    archive (identity) it read. Returns the same two for what is in out_dir: an archive replaced while this
    waited for the entry or read it is not the one a map asks for, and the new one is read instead."""
    files = (f"{name}.bin", f"{name}.json")
    for _ in range(ATTEMPTS):
        archive = identity(source)
        key = entry_name(archive, name)
        entry = cache / key
        with file_lock(cache / f"{key}.lock"):
            segments = _segments(entry, files)
            found = segments is not None
            if not found:
                unlink(record_path(entry), missing_ok=True)
                if entry.exists():
                    rmtree(entry)
                entry.mkdir()
                try:
                    segments, read = write(entry)
                except ArchiveReplaced:
                    continue
                if read != archive:
                    continue
            if identity(source) != archive:
                continue
            if segments is None:
                return None, archive
            if not found:
                part = record_path(entry).with_suffix(".part")
                write_text_lf(part, json.dumps({"segments": segments,
                                                "files": {file: _stamp(entry / file) for file in files}}))
                replace(part, record_path(entry))
        for file in files:
            link_or_copy(entry / file, out_dir / file)
        return segments, archive
    raise ArchiveReplaced(source)
