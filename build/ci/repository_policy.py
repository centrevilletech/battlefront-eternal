"""Keep game files out of Git and tie released battle digests to the simulation revision.

Every file a change adds or modifies is checked from its Git blob (links are never
followed): no original or prepared game folder, no game, media, archive or executable
signature or extension, nothing over 1 MiB, nothing that is not UTF-8 text. Files that
were already tracked when the check was introduced are listed in
build/ci/repository-policy.json under "legacy"; that list can only shrink. A new file
of the project's own that the rules reject (an icon, say) goes under "reviewed" with
its Git blob id and the reason, so every such file is a visible, reviewed decision and
any later change to it is another one. Lua source text is accepted only in the script
test fixture folders that file names. Whether a text file is the project's own work
still needs a person to judge.
"""
import argparse
import hashlib
import json
from pathlib import PurePosixPath
import re
import subprocess

import budgets

MAX_BYTES = 1024 * 1024
POLICY = "build/ci/repository-policy.json"
DATA_DIRS = ("data/game/", "extract/", "public/maps/", "public/sides/", "public/common/",
             "public/audio/", "tools/models/")
ASSET_SUFFIXES = set("""
    .lvl .odf .msh .mvs .bik .bk2 .bnk .snd .sfx .req .eng .loc .lua .luac .ter .wld
    .dds .tga .png .jpg .jpeg .bmp .gif .webp .ktx .ktx2 .basis .gltf .glb .obj .fbx
    .wav .ogg .mp3 .flac .opus .mp4 .avi .webm .iso .mds .mdf .cue .bin .dump
    .zip .7z .rar .gz .bz2 .xz .zst .pak .tar .ttf .otf .woff .woff2 .exe .dll .so .dylib
""".split())
MAGIC = (b"ucfb", b"BIK", b"KB2", b"DDS ", b"OggS", b"RIFF", b"\x1bLua", b"\x89PNG",
         b"glTF", b"PK\x03\x04", b"\x1f\x8b", b"MZ", b"\x7fELF", b"\xabKTX", b"fLaC",
         b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"7z\xbc\xaf", b"Rar!", b"\xfd7zXZ",
         b"(\xb5/\xfd", b"BZh", b"version https://git-lfs.github.com/spec/")
TABLE = "build/ci/released-battles.json"
LAYOUT = "rust/sim/schema/transport-layout.json"
MAPS = ("geo1", "kas2", "kam1", "nab1", "rhn2", "yav2")
TICKS = (600, 1200, 1800, 2400)


def asset_problem(name, mode, size, data, lua_dirs=()):
    """What is wrong with a tracked blob, or None. `data` is the start of the blob."""
    path = PurePosixPath(name.lower())
    if ".content" in path.parts or path.as_posix().startswith(DATA_DIRS) or path.name == ".prepare.json":
        return "prepared or original game folder"
    if mode not in ("100644", "100755"):
        return f"Git mode {mode} is not a regular file"
    if data.startswith(MAGIC):
        return "game, archive, media, executable or LFS file signature"
    suffixes = set(path.suffixes)
    lua_source = path.suffix == ".lua" and str(PurePosixPath(name).parent).startswith(tuple(lua_dirs))
    if suffixes & ASSET_SUFFIXES and not lua_source:
        return "game, media or archive extension"
    if size > MAX_BYTES:
        return f"larger than {MAX_BYTES} bytes"
    if b"\0" in data:
        return "binary data"
    try:
        data.decode("utf-8")
    except UnicodeDecodeError as error:
        # A prefix may end inside a character: only an error before the cut counts.
        if error.start < len(data) - 3 or size <= len(data):
            return "not UTF-8 text"
    return None


def blob_prefix(blob, size):
    # Never read a whole large blob: the decision needs its start only.
    with subprocess.Popen(["git", "cat-file", "blob", blob], cwd=budgets.ROOT,
                          stdout=subprocess.PIPE) as proc:
        data = proc.stdout.read(min(size, 1 << 16))
        proc.stdout.close()
    return data


def load_policy(text):
    policy = json.loads(text)
    legacy = policy["legacy"]
    if legacy != sorted(set(legacy)):
        raise ValueError(f"{POLICY}: legacy must be sorted and unique")
    return policy


