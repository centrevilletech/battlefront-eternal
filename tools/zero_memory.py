"""How much memory the preparation may use, and running work within it.

The Enhanced sound is the hungriest part of a preparation: one long stream
(a battle's music with its 5.1 and 7.1 copies) needs about 2 GB while it is
made. Run four of those per sound step, two steps at once, and a 16 GB
computer goes into swap until the system's memory daemon ends the app. So the
sound steps never plan past what the computer has free:

- available() is the memory free now: the system's MemAvailable, and inside
  a cgroup with a limit (systemd's scope for the app, a container) the room
  left under that limit, whichever is less. Windows and macOS report theirs
  through their own calls.
- budget() is what a stage may plan with: available less a reserve for the
  desktop, the app's own window and whatever the player starts meanwhile.
  It never counts swap.
- run_within() runs items through a process pool in their order, starting
  each only when the estimated memory of the items running plus its own fits
  the budget, and the memory free at that moment still leaves the reserve
  after it. One item always runs, so a computer with little memory goes
  slowly instead of stopping. Which items run beside which changes nothing
  in what each one makes.

BFE_SOUND_WIDTH (between 0 and 1, the desktop app's choice after a
preparation it could not finish) scales the sound stage down: its budget,
how many sound steps run at once and their workers.
"""

import os
import sys
from collections import deque
from concurrent.futures import FIRST_COMPLETED, wait
from pathlib import Path

MB = 1 << 20
GB = 1 << 30
# Kept free for the desktop and the app beside the preparation: 1 GB, or an
# eighth of the computer's memory where that is more.
RESERVE_MIN = 1 * GB
RESERVE_SHARE = 0.125
# Where nothing reports the memory free, a stage plans with this much.
UNKNOWN = 4 * GB


def _meminfo():
    """(total, available) bytes from /proc/meminfo, or (None, None)."""
    try:
        info = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
        return int(info["MemTotal"].split()[0]) * 1024, int(info["MemAvailable"].split()[0]) * 1024
    except (OSError, KeyError, ValueError, IndexError):
        return None, None


def _cgroup_room(proc=Path("/proc/self/cgroup"), root=Path("/sys/fs/cgroup")):
    """The room left under the tightest memory.max of this process's cgroup
    and its parents (cgroup v2), or None without a limit."""
    try:
        line = next(line for line in proc.read_text().splitlines() if line.startswith("0::"))
    except (OSError, StopIteration):
        return None
    path = root / line[3:].strip().lstrip("/")
    room = None
    while True:
        try:
            limit = (path / "memory.max").read_text().strip()
            if limit != "max":
                current = int((path / "memory.current").read_text().strip())
                left = max(0, int(limit) - current)
                room = left if room is None else min(room, left)
        except (OSError, ValueError):
            pass
        if path == root or root not in path.parents:
            return room
        path = path.parent


def _windows():
    import ctypes

    class Status(ctypes.Structure):
        _fields_ = [("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong),
                    ("ullTotalPhys", ctypes.c_ulonglong), ("ullAvailPhys", ctypes.c_ulonglong),
                    ("ullTotalPageFile", ctypes.c_ulonglong), ("ullAvailPageFile", ctypes.c_ulonglong),
                    ("ullTotalVirtual", ctypes.c_ulonglong), ("ullAvailVirtual", ctypes.c_ulonglong),
                    ("ullAvailExtendedVirtual", ctypes.c_ulonglong)]
    status = Status()
    status.dwLength = ctypes.sizeof(Status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        return None, None
    return int(status.ullTotalPhys), int(status.ullAvailPhys)


def _macos():
    """macOS: the total from sysconf, the free and reclaimable pages from vm_stat."""
    import subprocess
    total = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")
    try:
        text = subprocess.run(["vm_stat"], capture_output=True, text=True, timeout=5, check=True).stdout
    except (OSError, subprocess.SubprocessError):
        return total, None
    page = 4096
    counts = {}
    for line in text.splitlines():
        if "page size of" in line:
            page = int("".join(ch for ch in line.split("page size of", 1)[1] if ch.isdigit()) or page)
        elif ":" in line:
            name, value = line.split(":", 1)
            digits = "".join(ch for ch in value if ch.isdigit())
            if digits:
                counts[name.strip()] = int(digits)
    free = sum(counts.get(name, 0) for name in ("Pages free", "Pages inactive", "Pages speculative", "Pages purgeable"))
    return total, free * page if counts else None


def memory():
    """(total, available) bytes of the computer, either None where unknown."""
    try:
        if sys.platform == "win32":
            return _windows()
        if sys.platform == "darwin":
            return _macos()
    except (OSError, ValueError, AttributeError):
        return None, None
    return _meminfo()


def available():
    """Bytes free for new work now, or None where nothing says."""
    _, free = memory()
    room = _cgroup_room() if sys.platform.startswith("linux") else None
    if free is None:
        return room
    return free if room is None else min(free, room)


def reserve(total=None):
    if total is None:
        total, _ = memory()
    return max(RESERVE_MIN, int((total or 0) * RESERVE_SHARE))


def budget(free=None, total=None):
    """Bytes a stage may plan with: the memory free less the reserve, at
    least 512 MB (one small item runs whatever the budget says)."""
    if free is None:
        free = available()
    if free is None:
        free = UNKNOWN + reserve(total)
    return max(512 * MB, free - reserve(total))


def width():
    """BFE_SOUND_WIDTH: the share of its usual width the sound stage runs
    at (1 when unset or unreadable)."""
    try:
        value = float(os.environ.get("BFE_SOUND_WIDTH", "1"))
    except ValueError:
        return 1.0
    return min(1.0, value) if value > 0 else 1.0


def run_within(pool, fn, items, cost, limit, done, *, make=None, free=available, keep=None, most=None):
    """Runs fn(make(item)) for every item through pool, in order: the next
    starts only when the cost of those running plus its own fits limit, and
    (when free() reports) the memory free now less its cost still leaves
    keep. One always runs. done(index, result) is called as each ends; an
    exception from fn propagates once the running items have ended. most: the
    items handed to the pool at once (its workers), so none waits in its queue
    holding a share of the limit."""
    keep = reserve() if keep is None else keep
    make = make or (lambda item: item)
    pending = deque(enumerate(items))
    running = {}
    used = 0
    failure = None
    while pending or running:
        while pending and failure is None:
            index, item = pending[0]
            need = cost(item)
            if running:
                if most is not None and len(running) >= most:
                    break
                if used + need > limit:
                    break
                room = free()
                if room is not None and room - need < keep:
                    break
            pending.popleft()
            running[pool.submit(fn, make(item))] = (index, need)
            used += need
        if not running:
            break
        finished, _ = wait(running, return_when=FIRST_COMPLETED)
        for future in finished:
            index, need = running.pop(future)
            used -= need
            try:
                result = future.result()
            except BaseException as error:  # noqa: BLE001 - re-raised below, after the rest end
                failure = failure or error
                continue
            done(index, result)
    if failure is not None:
        raise failure
