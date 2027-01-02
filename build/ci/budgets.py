"""Exact, per-owner CI budgets. Removing an occurrence retires its allowance."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]

# Packages split out of another one. In the change that adds such a package, its
# counts are added to the package it came from before comparing with the base, so
# moving code keeps the same total allowance and no more.
SPLITS = {
    "bfe-client-core": "bfe-client",
    "bfe-content-admission": "bfe-content-native",
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def previous(path, base):
    # Tell a policy that is new in this change from a missing base commit.
    if not git("ls-tree", base, "--", path):
        return None
    return git("show", f"{base}:{path}")


def increases(old, new):
    for owner, rules in new.items():
        for rule, count in rules.items():
            before = old.get(owner, {}).get(rule, 0)
            if count > before:
                yield f"{owner}: {rule} {before} -> {count}"


def joined(current, before):
    """The current counts, with each package split out since the base added to its origin."""
    result = {owner: dict(rules) for owner, rules in current.items()}
    for part, origin in SPLITS.items():
        if part in result and part not in before and origin in before:
            moved = result.pop(part)
            into = result.setdefault(origin, {})
            for rule, count in moved.items():
                into[rule] = into.get(rule, 0) + count
    return result


def check(path, actual, base, *, initial=None, owners=None):
    """The budget must equal the measured counts: all of them, or with owners (the packages a
    change can affect, as build/ci/quick.sh measures) the budget's entries for those alone."""
    current = json.loads((ROOT / path).read_bytes())
    if owners is not None:
        current = {owner: rules for owner, rules in current.items() if owner in owners}
        actual = {owner: rules for owner, rules in actual.items() if owner in owners}
    if current != actual:
        for label, left, right in (("over budget", current, actual), ("retire allowance", actual, current)):
            for change in increases(left, right):
                print(f"{label}: {change}")
        raise ValueError(f"{path} must match the current counts (including workspace members)")
    prior = previous(path, base)
    if prior is not None:
        current = json.loads((ROOT / path).read_bytes())
        before = json.loads(prior)
        for owner, counts in (initial or {}).items():
            before.setdefault(owner, counts)
        raised = list(increases(before, joined(current, before)))
        if raised:
            raise ValueError(f"{path} grew since {base}:\n" + "\n".join(raised))


def lower(path, actual, allow_raise=False):
    """Write the measured counts as the new budget. Only ever lowers: a count above
    its budget is a regression to fix, not a budget to raise. `allow_raise` is for
    merging two trees that each kept a budget; CI still compares with its base."""
    current = json.loads((ROOT / path).read_bytes())
    raised = list(increases(current, actual))
    if raised and not allow_raise:
        raise ValueError("counts above the budget, nothing written:\n" + "\n".join(raised))
    (ROOT / path).write_text(json.dumps(actual, indent=2, sort_keys=True) + "\n")
    for owner, rules in current.items():
        for rule, before in rules.items():
            after = actual.get(owner, {}).get(rule, 0)
            if after != before:
                print(f"{owner}: {rule} {before} -> {after}")


def members():
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--locked", "--format-version=1"], cwd=ROOT / "rust"
    ))
    return {p["name"]: p for p in meta["packages"] if p["id"] in meta["workspace_members"]}


def paths(*patterns):
    names = git("ls-files", "-z", "--", *patterns)
    return [name.decode() for name in names.split(b"\0") if name]
