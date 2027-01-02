#!/usr/bin/env python3
"""What build/ci/quick.sh checks for a change, from the changed paths and the workspace's crates.

    git diff --name-only -z BASE | python3 build/ci/quick_select.py --null --strict "A B" --budgeted "C D"

Every changed file is one of these:
  - in a crate's folder: that crate is tested, and the crates INPUTS names for it
  - a file INPUTS names outside every crate (docs/MODS.md, tools/content-version.json): its readers
  - read by no crate (NO_CRATE: the CI scripts, the documents, the Python tests): no crate
  - anything else, the workspace's manifests and configuration included: unknown, so every crate is
    tested, and the check says which file made it so
A change to the user interface or a language catalogue tests the layout tests and the client's
translation test too, and both must have run.

Prints one line per item, the key first:
  all 0|1          every crate is tested
  whole PATH       the first file that made it so
  test CRATES      the crates whose tests run (cargo test -p ...)
  features LIST    features the test run needs (bfe-ui/game when bfe-ui is tested)
  require NAMES    tests that must have run: generator, layout, translation
  translation 0|1  run the client's translation test on its own (bfe-client is not tested)
  strict CRATES    the changed crates of the strict Clippy list
  clippy-budget CRATES   the budgeted crates to measure: the edited ones, or with --all-budgets
                         every one a change can affect
  determinism CRATES     the same for the determinism budget
  clippy-budget-ci CRATES, determinism-ci CRATES
                         the affected crates left to CI
  python 0|1       a Python file changed
  policy-tests 0|1 a file the policy's own tests read changed (build/, .github/ or a toolchain pin)

A crate's lint counts depend only on its own sources, the workspace crates it builds with and
inputs that make "all" true, so the budgets measure only the crates that build with a changed
crate; they measure every crate when the budget tools, budgets or lint settings change. The quick
check measures only the edited crates unless asked for all (a budgeted crate takes minutes to
build for the count), and names the ones it leaves to CI, which measures all of them.
"""
import argparse
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import determinism  # noqa: E402

# A key is a file, a folder ("dir/") or the start of a name ("catalogue-*").
def matches(path, key):
    return path == key or (key.endswith(("/", "*")) and path.startswith(key.rstrip("*")))


# Outside the crates and read by none of them (the Python tests, the CI scripts, the documents).
# The Markdown documents at the top and under docs/, and the Python tests at the top of tests/, too.
NO_CRATE = (".github/", "build/", ".gitattributes", ".gitignore", "LICENSE", "recomplauncher.json", "licenses/", "tests/helpers/", "tests/fixtures/camera-motions/",
            "rust/rustfmt.toml", "rust/.gitignore")
