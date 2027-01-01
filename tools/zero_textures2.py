"""The 2005 preparation's `textures` step: KTX2 copies of the core steps' textures, made once the game plays.

The core steps write PNGs alone (BFE_TEXTURES_LATER) and the game loads those until this step ends. The copies
stay products of the step that wrote their PNGs: a finished folder's rows join that step's list in the receipt,
as in a library whose core steps encoded their own, so earlier builds read the library too. An unlisted copy
beside its PNG never makes a core step run again (zero_outputs2.texture_copies; texture_copy in
rust/bfe-desktop/src/swbf2_tree/texture_copies.rs), so a run stopped here leaves a library that plays.

Each folder is encoded in a working folder on links to its PNGs and then installed, its ktx2.json last: a game
playing from the library meanwhile sees a folder's copies only once all of them are there.
"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import PurePosixPath
import time

import ktx2
import zero_outputs2 as products
from zero_retry import rmtree, unlink
from zero_stream_cache import link_or_copy, supports_links

STEP = "textures"
# Seconds between two saves of the receipt while folders end: it is large, and a stop loses only the rows.
SAVE_EVERY = 10
# Links made at once: more of them only wait for each other in the file system.
LINKERS = 4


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


def _uncovered(rows, lists):
    """The folders with a PNG that is neither encoded nor left as a PNG for a reason its bytes give."""
    waiting = {}
    for folder, names in _folders(rows).items():
        record = lists.get(folder, {"files": {}, "skipped": {}})
        settled = {name for name, why in record["skipped"].items() if not why.startswith("encode failed")}
        if not names <= record["files"].keys() | settled:
            waiting[folder] = names
    return waiting


def _core(outputs):
    return [(key, rows) for key, rows in list(outputs.items()) if key == "common" or key.startswith(("map:", "side:", "effects:"))]


def covered(root, outputs):
    """Whether every texture of the finished core steps has its copy, whoever encoded it."""
    return not any(_uncovered(rows, products.copy_lists(root, rows)) for _, rows in _core(outputs))


def examine(root, actual, prior):
    """The copies nothing shows to be the encoder's work, by core step: a list that is not of its folder as it is
    now, or a copy no good list names. The receipt never lists one. Such a list leaves actual too: put_aside
    moves it once the saved receipt no longer names it. Such a copy stays, for the game reads only what a list
    names: a step that needs its place keeps it in a backup."""
    loose = {}
    for key, rows in _core(actual):
        copies = products.texture_copies(rows)
        if not copies:
            continue
        listed = prior.get(key)
        recorded = {row[0]: row for row in (listed if isinstance(listed, list) else ())
                    if isinstance(row, list) and row and isinstance(row[0], str)}
        lists = products.unproven_lists(root, rows, recorded)
        actual[key] = [row for row in rows if row[0] not in lists]
        good = {f"{folder}/{name}" for folder, record in products.copy_lists(root, actual[key]).items()
                for name in products.listed_copies(record)}
        loose[key] = copies - good
    return loose


def put_aside(root, loose):
    """Move the lists that are no good to a backup: earlier builds refuse to load the textures of such a folder."""
    for key, copies in loose.items():
        products.keep_aside(root, key, [rel for rel in sorted(copies) if rel.endswith("/" + ktx2.MANIFEST)])


def write(root, outputs, jobs, guard, save, progress=lambda share: None):
    """Encode every folder still waiting and list its copies with the core step that wrote its PNGs. guard is the
    lock of the steps that install shared files, save writes the receipt with outputs as they are. Returns
    whether there was an encoder."""
    waiting, earlier = {}, {}
    for key, rows in _core(outputs):
        lists = products.copy_lists(root, rows)
        for folder, names in _uncovered(rows, lists).items():
            waiting[folder] = (key, names)
            earlier[folder] = products.listed_copies(lists.get(folder))
    if not waiting:
        return True
    work = products.new_workspace(root)
    withdrawn = {}
    ended = []
    saved = time.monotonic()
    try:
        files = []
        sources = None if supports_links(work) else {}
        for folder, (_, names) in waiting.items():
            (work / folder).mkdir(parents=True)
            if sources is not None:
                # Only the outputs need staging. Avoid a second copy of the library's PNGs.
                sources[work / folder] = [root / folder / name for name in names]
                names = set()
            files += [f"{folder}/{name}" for name in sorted(names | earlier[folder])]
        # A link takes milliseconds on Windows, and a library has thousands.
        with ThreadPoolExecutor(max(1, min(jobs, LINKERS))) as pool:
            for _ in pool.map(lambda rel: link_or_copy(root / rel, work / rel), files):
                pass

        def finished(path):
            nonlocal saved
            folder = path.relative_to(work).as_posix()
            rows = [[f"{folder}/{p.name}", p.stat().st_size] for p in path.iterdir()
                    if p.name == ktx2.MANIFEST or p.suffix == ".ktx2"]
            rows.sort(key=lambda row: (PurePosixPath(row[0]).name == ktx2.MANIFEST, row[0]))
            key = waiting[folder][0]
            with guard:
                withdrawn.pop(folder, None)
                # The encoder's own copies that changed go with no backup, their list first.
                for name in sorted(earlier[folder], key=lambda name: name != ktx2.MANIFEST):
                    if name == ktx2.MANIFEST or not products.same_bytes(path / name, root / folder / name):
                        unlink(root / folder / name)
                installed = products.publish_shared(root, work, rows)
                outputs[key] = sorted({row[0]: row for row in [*outputs[key], *installed]}.values())
                if time.monotonic() - saved > SAVE_EVERY:
                    save()
                    saved = time.monotonic()
            ended.append(folder)
            progress(len(ended) / len(waiting))

        # A receipt that lists a copy at a size it no longer has is not of a finished library: the rows of a folder
        # that is encoded again leave the saved receipt before its files change. Without rows its PNGs draw.
        with guard:
            for folder, names in earlier.items():
                key = waiting[folder][0]
                paths = {f"{folder}/{name}" for name in names}
                rows = [row for row in outputs[key] if row[0] in paths]
                if rows:
                    withdrawn[folder] = rows
                    outputs[key] = [row for row in outputs[key] if row[0] not in paths]
            if withdrawn:
                save()
        return ktx2.encode([work / folder for folder in waiting], jobs=jobs, finished=finished, sources=sources,
                           log=lambda line: print(line, flush=True)) is not None
    finally:
        # A folder this run did not come to is as it was.
        with guard:
            for folder, rows in withdrawn.items():
                key = waiting[folder][0]
                outputs[key] = sorted([*outputs[key], *rows])
        rmtree(work, ignore_errors=True)
