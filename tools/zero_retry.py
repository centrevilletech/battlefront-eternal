"""Renames and removals that wait out another program holding the file for a moment.

Windows refuses to rename, replace or remove a file while another program has it open without
sharing it for that: an antivirus scanning a file just written, the search indexer, Explorer
making a thumbnail. It answers "access denied" (5), "sharing violation" (32) or "lock
violation" (33), and those programs let go within a second or two. Every rename, replace and
removal of the preparation tools goes through here and tries again over about three seconds
before it gives up; a file that stays held is reported as before. Other platforms never refuse
for this, so nothing waits there. The client's preparation code waits the same way
(rust/bfe-desktop/src/busy.rs).
"""

import os
from pathlib import Path
import shutil
import sys
import time

# The waits between tries, in seconds (3.18 s in all).
WAITS = (0.01, 0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.5, 0.5, 0.5, 0.5)
# Access denied, sharing violation, lock violation.
BUSY = frozenset((5, 32, 33))
# A folder whose last file another program still holds is "not empty" (145) until it lets go.
NOT_EMPTY = 145


def busy(error):
    """Whether Windows answered that another program has the file open."""
    return getattr(error, "winerror", None) in BUSY


def retried(action, *args, waits=WAITS, transient=busy, what=None):
    """action(*args), tried again after each wait while the error says the file is held. A wait that ended in
    success is said on stderr (the preparation log) with what it was for."""
    waited = 0.0
    for wait in waits:
        try:
            result = action(*args)
        except OSError as error:
            if not transient(error):
                raise
        else:
            if waited and what is not None:
                print(f"waited {waited:.2f} s for {what}, which another program held", file=sys.stderr, flush=True)
            return result
        time.sleep(wait)
        waited += wait
    return action(*args)


def replace(source, target):
    """Path(source).replace(target), waiting out a held file. Returns target as a Path."""
    return retried(lambda: Path(source).replace(target), what=Path(target).name)


def unlink(path, missing_ok=False):
    """Path(path).unlink(missing_ok), waiting out a held file."""
    retried(lambda: Path(path).unlink(missing_ok=missing_ok), what=Path(path).name)


def _emptying(error):
    return busy(error) or getattr(error, "winerror", None) == NOT_EMPTY


def rmdir(path):
    """Remove an empty folder, waiting out a file in it that was removed while another program held it."""
    retried(os.rmdir, path, transient=_emptying)


def rmtree(path, ignore_errors=False):
    """shutil.rmtree, each removal waiting out a held file (and its folder's last file let go)."""
    def again(function, name, failure):
        error = failure if isinstance(failure, BaseException) else failure[1]
        if function in (os.unlink, os.remove) and busy(error):
            try:
                return retried(function, name)
            except OSError as later:
                error = later
        elif function is os.rmdir and _emptying(error):
            try:
                return retried(function, name, transient=_emptying)
            except OSError as later:
                error = later
        if not ignore_errors:
            raise error
        return None

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=again)
    else:
        shutil.rmtree(path, onerror=again)