# The client's tests that every text the menus and battles show is in each complete catalogue
# (rust/bfe-client/src/app/text_language/coverage.rs): the files marked TRANSLATION are what they read.
TRANSLATION = "translation"
# The layout tests of the game overlay need bfe-ui's game feature.
UI_FEATURE = "bfe-ui/game"
# What a crate reads from outside its own folder: include_str!, include_bytes!, build scripts, and
# tests that open a file. build/ci/test_quick_inputs.py scans the sources and fails on a missing one.
CATALOGUES = "rust/bfe-client/src/app/catalogue-*"
INPUTS = {
    "build/native/assets/icon-256.png": ["bfe-client"],
    "build/native/whats-new.txt": ["bfe-desktop"],
    "docs/MODS.md": ["bfe-desktop"],
    "docs/parity.md": ["bfe-parity"],
    "rust/audio/src/commands.rs": ["audio-control"],
    "rust/bfe-battle-ui/src/battle2/end.rs": ["bfe-client"],
    "rust/bfe-battle-ui/src/battle2/playing.rs": ["bfe-client"],
    "rust/bfe-battle-ui/src/scoreboard/stats.rs": ["bfe-client"],
    "rust/bfe-client-core/src/": [TRANSLATION],
    "rust/bfe-client-core/src/local/mission_view.rs": ["bfe-client"],
    "rust/bfe-client-core/src/local/tape.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/chat.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/client.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/hud.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/info.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/lobby_client.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/match2005.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/post_names_2005.tsv": ["bfe-client"],
    "rust/bfe-client-core/src/online/receiver.rs": ["bfe-client"],
    "rust/bfe-client-core/src/online/sitout.rs": ["bfe-client"],
    "rust/bfe-client-core/src/spawn_answer.rs": ["bfe-client"],
    "rust/bfe-client/assets/fonts/": ["bfe-text", "bfe-render"],
    CATALOGUES: ["bfe-client-core", "bfe-render", "bfe-text", "bfe-ui", TRANSLATION],
    "rust/bfe-client/src/app/text_language": ["bfe-ui"],
    "rust/bfe-client/ui/": ["bfe-ui", TRANSLATION],
    "rust/bfe-content-admission/tests/common/mission.rs": ["bfe-server", "bfe-shell"],
    "rust/bfe-desktop/src/": [TRANSLATION],
    "rust/bfe-family/tests/fixtures/corpus_2004_client_golden.json": ["bfe-client"],
    "rust/bfe-family/tests/fixtures/corpus_2004_server_golden.json": ["bfe-server"],
    "rust/bfe-family/tests/fixtures/player_settings_2004_golden.json": ["bfe-client"],
    "rust/bfe-interface/src/": [TRANSLATION],
    "rust/bfe-online/src/": [TRANSLATION],
    "rust/bfe-render/shaders/actors/manifest.json": ["bfe-client-core"],
    "rust/bfe-render/src/actor-selectors.json": ["bfe-client-core"],
    "rust/bfe-render/src/hud_model/panels.rs": [TRANSLATION],
    "rust/bfe-script/tests/lua/": ["sim"],
    "rust/bfe-server/src/game_session.rs": [TRANSLATION],
    "rust/bfe-server/src/local_server.rs": [TRANSLATION],
    "rust/bfe-server/src/main.rs": [TRANSLATION],
    "rust/bfe-server/src/udp_server.rs": [TRANSLATION],
    "rust/bfe-server/tests/common/mod.rs": ["bfe-client", "bfe-client-core"],
    "rust/bfe-shell/src/loading2/prepared.rs": ["bfe-client"],
    "rust/bfe-shell/src/screens/": [TRANSLATION],
    "rust/bfe-storage/src/replay.rs": [TRANSLATION],
    "rust/bfe-text/": ["bfe-ui", TRANSLATION],
    "rust/bfe-transport/src/endpoint.rs": [TRANSLATION],
    "rust/bfe-ui/": [TRANSLATION],
    "rust/bfe-ui-test-support/": ["bfe-ui"],
    "rust/bfe-ui/ui/components/map-vote.slint": ["bfe-client"],
    "rust/bfe-ui/ui/screens/battle-stats.slint": ["bfe-client"],
    "rust/bfe-ui/ui/screens/battle.slint": ["bfe-client"],
    "rust/bfe-ui/ui/screens/map-backdrop.slint": ["bfe-client"],
    "rust/bfe-ui/ui/theme.slint": ["bfe-client"],
    "rust/sim/schema/": ["sim-gen"],
    "rust/sim/schema-test/": ["sim-gen"],
    "rust/sim/src/gen/": ["sim-gen"],
    "rust/sim/src/gen_test/": ["sim-gen"],
    "rust/sim/src/parity.rs": ["bfe-parity"],
    "rust/sim/src/wire/revisions.rs": [TRANSLATION],
    "tests/fixtures/audio-codecs/": ["audio-decode", "bfe-client-core", "content"],
    "tests/fixtures/audio/": ["audio"],
    "tests/fixtures/mission-scripts/": ["bfe-client-core", "bfe-content-admission", "bfe-server"],
    "tests/fixtures/presentation.json": ["bfe-client-core", "bfe-presentation"],
    "tests/fixtures/renderer-textures/": ["basis-transcode", "bfe-client-core", "bfe-content-native",
                                          "bfe-desktop"],
    "tests/fixtures/video/": ["bfe-client", "bfe-shell", "bfe-video"],
    "tools/": ["bfe-desktop"],
    "tools/content-version.json": ["bfe-client", "bfe-client-core", "bfe-desktop", "bfe-server", "bfe-shell",
                                   "content"],
    "tools/swbf2-held-missions.txt": ["bfe-family"],
    "tools/swbf2-property-names.txt": ["content"],
    "tools/system-files.txt": ["bfe-desktop"],
    "tools/world-hash-matrix.txt": ["sim"],
}
# Paths the scan finds that no test reads, and why.
NOT_INPUTS = {
    ("rust/audio*", "bfe-client-core"): "a prepared library's audio/ folder, not the crate",
    ("rust/audio*", "bfe-desktop"): "a prepared library's audio/ folder, not the crate",
    ("rust/audio*", "content"): "a prepared library's audio/ folder, not the crate",
    ("rust/audio/", "bfe-desktop"): "a prepared library's audio/ folder, not the crate",
    ("rust/audio/", "content"): "a prepared library's audio/ folder, not the crate",
    ("rust/content/", "bfe-desktop"): "a spelling of a temporary folder in a test",
    ("rust/bfe-client/src/app/", "bfe-render"): "the build script reads only the catalogues there",
    ("rust/bfe-render/shaders/", "bfe-client"): "the renderer smoke program reads them, no test does",
    ("rust/sim/src/", "bfe-parity"): "the parity page's generator, run by hand with the game files",
    ("tools/prepare.py", "bfe-client-core"): "the preparation tool of an installed copy",
    ("tools/prepare.py", "bfe-server"): "a test's stand-in in a temporary folder",
}
# cargo xtask check, which the quick check always runs, reads and checks the files it generates.
ALWAYS_CHECKED = {"xtask"}
WHOLE_WORKSPACE = ("rust/Cargo.toml", "rust/Cargo.lock", "rust/rust-toolchain.toml", "rust-toolchain.toml",
                   "rust/.cargo/", ".cargo/", "rust/libudev-none/", "rust/wgpu-spirv/", "rust/wgpu-stencil/")
