"""How much memory the preparation may use, and running work within it.

The Enhanced sound is the hungriest part of a preparation: its longest items
(a 191 s four-channel stream, a battle's music with its 5.1 and 7.1 copies)
need about 1 GB each while they are made, and several of them side by side
once took a 16 GB computer into swap until the system's memory daemon ended
the app. So the sound never plans past what the computer has free:

- available() is the memory free now: the system's MemAvailable, and inside
  a cgroup with a limit (systemd's scope for the app, a container) the room
  left under that limit, whichever is less. Windows and macOS report theirs
  through their own calls.
- budget() is what a stage may plan with: available less a reserve for the
  desktop, the app's own window and whatever the player starts meanwhile.
  It never counts swap.
- run_groups() runs groups of items (each battle's sound) through one
  process pool as they come, in their order, starting each item only when
  the estimated memory of the items running plus its own fits the budget,
  and the memory free at that moment still leaves the reserve after it. One
  item always runs, so a computer with little memory goes slowly instead of
  stopping. Which items run beside which changes nothing in what each one
  makes.

BFE_SOUND_WIDTH (between 0 and 1, the desktop app's choice after a
preparation it could not finish) scales the sound stage down: its budget,
how many sound steps run at once and their workers.
"""

import os
import sys
import time
from collections import deque
from concurrent.futures import FIRST_COMPLETED, wait
from concurrent.futures.process import BrokenProcessPool
from pathlib import Path

MB = 1 << 20
GB = 1 << 30
# Kept free for the desktop and the app beside the preparation: 1 GB, or an
# eighth of the computer's memory where that is more.
RESERVE_MIN = 1 * GB
RESERVE_SHARE = 0.125
# Where nothing reports the memory free, a stage plans with this much.
UNKNOWN = 4 * GB
# How far past an item waiting for memory the queue is searched for items that fit beside it.
LOOKAHEAD = 256


def _meminfo():
    """(total, available) bytes from /proc/meminfo, or (None, None)."""
    try:
        info = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines())
        return int(info["MemTotal"].split()[0]) * 1024, int(info["MemAvailable"].split()[0]) * 1024
    except (OSError, KeyError, ValueError, IndexError):
        return None, None


def _reclaimable(path):
    """The file cache a cgroup holds, which is given back when needed (as MemAvailable counts it);
    shared memory is counted as file but is not given back. 0 when the cgroup does not say."""
    try:
        stat = dict(line.split() for line in (path / "memory.stat").read_text(encoding="utf-8").splitlines() if line.count(" ") == 1)
        return max(0, int(stat.get("file", 0)) - int(stat.get("shmem", 0)))
    except (OSError, ValueError):
        return 0


def _cgroup_room(proc=Path("/proc/self/cgroup"), root=Path("/sys/fs/cgroup"), *, limits=False):
    """The room left under the tightest memory.max of this process's cgroup
    and its parents (cgroup v2), or None without a limit; with limits, the
    tightest limit itself."""
    try:
        line = next(line for line in proc.read_text(encoding="utf-8").splitlines() if line.startswith("0::"))
    except (OSError, StopIteration):
        return None
    path = root / line[3:].strip().lstrip("/")
    room = None
    while True:
        try:
            limit = (path / "memory.max").read_text(encoding="utf-8").strip()
            if limit != "max":
                current = 0 if limits else int((path / "memory.current").read_text(encoding="utf-8").strip())
                if current:
                    current -= _reclaimable(path)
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
    # A small or disabled pagefile can leave less commit headroom than free RAM.
    return int(status.ullTotalPhys), min(int(status.ullAvailPhys), int(status.ullAvailPageFile))


def _macos():
    """macOS: the total from sysconf, the free and reclaimable pages from vm_stat."""
    import subprocess
    total = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")
    try:
        text = subprocess.run(["vm_stat"], capture_output=True, text=True, encoding="utf-8", errors="replace",
                              timeout=5, check=True).stdout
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


def own_private(fallback=256 * MB):
    """This process's own private memory now (Linux: its anonymous resident pages; macOS: its
    largest resident size so far; Windows: its private bytes), or fallback where nothing says."""
    try:
        if sys.platform.startswith("linux"):
            for line in Path("/proc/self/status").read_text(encoding="utf-8").splitlines():
                if line.startswith("RssAnon:"):
                    return int(line.split()[1]) * 1024
        elif sys.platform == "darwin":
            import resource
            return int(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
        elif sys.platform == "win32":
            import ctypes
            from ctypes import wintypes

            class Counters(ctypes.Structure):
                _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                            ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                            ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t),
                            ("PrivateUsage", ctypes.c_size_t)]
            counters = Counters()
            counters.cb = ctypes.sizeof(Counters)
            current = ctypes.windll.kernel32.GetCurrentProcess
            current.restype = wintypes.HANDLE
            info = ctypes.windll.psapi.GetProcessMemoryInfo
            info.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
            info.restype = wintypes.BOOL
            if info(current(), ctypes.byref(counters), counters.cb):
                return int(counters.PrivateUsage)
    except (OSError, ValueError, AttributeError, ImportError):
        pass
    return fallback


