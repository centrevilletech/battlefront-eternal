"""Determinism budget for the simulation and everything whose result reaches it.

docs/invariants.md rule 2: no platform transcendental, min, max, round or fused
multiply-add outside v8math; no iteration in hash order; no wall clock, operating
system randomness or thread count. Two measurements, both counted per package in
build/ci/determinism-budget.json, which can only shrink:

- Clippy with build/ci/determinism/clippy.toml (disallowed methods and types),
  forced on even where the source allows it, over the packages' libraries;
- the compiler's typed MIR, for functions that hold a HashMap or HashSet iterator
  by any route (for loops, adapters, into_iter().collect()), which Clippy misses,
  for the packages measured whole. In the presentation, client and server modules
  Clippy's for-loop lint stands in: MIR names functions without their module, and
  building the client a second time would cost CI several minutes.

Packages the simulation links are measured whole. In the presentation, client and
server packages only the modules named below are: the shared layouts the simulation
links, the Instant Action authority and the server's world and session. Iteration
that happens inside the standard library (Vec::from_iter(map), extend(map)) is not
seen by either measurement: review still has to catch it.
"""
import argparse
import json
from pathlib import Path
import re

import budgets
import lints

BUDGET = "build/ci/determinism-budget.json"
CONFIG = "build/ci/determinism"
WHOLE = ["sim", "content", "bfe-pose", "three", "jsrt", "v8math", "bfe-script", "bfe-wide",
         "bfe-family", "bfe-content-admission", "bfe-content-native"]
MODULES = {
    "bfe-presentation": ["network", "network_layout", "layout", "aim", "cameras::soldier",
                         "cameras::math", "ordnance"],
    "bfe-client-core": ["host", "local"],
    "bfe-server": ["world_worker", "game_session", "local_server"],
}
MIR = WHOLE
LINT_ARGS = ["-A", "warnings", "-A", "clippy::all", "--force-warn", "clippy::disallowed_methods",
             "--force-warn", "clippy::disallowed_types", "--force-warn", "clippy::iter_over_hash_type"]
NAMED = re.compile(r"use of a disallowed (?:method|type) `([^`]+)`")
HASH_RULE = "hash-order iteration (functions)"
LOOP_RULE = "for loop over a hash type"


def in_scope(modules, directory, file_name):
    """Whether a diagnostic's file belongs to the measured part of the package."""
    if not file_name.startswith(directory):
        return False
    if modules is None:
        return True
    rest = file_name[len(directory):]
    for module in modules:
        path = "src/" + module.replace("::", "/")
        if rest == path + ".rs" or rest.startswith(path + "/"):
            return True
    return False


def measure(manifest_dir=None, whole=WHOLE, modules=None, mir=None):
    manifest_dir = Path(manifest_dir or budgets.ROOT / "rust")
    modules = MODULES if modules is None else modules
    mir = MIR if mir is None else mir
    packages = list(whole) + list(modules)
    if not packages:
        return {}
    by_name = {p["name"]: p for p in lints.packages_by_id(manifest_dir).values()}
    directories = {name: Path(by_name[name]["manifest_path"]).parent.relative_to(manifest_dir).as_posix() + "/"
                   for name in packages}
    totals = {name: {} for name in packages}
    sites = lints.clippy(packages, LINT_ARGS, targets=("--lib",),
                         env={"CLIPPY_CONF_DIR": str((budgets.ROOT / CONFIG).resolve())},
                         manifest_dir=manifest_dir)
    for package, code, file_name, _, _, message in sorted(sites):
        named = NAMED.match(message)
        if code == "clippy::iter_over_hash_type" and package not in mir:
            rule = LOOP_RULE
        elif named:
            rule = named[1]
        else:
            continue
        if package not in totals or not in_scope(modules.get(package), directories[package], file_name):
            continue
        totals[package][rule] = totals[package].get(rule, 0) + 1
    # No package: cargo build would build the whole workspace.
    for package, found in (lints.hash_iteration(mir, manifest_dir) if mir else {}).items():
        if found:
            totals[package][HASH_RULE] = len(found)
    return totals


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--show", action="store_true", help="print the measured counts")
    parser.add_argument("--lower", action="store_true", help="write lower counts as the budget")
    parser.add_argument("--reset", action="store_true", help="write the measured counts (merging two budgeted trees)")
    parser.add_argument("--only", action="append", default=[],
                        help="measure only this package (repeat; with --base: build/ci/quick.sh)")
    args = parser.parse_args()
    known = set(WHOLE) | set(MODULES)
    if args.only and (args.show or args.lower or args.reset or set(args.only) - known):
        parser.error("--only takes packages of the budget, and only with --base")
    if args.only:
        totals = measure(whole=[p for p in WHOLE if p in args.only],
                         modules={p: m for p, m in MODULES.items() if p in args.only},
                         mir=[p for p in MIR if p in args.only])
    else:
        totals = measure()
    if args.show:
        print(json.dumps(totals, indent=2, sort_keys=True))
    elif args.lower or args.reset:
        budgets.lower(BUDGET, totals, allow_raise=args.reset)
    elif not args.base:
        parser.error("--base is required")
    else:
        budgets.check(BUDGET, totals, args.base, owners=set(args.only) or None)