BUDGET_INPUTS = ("build/ci/budgets.py", "build/ci/lints.py", "build/ci/clippy_budget.py",
                 "build/ci/determinism.py", "build/ci/emit-mir.py", "build/ci/clippy-budget.json",
                 "build/ci/determinism-budget.json", "build/ci/determinism/", "build/ci/linux.sh",
                 "rust/clippy.toml", "rust/.clippy.toml")
# What the tests of the policy checks (build/ci/test_*.py) read: the CI scripts and the pins.
POLICY_TEST_INPUTS = ("build/", ".github/", "rust-toolchain.toml", "rust/rust-toolchain.toml")
DETERMINISM = list(determinism.WHOLE) + list(determinism.MODULES)


def starts(path, prefixes):
    return any(path == prefix or (prefix.endswith("/") and path.startswith(prefix)) for prefix in prefixes)


def workspace(metadata):
    """{name: (folder relative to the repository, {dependency name: kinds})} for the members."""
    members = set(metadata.get("workspace_members") or [])
    if not members or members != {p["id"] for p in metadata["packages"]}:
        raise ValueError("cargo metadata has no workspace members, or packages that are not members")
    folders, crates = {}, {}
    for package in metadata["packages"]:
        if package["id"] not in members:
            continue
        folder = Path(package["manifest_path"]).resolve().parent
        folders[folder] = package["name"]
        crates[package["name"]] = [folder, package.get("dependencies", [])]
    result = {}
    for name, (folder, dependencies) in crates.items():
        uses = {}
        for dependency in dependencies:
            path = dependency.get("path")
            target = folders.get(Path(path).resolve()) if path else None
            if target and target != name:
                uses.setdefault(target, set()).add(dependency.get("kind") or "normal")
        result[name] = (folder.relative_to(ROOT).as_posix(), uses)
    return result


def builds_with(crates, changed, dev):
    """The crates that compile any changed crate: through normal and build dependencies, and for
    dev (all targets, the tests included) through a direct dev dependency on such a crate too."""
    linked = set(changed)
    grew = True
    while grew:
        grew = False
        for name, (_, uses) in crates.items():
            if name not in linked and any(kinds - {"dev"} and used in linked for used, kinds in uses.items()):
                linked.add(name)
                grew = True
    if not dev:
        return linked
    return linked | {name for name, (_, uses) in crates.items() if any(used in linked for used in uses)}


def owners(path, crates):
    """(the crate whose folder holds the path, the crates that read it, translation) for a changed
    path, or None when it is unknown."""
    own, found, translation, known = set(), set(), False, False
    for key, readers in INPUTS.items():
        if matches(path, key):
            known = True
            found |= {r for r in readers if r in crates}
            translation |= TRANSLATION in readers
    for name, (folder, _) in crates.items():
        if path.startswith(folder + "/"):
            known = True
            own.add(name)
            # A crate's manifest decides what it builds with: test them all.
            if path == folder + "/Cargo.toml":
                return None
    if not known and not any(matches(path, key) for key in NO_CRATE):
        top, _, rest = path.partition("/")
        # The documents at the top and under docs/, and the Python and JavaScript tests at the top of
        # tests/: no crate reads them. Any other file is unknown.
        document = path.endswith(".md") and (not rest or top == "docs")
        script = top == "tests" and "/" not in rest and rest.endswith((".py", ".mjs"))
        if not (document or script):
            return None
    return own, found, translation


def shown(path):
    """A path on one line, whatever bytes it holds."""
    text = path.encode("utf-8", "surrogateescape").decode("utf-8", "backslashreplace")
    return json.dumps(text, ensure_ascii=False)


