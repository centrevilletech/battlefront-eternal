"""The 2005 preparation's `textures` step: KTX2 copies of the core steps' textures, made once the game plays.

The core steps write PNGs alone (BFE_TEXTURES_LATER) and the game loads those until this step ends. The copies
stay products of the step that wrote their PNGs: a finished folder's rows join that step's list in the receipt,
as in a library whose core steps encoded their own, so earlier builds read the library too. An unlisted copy
beside its PNG never makes a core step run again (zero_outputs2.texture_copies; texture_copy in
rust/bfe-desktop/src/swbf2_tree.rs), so a run stopped here leaves a library that plays.

Each folder is encoded in a working folder on links to its PNGs and then installed, its ktx2.json last: a game
playing from the library meanwhile sees a folder's copies only once all of them are there.
"""

from pathlib import PurePosixPath

import ktx2
import zero_outputs2 as products
from zero_retry import rmtree, unlink
from zero_stream_cache import link_or_copy

STEP = "textures"


def available():
    return ktx2.find_encoder()[0] is not None


def _folders(rows):
    """The PNGs' names by the textures folder of a core step that holds them."""
    found = {}
    for rel, *_ in rows:
        folder, _, name = rel.rpartition("/")
        if products.texture_folder(folder) and name.endswith(".png"):
            found.setdefault(folder, set()).add(name)
    return found


def _uncovered(root, rows):
    """The folders with a PNG that is neither encoded nor left as a PNG for a reason its bytes give."""
    lists = products.copy_lists(root, rows)
    waiting = {}
    for folder, names in _folders(rows).items():
        record = lists.get(folder, {"files": {}, "skipped": {}})
        settled = {name for name, why in record["skipped"].items()
                   if isinstance(why, str) and not why.startswith("encode failed")}
        if not names <= record["files"].keys() | settled:
            waiting[folder] = names
    return waiting


def _core(outputs):
    return [(key, rows) for key, rows in list(outputs.items()) if key == "common" or key.startswith(("map:", "side:", "effects:"))]


def covered(root, outputs):
    """Whether every texture of the finished core steps has its copy, whoever encoded it."""
    return not any(_uncovered(root, rows) for _, rows in _core(outputs))


def repair(root, actual, prior):
    """Remove the copies a stopped install or a damaged file left unusable, before anything reads them: the game
    refuses a folder whose ktx2.json names a missing copy, and a copy no list names is in nobody's way but a
    core step's. Only files beside their PNGs go; the PNGs draw until the step encodes them again."""
    for key, rows in _core(actual):
        copies = products.texture_copies(rows)
        if not copies:
            continue
        lists = products.copy_lists(root, rows)
        listed = prior.get(key)
        recorded = {row[0]: row for row in (listed if isinstance(listed, list) else ())
                    if isinstance(row, list) and row and isinstance(row[0], str)}
        gone = set()
        for row in rows:
            folder, _, name = row[0].rpartition("/")
            if row[0] not in copies or name in products.listed_copies(lists.get(folder)):
                continue
            damaged = folder not in lists and f"{folder}/{ktx2.MANIFEST}" in copies
            if damaged or recorded.get(row[0]) != row:
                gone.add(row[0])
        # The list first: without it the game draws the PNGs whatever else is there.
        for rel in sorted(gone, key=lambda rel: not rel.endswith("/" + ktx2.MANIFEST)):
            unlink(root / rel)
        actual[key] = [row for row in rows if row[0] not in gone]


def write(root, outputs, jobs, guard, progress=lambda share: None):
    """Encode every folder still waiting and list its copies with the core step that wrote its PNGs. guard is the
    lock of the steps that install shared files. Returns whether there was an encoder."""
    waiting = {}
    for key, rows in _core(outputs):
        owned = products.copy_lists(root, rows)
        for folder, names in _uncovered(root, rows).items():
            waiting[folder] = (key, names | products.listed_copies(owned.get(folder)))
    if not waiting:
        return True
    work = products.new_workspace(root)
    ended = []
    try:
        for folder, (_, names) in waiting.items():
            (work / folder).mkdir(parents=True)
            for name in names:
                link_or_copy(root / folder / name, work / folder / name)

        def finished(path):
            folder = path.relative_to(work).as_posix()
            rows = [[f"{folder}/{p.name}", p.stat().st_size] for p in path.iterdir()
                    if p.name == ktx2.MANIFEST or p.suffix == ".ktx2"]
            rows.sort(key=lambda row: (PurePosixPath(row[0]).name == ktx2.MANIFEST, row[0]))
            key = waiting[folder][0]
            with guard:
                installed = products.publish_shared(root, work, rows)
                outputs[key] = sorted({row[0]: row for row in [*outputs[key], *installed]}.values())
            ended.append(folder)
            progress(len(ended) / len(waiting))

        return ktx2.encode([work / folder for folder in waiting], jobs=jobs, finished=finished,
                           log=lambda line: print(line, flush=True)) is not None
    finally:
        rmtree(work, ignore_errors=True)