def give_back():
    """This process's garbage collected and, with glibc, its freed heap returned to the system:
    reading the game's scripts and catalog to plan leaves about a hundred MB in reference cycles
    and freed blocks that would otherwise stay with the preparation to its end."""
    import gc
    gc.collect()
    trim()


def trim():
    """With glibc, the freed heap returned to the system. Blocks under its mapping threshold (which
    rises to 32 MB as large ones are freed) stay with the process otherwise: a worker that lives on
    after a long sound item would keep hundreds of MB the items' plan no longer counts."""
    if sys.platform.startswith("linux"):
        try:
            import ctypes
            ctypes.CDLL(None).malloc_trim(0)
        except (OSError, AttributeError):
            pass


def available():
    """Bytes free for new work now, or None where nothing says."""
    _, free = memory()
    room = _cgroup_room() if sys.platform.startswith("linux") else None
    if free is None:
        return room
    return free if room is None else min(free, room)


def installed():
    """The computer's memory, or the app's cgroup limit where that is less; None where nothing says."""
    total, _ = memory()
    limit = _cgroup_room(limits=True) if sys.platform.startswith("linux") else None
    if limit is not None:
        total = limit if total is None else min(total, limit)
    return total


def reserve(total=None):
    """The memory kept free: 1 GB, or an eighth of the computer's (or of the app's cgroup limit,
    where that is less)."""
    if total is None:
        total = installed()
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


