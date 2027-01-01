#!/usr/bin/env python3
"""What build/ci/quick.sh checks for a change, from the changed paths and the workspace's crates.

    git diff --name-only BASE | python3 build/ci/quick_select.py --strict "A B" --budgeted "C D"

Prints one line per item, the key first:
  all 0|1          the manifest, lock file, toolchain, Cargo configuration or a patched crate changed
  test CRATES      the crates whose tests run (cargo test -p ...)
  features LIST    features the test run needs (bfe-ui/game when either UI source tree changed)
  require ROW      a test program that must have run tests ("bfe-ui test menu_layout")
  extra ARGS       one more run-tests.py selection (the generator's tests in sim, for sim-gen)
  strict CRATES    the changed crates of the strict Clippy list
  clippy-budget CRATES   the budgeted crates a change can affect, or all of them
  determinism CRATES     the determinism budget's crates a change can affect, or all of them
  python 0|1       a Python file changed
  policy-tests 0|1 a file the policy's own tests read changed (build/, .github/ or a toolchain pin)

A crate's lint counts depend only on its own sources, the workspace crates it builds with and
inputs that make "all" true, so the budgets measure only the crates that build with a changed
crate; they measure every crate when the budget tools, budgets or lint settings change.
"""
import argparse
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import determinism  # noqa: E402

WHOLE_WORKSPACE = ("rust/Cargo.toml", "rust/Cargo.lock", "rust/rust-toolchain.toml", "rust-toolchain.toml",
                   "rust/.cargo/", ".cargo/", "rust/libudev-none/", "rust/wgpu-spirv/", "rust/wgpu-stencil/")
BUDGET_INPUTS = ("build/ci/budgets.py", "build/ci/lints.py", "build/ci/clippy_budget.py",
                 "build/ci/determinism.py", "build/ci/emit-mir.py", "build/ci/clippy-budget.json",
                 "build/ci/determinism-budget.json", "build/ci/determinism/", "build/ci/linux.sh",
                 "rust/clippy.toml", "rust/.clippy.toml")
# What the tests of the policy checks (build/ci/test_*.py) read: the CI scripts and the pins.
POLICY_TEST_INPUTS = ("build/", ".github/", "rust-toolchain.toml", "rust/rust-toolchain.toml")
UI_TREES = ("rust/bfe-ui/", "rust/bfe-client/ui/")
UI_FEATURE = "bfe-ui/game"
UI_REQUIRED = "bfe-ui test menu_layout"
# Crates without tests of their own, and where their tests are: package, library test filter.
GENERATOR_TESTS = {"sim-gen": ("sim", "gen_tests")}
DETERMINISM = list(determinism.WHOLE) + list(determinism.MODULES)


def starts(path, prefixes):
    return any(path == prefix or (prefix.endswith("/") and path.startswith(prefix)) for prefix in prefixes)


def workspace(metadata):
    """{name: (folder relative to the repository, {dependency name: kinds})} for the members."""
    members = set(metadata.get("workspace_members") or [p["id"] for p in metadata["packages"]])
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


def select(paths, crates, strict, budgeted):
    everything = any(starts(path, WHOLE_WORKSPACE) for path in paths)
    changed = set()
    for path in paths:
        for name, (folder, _) in crates.items():
            if path.startswith(folder + "/"):
                changed.add(name)
    ui = any(starts(path, UI_TREES) for path in paths)
    tests = set(crates) if everything else set(changed)
    if ui:
        tests.add("bfe-ui")
    extra = []
    for crate, (package, test_filter) in GENERATOR_TESTS.items():
        if crate in tests and not everything:
            tests.discard(crate)
            if package not in tests:
                extra = ["-p", package, "--lib", "--", test_filter]
    tools = everything or any(starts(path, BUDGET_INPUTS) for path in paths)
    clippy_owners = budgeted if tools else [c for c in budgeted if c in builds_with(crates, changed, dev=True)]
    lib_owners = DETERMINISM if tools else [c for c in DETERMINISM if c in builds_with(crates, changed, dev=False)]
    # Nothing to measure without a Rust change.
    if not changed and not tools:
        clippy_owners, lib_owners = [], []
    return {
        "all": ["1" if everything else "0"],
        "test": sorted(tests),
        "features": [UI_FEATURE] if ui else [],
        "require": [UI_REQUIRED] if ui else [],
        "extra": extra,
        "strict": sorted(c for c in changed if c in strict) if not everything else sorted(strict),
        "clippy-budget": sorted(clippy_owners),
        "determinism": sorted(lib_owners),
        "python": ["1" if any(path.endswith(".py") for path in paths) else "0"],
        "policy-tests": ["1" if any(path.startswith(POLICY_TEST_INPUTS) for path in paths) else "0"],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--strict", default="", help="the strict Clippy list, space separated")
    parser.add_argument("--budgeted", default="", help="the Clippy budget's crates, space separated")
    parser.add_argument("--metadata", type=Path, help="cargo metadata output (default: run cargo metadata)")
    options = parser.parse_args(argv)
    if options.metadata:
        metadata = json.loads(options.metadata.read_text(encoding="utf-8"))
    else:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--manifest-path", "rust/Cargo.toml", "--locked", "--no-deps",
             "--format-version", "1"], cwd=ROOT))
    paths = [line.strip() for line in sys.stdin if line.strip()]
    crates = workspace(metadata)
    strict = [c for c in options.strict.split() if c in crates]
    result = select(paths, crates, strict, options.budgeted.split())
    for key, values in result.items():
        print(key, *values)
    return 0


if __name__ == "__main__":
    sys.exit(main())
