"""Checkpoints for interrupted 2005 mod preparation. Only unpruned work can resume."""

import hashlib
import os
from pathlib import Path

from zero_paths import is_link, plain
from zero_retry import rmtree, unlink


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            result.update(block)
    return result.hexdigest()


def input_files(base, add_ons, replaces):
    """Fingerprint payloads even when unpacking preserves size and modification time."""
    library = base / ".prepare-swbf2.json"
    rows = [(Path(plain(base.resolve())).as_posix(), library.stat().st_mtime_ns, digest(library))] if library.is_file() else []
    for path in sorted((base / "sides").glob("*/units.json")):
        rows.append((path.relative_to(base).as_posix(), digest(path)))
    for target, path in sorted(replaces.items()):
        rows.append((target, digest(path)))
    for addon in add_ons:
        for path in sorted(p for p in addon.folder.rglob("*") if p.is_file()):
            rows.append((addon.name, path.relative_to(addon.folder).as_posix(), digest(path)))
    return rows


def stamp(path):
    info = path.stat()
    return [info.st_size, digest(path) if path.suffix.lower() == ".json" else info.st_mtime_ns]


def products(root, paths):
    return {path.relative_to(root).as_posix(): stamp(path) for path in paths if path.is_file()}


_CONTROL = {".locks", ".prepare.lock", ".prepare-mod.json", ".bfe-family.json"}


def check_destination(root, receipt):
    """Only clear earlier work in a dedicated output folder. A caller of
    --mod can point the tools at an arbitrary directory, even a library."""
    work = root.parent.parent
    if (root.name == ".content" and root.parent.name == "swbf2" and work.name.endswith(".work")
            and work.parent.name == "prepared" and not root.is_symlink()):
        return
    if receipt.get("family") == "swbf2" and "swbf2Version" in receipt:
        return
    for path in root.iterdir():
        if path.name in _CONTROL or path.name == "missions.json":
            continue
        if path.name == "audio" and path.is_dir() and all(p.name == "enhanced" for p in path.iterdir()):
            continue
        raise ValueError(f"Use a dedicated mod output folder. Unrecognized existing files in {plain(root)}.")


def _disk_name(root, rel):
    """Find a receipt spelling absent from the listing. Check the lookup in each
    folder itself: its case and Unicode rules need not be its parent's."""
    from zero_outputs2 import relative_name
    here = root
    try:
        for part in relative_name(rel).split("/"):
            info = (here / part).lstat()
            if is_link(info):
                return None
            names = {p.name: p for p in here.iterdir()}
            if part in names:
                here = names[part]
                continue
            # Some shares return no file IDs. Even there require a successful
            # lookup above and a unique matching entry in this directory.
            matches = [p for p in names.values() if (info.st_ino or p.name.casefold() == part.casefold())
                       and os.path.samestat(info, p.lstat())]
            if len(matches) != 1:
                return None
            here = matches[0]
        return here.relative_to(root).as_posix()
    except (OSError, ValueError):
        return None


def mismatch(root, outputs):
    """The first file that is not as its last successful writer left it, or "". Steps share outputs
    (audio/index.json, a sound bank several maps play), and their mission scripts can spell one
    name in different letter case: on a disk that ignores case the last writer's file is the only one."""
    actual = {}
    for entry in root.iterdir():
        if entry.name in _CONTROL or entry.name == "missions.json":
            continue
        for path in entry.rglob("*") if entry.is_dir() else [entry]:
            if path.is_file():
                actual[path.relative_to(root).as_posix()] = path
    expected, aliases = {}, {}
    # A stream can be written by dozens of maps. Resolve each spelling
    # once and keep the last writer, even when reporting a missing file.
    for key, files in reversed(outputs):
        for rel, row in files.items():
            if rel not in actual and rel not in aliases:
                aliases[rel] = _disk_name(root, rel)
            name = aliases.get(rel, rel)
            if name not in actual:
                return f"{rel} from {key} is missing"
            expected.setdefault(name, (key, row))
    for rel, path in actual.items():
        if rel not in expected:
            return f"{rel} was not written by a finished step"
        key, row = expected[rel]
        if row != stamp(path):
            return f"{rel} changed after {key}"
    return ""


def resume(root, receipt, inputs, steps):
    """A torn install can affect several steps through merged files. Restart the
    work tree as a unit if any output, producer or prerequisite is unaccounted for."""
    from prepare import needs, satisfied
    outputs = receipt.get("products")
    if (receipt.get("inputs") == inputs and receipt.get("family") == "swbf2"
            and isinstance(outputs, list) and receipt.get("complete") is False):
        try:
            done = {key for key, files in outputs if isinstance(files, dict)}
            planned = {step[0] for step in steps}
            pending = planned - done
            if (len(done) == len(outputs) and done <= planned and done == set(receipt["done"])
                    and all(satisfied(dep, pending) for s in steps if s[0] in done for dep in needs(s)["after"])
                    and not mismatch(root, outputs)):
                return outputs
        except (OSError, TypeError, ValueError, KeyError):
            pass

    # Never use paths from a receipt as deletion targets. Keep the lock,
    # family marker and the scratch files of this run.
    check_destination(root, receipt)
    for entry in root.iterdir():
        if entry.name in _CONTROL:
            continue
        if entry.is_symlink() or not entry.is_dir():
            unlink(entry)
        else:
            rmtree(entry)
    return []