def run_groups(pool, arrivals, ended, limit, *, most, free=available, keep=None, poll=0.25, report=None, every=60.,
               grow=None, regrow=5., least=1):
    """Runs groups of items (a battle's sound) through pool as they come, in order: a group's items
    after those of the groups before it, so one group's last items run beside the next one's first.
    The next item starts only when the cost of those running plus its own fits limit and (when free()
    reports) the memory free now less its cost still leaves keep; one always runs; at most `most`
    at once (the pool's workers), so none waits in its queue holding a share of the limit. While
    the first waiting item does not fit (a long stream beside another), later ones that do fit run
    beside it, but only within the room it will leave (limit less its own cost), so it starts as
    soon as the items before it end rather than after everything behind it.

    A group has items, cost(item), task(item) -> (function, argument) for the pool, done(item, result)
    (True when the item must come again, at the back of the queue) and finish() once all its items
    have ended; run_groups keeps its counts (queued, running) and its error. A group may also have
    key(item): an item whose key (not None) an earlier item still queued or running has is not run
    again but follows that one, and its group's done() gets that one's result (two battles sharing
    a stream segment: the second takes what the first makes). arrivals(block) gives the groups that
    came since (an empty list when none yet; with block it waits for one), None once no more will
    come. ended(group, error) is called as each group's items have all ended, after its finish()
    (error None) or with what failed: an item's error fails its own group, once its running items
    end, and the others go on (an item followed by others hands its place to the first of them). A
    broken pool (a worker the system ended) fails every group in hand and ends the run with that
    error.

    So that one log says where a stage's time went: a group's spent(item, result), when it has one,
    is called with each result its item's own run gave (before done); its `held` counts the seconds
    its item at the head of the queue waited for memory while a worker was free, `held_free` the part
    of them the memory free now (not the limit) held it back. report(state), when given, is called
    about every `every` seconds with what the run is doing (a dict: running, queued, groups, held:
    None, "limit" or "free", free: the last reading, lowest: the lowest, idle: seconds since an item
    last ended, limit: the limit now).

    grow(used), when given, is asked at most every `regrow` seconds for the limit now (used: the
    planned memory of the items running): a stage planned while other work held memory widens as
    that work gives it back. Up to `least` items run past the limit whenever the memory free now
    keeps the reserve after each (a small plan on a computer that has the room: not one at a time)."""
    keep = reserve() if keep is None else keep
    grown = 0.
    pending = deque()
    running = {}
    groups = []
    leaders = {}  # key -> (group, item) queued or running
    followers = {}  # key -> [(group, item)] waiting for the leader's result
    used = beside = 0  # beside: the planned memory of items started beside one that waited
    closed = False
    readings = {"free": None, "lowest": None}
    last_end = last_report = time.monotonic()

    def free_now():
        room = free()
        if room is not None:
            readings["free"] = room
            readings["lowest"] = room if readings["lowest"] is None else min(readings["lowest"], room)
        return room

    def key_of(group, item):
        return group.key(item) if hasattr(group, "key") else None

    def promote(key):
        """The leader of key is gone without a result: the first follower runs in its place."""
        leaders.pop(key, None)
        waiting = followers.pop(key, [])
        if waiting:
            leaders[key] = waiting[0]
            pending.append(waiting[0])
            if waiting[1:]:
                followers[key] = waiting[1:]

    def fail(group, error):
        """An item of group failed: its queued items and followers are dropped, and items others
        follow hand their place on."""
        nonlocal pending
        group.error = error
        dropped = [entry for entry in pending if entry[0] is group]
        pending = deque(entry for entry in pending if entry[0] is not group)
        for key in list(followers):
            followers[key] = [entry for entry in followers[key] if entry[0] is not group]
            if not followers[key]:
                del followers[key]
        for _, item in dropped:
            key = key_of(group, item)
            if key is not None and leaders.get(key, (None,))[0] is group:
                promote(key)
        group.queued = 0

    try:
        while True:
            if not closed:
                # Wait for the next group only with none in hand: one whose items all ended is
                # finished below first.
                arrived = arrivals(not pending and not running and not groups)
                if arrived is None:
                    closed = True
                else:
                    for group in arrived:
                        group.queued, group.running, group.error = len(group.items), 0, None
                        group.held = group.held_free = 0.
                        groups.append(group)
                        for item in group.items:
                            key = key_of(group, item)
                            if key is not None and key in leaders:
                                followers.setdefault(key, []).append((group, item))
                                continue
                            if key is not None:
                                leaders[key] = (group, item)
                            pending.append((group, item))
            for group in [g for g in groups if not g.queued and not g.running]:
                groups.remove(group)
                error = group.error
                if error is None:
                    try:
                        group.finish()
                    except Exception as failure:  # noqa: BLE001 - that group fails, the others go on
                        error = failure
                ended(group, error)
            # In order; when the first waiting item does not fit beside those running, later ones that
            # do may start beside it, but only within the room it leaves itself (beside), so it starts
            # as soon as the large items before it end.
            if grow is not None and time.monotonic() - grown >= regrow:
                grown = time.monotonic()
                limit = grow(used)
            waiting = None
            fresh = 0  # the planned memory of the items this pass started
            held = None  # (the group, "limit" or "free") of the first item waiting for memory
            at = 0
            while at < len(pending) and at < LOOKAHEAD and (not running or len(running) < most):
                group, item = pending[at]
                need = group.cost(item)
                if running:
                    if len(running) < least:
                        # A tight plan never holds the stage to fewer than `least` items while the
                        # memory free now (less what this pass started) keeps the reserve after this.
                        room = free_now()
                        fits = used + need <= limit if room is None else room - fresh - need >= keep
                        cause = "free"
                    else:
                        fits = used + need <= limit and (waiting is None or beside + need <= limit - waiting)
                        cause = "limit"
                        if fits:
                            room = free_now()
                            fits = room is None or room - need >= keep
                            cause = "free"
                    if not fits:
                        if waiting is None:
                            waiting = need
                            held = (group, cause)
                        at += 1
                        continue
                del pending[at]
                group.queued -= 1
                fn, argument = group.task(item)
                around = waiting is not None
                running[pool.submit(fn, argument)] = (group, item, need, around)
                group.running += 1
                used += need
                fresh += need
                beside += need if around else 0
            if not running:
                if closed and not groups:
                    return
                continue
            if held is not None and len(running) >= most:
                held = None  # every worker is busy: nothing waits for memory alone
            before = time.monotonic()
            finished, _ = wait(running, timeout=poll if not closed else every if report else None,
                               return_when=FIRST_COMPLETED)
            now = time.monotonic()
            if held is not None:
                held[0].held += now - before
                if held[1] == "free":
                    held[0].held_free += now - before
            if finished:
                last_end = now
            if report is not None and now - last_report >= every:
                last_report = now
                report({"running": len(running), "queued": len(pending) + sum(map(len, followers.values())),
                        "groups": len(groups), "held": held[1] if held else None, "free": readings["free"],
                        "lowest": readings["lowest"], "idle": now - last_end, "limit": limit})
            for future in finished:
                group, item, need, around = running.pop(future)
                used -= need
                beside -= need if around else 0
                group.running -= 1
                key = key_of(group, item)
                try:
                    result = future.result()
                except BrokenProcessPool:
                    raise
                except Exception as error:  # noqa: BLE001 - its group fails once its running items end
                    if key is not None:
                        promote(key)
                    if group.error is None:
                        fail(group, error)
                    continue
                if hasattr(group, "spent"):
                    group.spent(item, result)
                if group.error is not None:
                    if key is not None:
                        promote(key)
                    continue
                if group.done(item, result):
                    pending.append((group, item))
                    group.queued += 1
                    continue
                if key is None:
                    continue
                leaders.pop(key, None)
                for other, theirs in followers.pop(key, []):
                    other.queued -= 1
                    if other.error is None and other.done(theirs, result):
                        other.queued += 1
                        if key in leaders:
                            followers.setdefault(key, []).append((other, theirs))
                        else:
                            leaders[key] = (other, theirs)
                            pending.append((other, theirs))
    except BrokenProcessPool as error:
        for group in groups:
            ended(group, error)
        raise