def select(paths, crates, strict, budgeted, all_budgets=False):
    whole = next((p for p in paths if starts(p, WHOLE_WORKSPACE)), None)
    # changed: the crates whose sources changed, for Clippy and the budgets; readers: the crates
    # whose tests read a changed file from outside their folder.
    changed, readers, translation = set(), set(), False
    for path in paths:
        owned = None if starts(path, WHOLE_WORKSPACE) else owners(path, crates)
        if owned is None:
            whole = whole or path
            continue
        changed |= owned[0]
        readers |= owned[1]
        translation |= owned[2]
    everything = whole is not None
    tests = set(crates) if everything else changed | readers
    # The generator has no tests of its own: they are in sim's library, under gen_tests::. It is
    # not named to cargo beside sim, which then builds sim's test programs twice over (and
    # run-tests.py rightly refuses programs its build did not report).
    generator = "sim-gen" in tests
    if generator:
        tests.discard("sim-gen")
        tests.add("sim")
    ui = "bfe-ui" in tests
    # A change the translation test reads runs it: with the client's tests, or on its own.
    require = ((["generator"] if generator else []) + (["layout"] if ui else [])
               + (["translation"] if translation or "bfe-client" in tests else []))
    budget_edit = any(starts(path, BUDGET_INPUTS) for path in paths)
    tools = everything or budget_edit
    clippy_owners = budgeted if tools else [c for c in budgeted if c in builds_with(crates, changed, dev=True)]
    lib_owners = DETERMINISM if tools else [c for c in DETERMINISM if c in builds_with(crates, changed, dev=False)]
    # Nothing to measure without a Rust change.
    if not changed and not tools:
        clippy_owners, lib_owners = [], []
    # By default only the edited crates, unless the budgets themselves changed: CI measures the rest.
    measured = set(clippy_owners + lib_owners) if all_budgets or budget_edit else changed
    return {
        "all": ["1" if everything else "0"],
        "whole": [shown(whole)] if everything else [],
        "test": sorted(tests),
        "features": [UI_FEATURE] if ui and not everything else [],
        "require": require,
        "translation": ["1" if translation and "bfe-client" not in tests else "0"],
        "strict": sorted(c for c in changed if c in strict) if not everything else sorted(strict),
        "clippy-budget": sorted(c for c in clippy_owners if c in measured),
        "determinism": sorted(c for c in lib_owners if c in measured),
        "clippy-budget-ci": sorted(c for c in clippy_owners if c not in measured),
        "determinism-ci": sorted(c for c in lib_owners if c not in measured),
        "python": ["1" if any(path.endswith(".py") for path in paths) else "0"],
        "policy-tests": ["1" if any(path.startswith(POLICY_TEST_INPUTS) for path in paths) else "0"],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--strict", default="", help="the strict Clippy list, space separated")
    parser.add_argument("--budgeted", default="", help="the Clippy budget's crates, space separated")
    parser.add_argument("--metadata", type=Path, help="cargo metadata output (default: run cargo metadata)")
    parser.add_argument("--null", action="store_true", help="read NUL-separated Git paths")
    parser.add_argument("--all-budgets", action="store_true",
                        help="measure every budgeted crate a change can affect, not only the edited ones")
    options = parser.parse_args(argv)
    if options.null:
        paths = [p.decode("utf-8", errors="surrogateescape") for p in sys.stdin.buffer.read().split(b"\0") if p]
        if not paths:
            print("unchanged")
            return 0
    else:
        paths = [line.rstrip("\r\n") for line in sys.stdin if line.rstrip("\r\n")]
    if options.metadata:
        metadata = json.loads(options.metadata.read_text(encoding="utf-8"))
    else:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--manifest-path", "rust/Cargo.toml", "--locked", "--no-deps",
             "--format-version", "1"], cwd=ROOT))
    try:
        crates = workspace(metadata)
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    # An edited Rust file that names a file outside its crate which INPUTS does not list: the
    # selection would miss what the change reads.
    if any(p.endswith(".rs") for p in paths):
        import test_quick_inputs as inputs
        unlisted = sorted((p, r) for p, r in inputs.reads(paths) if not inputs.covered(p, r))
        for path, reader in unlisted:
            print(f"error: {reader} reads {shown(path)}, which INPUTS in build/ci/quick_select.py does not"
                  " list: add it, so that a change of it tests its reader", file=sys.stderr)
        if unlisted:
            return 1
    strict = [c for c in options.strict.split() if c in crates]
    result = select(paths, crates, strict, options.budgeted.split(), options.all_budgets)
    for key, values in result.items():
        print(key, *values)
    return 0


if __name__ == "__main__":
    sys.exit(main())
