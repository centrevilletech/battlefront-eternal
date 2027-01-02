"""Clippy budget for the packages outside the strict list in build/ci/linux.sh.

Every lint site Clippy and the compiler report for these packages (all targets,
including tests) is counted per package and lint in build/ci/clippy-budget.json,
which can only shrink. Clippy's deny-by-default lints are lowered to warnings on
the command line so that existing findings are counted instead of stopping the
run; a lint the source itself denies still fails it. A package that reaches zero
belongs in the strict list, where any warning fails the build.
"""
import argparse
import json

import budgets
import lints

BUDGET = "build/ci/clippy-budget.json"
LINT_ARGS = ["-W", "clippy::correctness"]


def measure(packages, manifest_dir=None):
    totals = {name: {} for name in packages}
    for package, code, *_ in lints.clippy(packages, LINT_ARGS, manifest_dir=manifest_dir):
        if package in totals:
            totals[package][code] = totals[package].get(code, 0) + 1
    return totals


def check_strict(totals, strict, members, budgeted=None):
    """No measured package is clean, and every member is strict or budgeted (by default: measured), once."""
    clean = sorted(name for name, rules in totals.items() if not any(rules.values()))
    if clean:
        raise ValueError("no findings left: move to the strict clippy list in build/ci/linux.sh: " + " ".join(clean))
    budgeted = set(totals if budgeted is None else budgeted)
    both = sorted(set(strict) & budgeted)
    missing = sorted(set(members) - set(strict) - budgeted)
    if both or missing:
        raise ValueError(f"every workspace member is strict or budgeted, once: both {both}, neither {missing}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--show", action="store_true", help="print the measured counts")
    parser.add_argument("--lower", action="store_true", help="write lower counts as the budget")
    parser.add_argument("--reset", action="store_true", help="write the measured counts (merging two budgeted trees)")
    parser.add_argument("--strict", default="", help="the strict list, space separated (membership check)")
    parser.add_argument("--only", action="append", default=[],
                        help="measure only this package (repeat; with --base: build/ci/quick.sh)")
    parser.add_argument("packages", nargs="+")
    args = parser.parse_args()
    if args.only and (args.show or args.lower or args.reset or set(args.only) - set(args.packages)):
        parser.error("--only takes packages of the budget, and only with --base")
    totals = measure(args.only or args.packages)
    if args.show:
        print(json.dumps(totals, indent=2, sort_keys=True))
    elif args.lower or args.reset:
        budgets.lower(BUDGET, totals, allow_raise=args.reset)
    elif not args.base:
        parser.error("--base is required")
    else:
        budgets.check(BUDGET, totals, args.base, owners=set(args.only) or None)
        check_strict(totals, args.strict.split(), budgets.members(), budgeted=args.packages)
