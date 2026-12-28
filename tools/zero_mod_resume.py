"""Checkpoints for interrupted 2005 mod preparation. Only unpruned work can resume."""

import hashlib
from pathlib import Path

from zero_paths import plain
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
    return [info.st_size, digest(path) if path.suffix == ".json" else info.st_mtime_ns]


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


def ignores_case(root):
    """Whether this disk takes two spellings of a name for one file, as Windows and macOS do."""
    other = root.with_name(root.name.swapcase())
    try:
        return other.name != root.name and other.samefile(root)
    except OSError:
        return False


def mismatch(root, outputs):
    """The first file that is not as its last successful writer left it, or "". Steps share outputs
    (audio/index.json, a sound bank several maps play), and their mission scripts can spell one
    name in different letter case: on a disk that ignores case the last writer's file is the only one."""
    name = str.lower if ignores_case(root) else str
    expected = {}
    for key, files in outputs:
        expected.update((name(rel), (rel, key, row)) for rel, row in files.items())
    for entry in root.iterdir():
        if entry.name in _CONTROL or entry.name == "missions.json":
            continue
        for path in entry.rglob("*") if entry.is_dir() else [entry]:
            if not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            _, key, row = expected.pop(name(rel), (rel, "", None))
            if row is None:
                return f"{rel} was not written by a finished step"
            if row != stamp(path):
                return f"{rel} changed after {key}"
    for rel, key, _ in expected.values():
        return f"{rel} from {key} is missing"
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
