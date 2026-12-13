"""Check the Rust safety and integer budget for every workspace member."""
import argparse
import json
from pathlib import Path
import re
import subprocess
from budgets import ROOT, check, lower, members, paths
import gpu_bindings

BUDGET = "build/ci/source-budget.json"


def measure():
    crates = members()
    files = paths("*.rs")
    proc = subprocess.run(["cargo", "xtask", "source-counts"], cwd=ROOT / "rust", check=True,
                          input="".join(path + "\n" for path in files), text=True, stdout=subprocess.PIPE)
    counts = json.loads(proc.stdout)
    totals = {}
    for crate, package in crates.items():
        directory = Path(package["manifest_path"]).parent.relative_to(ROOT).as_posix() + "/"
        crate_files = {p[len(directory):]: c for p, c in counts.items() if p.startswith(directory)}
        gpu_bindings.check_files(crate, crate_files)
        totals[crate] = dict(unsafe=sum(n for n, _ in crate_files.values()),
                             wide=sum(n for _, n in crate_files.values()))
        # Integration tests compile as separate crates. Several install a counting
        # allocator; their legacy operations are still included in the package budget.
        if not any(n for p, (n, _) in crate_files.items() if p.startswith("src/")):
            for target in package["targets"]:
                entry = Path(target["src_path"])
                if entry.is_relative_to(ROOT / directory / "src"):
                    # Slint's generated vtables require an allow inside this library.
                    level = "deny" if entry == ROOT / "rust/bfe-ui/src/lib.rs" else "forbid"
                    if not re.search(rf"(?m)^#!\[{level}\(unsafe_code\)\]", entry.read_text()):
                        raise ValueError(f"{entry.relative_to(ROOT)} needs #![{level}(unsafe_code)]")
    return totals


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base")
    parser.add_argument("--show", action="store_true", help="print the measured counts")
    parser.add_argument("--lower", action="store_true",
                        help="after removing unsafe code or 64-bit integers: write the lower counts as the budget")
    parser.add_argument("--reset", action="store_true",
                        help="write the measured counts whatever they are (merging trees that each had a budget); "
                             "CI still rejects any growth against the pull request's base")
    args = parser.parse_args()
    totals = measure()
    if args.show:
        print(json.dumps(totals, indent=2, sort_keys=True))
    elif args.lower or args.reset:
        lower(BUDGET, totals, allow_raise=args.reset)
    elif not args.base:
        parser.error("--base is required")
    else:
        check(BUDGET, totals, args.base, initial=gpu_bindings.initial(args.base))