def check_files(base):
    policy = load_policy((budgets.ROOT / POLICY).read_bytes())
    legacy = set(policy["legacy"])
    reviewed = policy.get("reviewed", {})
    lua_dirs = tuple(d.rstrip("/") for d in policy["lua_source_dirs"])
    issues = []
    old = budgets.previous(POLICY, base)
    if old is not None:
        grown = sorted(legacy - set(load_policy(old)["legacy"]))
        issues += [f"{name}: the legacy list may only shrink" for name in grown]
    tracked = set(budgets.paths())
    issues += [f"{name}: listed as legacy but no longer tracked; remove the entry"
               for name in sorted(legacy - tracked)]
    for name, entry in sorted(reviewed.items()):
        if not entry.get("reason"):
            issues.append(f"{name}: a reviewed file needs a reason")
        if name in legacy:
            issues.append(f"{name}: listed as both legacy and reviewed")
        if name not in tracked:
            issues.append(f"{name}: listed as reviewed but no longer tracked; remove the entry")
    # The index's mode and blob, never the work tree. --no-renames turns a move
    # into an addition, so a renamed asset is judged by its new name.
    fields = budgets.git("diff", "--cached", "--raw", "-z", "--no-abbrev", "--no-renames",
                         "--diff-filter=AMT", base, "--").split(b"\0")
    for header, raw_name in zip(fields[0::2], fields[1::2]):
        _, mode, _, blob, _ = header.decode().split()
        name = raw_name.decode("utf-8", "surrogateescape")
        if name in legacy and mode in ("100644", "100755"):
            continue
        if name in reviewed:
            if reviewed[name].get("blob") != blob:
                issues.append(f"{name}: changed since its review; record blob {blob} and the reason")
            elif mode in ("100644", "100755"):
                print(f"reviewed file {name}: {reviewed[name]['reason']}")
                continue
        size = int(budgets.git("cat-file", "-s", blob)) if mode != "160000" else 0
        data = blob_prefix(blob, size) if mode in ("100644", "100755", "120000") else b""
        issue = asset_problem(name, mode, size, data, lua_dirs)
        if issue:
            issues.append(f"{name}: {issue}")
    if issues:
        raise ValueError("\n".join(issues))


def flagged():
    """Every tracked path the file rules reject today: the content of a fresh legacy list."""
    policy = load_policy((budgets.ROOT / POLICY).read_bytes())
    lua_dirs = tuple(d.rstrip("/") for d in policy["lua_source_dirs"])
    names = []
    for record in budgets.git("ls-files", "-s", "-z").split(b"\0"):
        if not record:
            continue
        header, raw_name = record.split(b"\t", 1)
        mode, blob, _ = header.decode().split()
        name = raw_name.decode("utf-8", "surrogateescape")
        size = int(budgets.git("cat-file", "-s", blob)) if mode != "160000" else 0
        data = blob_prefix(blob, size) if mode != "160000" else b""
        if name not in policy.get("reviewed", {}) and asset_problem(name, mode, size, data, lua_dirs):
            names.append(name)
    return sorted(names)


def revision(layout):
    tag = json.loads(layout)["contract"]["simulation"]
    return int(re.fullmatch(r"bfe-sim-([1-9][0-9]*)", tag)[1])


def check_table(base):
    recorded = json.loads((budgets.ROOT / TABLE).read_bytes())
    if set(recorded) != set(MAPS) or any(set(row) != {str(t) for t in TICKS}
                                         for row in recorded.values()):
        raise ValueError("expected all 24 released battle checkpoints")
    if not all(re.fullmatch(r"[0-9a-f]{64}", digest)
               for ticks in recorded.values() for digest in ticks.values()):
        raise ValueError("invalid battle checkpoint commitment")
    old = budgets.previous(TABLE, base)
    if old is not None and json.loads(old) != recorded:
        if revision((budgets.ROOT / LAYOUT).read_bytes()) <= revision(budgets.previous(LAYOUT, base)):
            raise ValueError("released battle digest changed without increasing the simulation revision")
    return recorded


def verify_run(recorded, log):
    seen = set()
    for line in log.splitlines():
        if not line.startswith("digest "):
            continue
        match = re.fullmatch(r"digest (\w+) tick (\d+) ([0-9a-f]{16})", line)
        if not match:
            raise ValueError(f"malformed digest row: {line}")
        name, tick, digest = match.groups()
        if (name, tick) in seen or recorded.get(name, {}).get(tick) != hashlib.sha256(digest.encode()).hexdigest():
            raise ValueError(f"unexpected battle digest: {name} tick {tick}")
        seen.add((name, tick))
    if seen != {(m, t) for m, row in recorded.items() for t in row}:
        raise ValueError("the run did not produce all 24 checkpoints")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--digest-log", type=argparse.FileType(encoding="utf-8"))
    parser.add_argument("--show", action="store_true", help="print the tracked files the rules reject today")
    args = parser.parse_args()
    if args.show:
        print(json.dumps(flagged(), indent=2))
        raise SystemExit(0)
    if not args.base:
        parser.error("--base is required")
    check_files(args.base)
    table = check_table(args.base)
    if args.digest_log:
        verify_run(table, args.digest_log.read())
