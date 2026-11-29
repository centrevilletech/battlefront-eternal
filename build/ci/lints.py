"""Run Clippy or the compiler over workspace packages and return diagnostic sites."""
import json
import os
from pathlib import Path
import re
import subprocess

import budgets

# Hash-ordered iteration: a value of one of these types exists exactly where code
# walks a HashMap or HashSet, whether through a for loop, an adapter, collect or extend.
HASH_ITERATION = re.compile(
    r"std::collections::hash_(?:map|set)::(Iter|IterMut|IntoIter|Keys|Values|ValuesMut|IntoKeys|"
    r"IntoValues|Drain|ExtractIf|Union|Intersection|Difference|SymmetricDifference)<")
MIR_FUNCTION = re.compile(r"^(?:const |static |promoted\[\d+\] in )?fn (.+?)\(")


def packages_by_id(manifest_dir):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--locked", "--format-version=1"], cwd=manifest_dir))
    return {p["id"]: p for p in meta["packages"]}


def clippy(packages, lint_args, targets=("--all-targets",), env=None, manifest_dir=None):
    """Distinct (package, code, file, line, column, message) sites. Raises when the
    run fails: a lint the source denies, or code that does not compile."""
    manifest_dir = Path(manifest_dir or budgets.ROOT / "rust")
    command = ["cargo", "clippy", "--locked", "--no-deps", "--message-format=json", *targets]
    for package in packages:
        command += ["-p", package]
    command += ["--", *lint_args]
    proc = subprocess.run(command, cwd=manifest_dir, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, env=dict(os.environ, **(env or {})))
    names = {pid: p["name"] for pid, p in packages_by_id(manifest_dir).items()}
    sites, errors = set(), []
    for line in proc.stdout.splitlines():
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if record.get("reason") != "compiler-message":
            continue
        message = record["message"]
        if message["level"] == "error":
            errors.append(message.get("rendered") or message["message"])
        code = (message.get("code") or {}).get("code")
        spans = [s for s in message["spans"] if s["is_primary"]]
        if not code or not spans:
            continue
        span = spans[0]
        # A macro expansion points at the macro: report where it was invoked.
        while span.get("expansion") and span["expansion"].get("span"):
            span = span["expansion"]["span"]
        sites.add((names.get(record["package_id"], record["package_id"]), code, span["file_name"],
                   span["line_start"], span["column_start"], message["message"]))
    if proc.returncode != 0:
        raise RuntimeError("clippy failed:\n" + "\n".join(errors[:20] or proc.stderr.splitlines()[-30:]))
    return sites


def hash_iteration(packages, manifest_dir=None):
    """For each package, the library functions (closures folded into their function)
    that iterate a HashMap or HashSet, read from the compiler's typed MIR. One dev
    build through a workspace wrapper writes the MIR beside each library. Cargo gives
    workspace packages built through a wrapper their own file names and reuses every
    other package's build, so this never invalidates the ordinary build or the reverse."""
    manifest_dir = Path(manifest_dir or budgets.ROOT / "rust")
    env = dict(os.environ, RUSTC_WORKSPACE_WRAPPER=str(Path(__file__).resolve().parent / "emit-mir.py"))
    command = ["cargo", "build", "--locked", "--quiet", "--lib", "--message-format=json"]
    for package in packages:
        command += ["-p", package]
    proc = subprocess.run(command, cwd=manifest_dir, env=env, stdout=subprocess.PIPE, text=True, check=True)
    names = {pid: p["name"] for pid, p in packages_by_id(manifest_dir).items()}
    found = {package: set() for package in packages}
    for line in proc.stdout.splitlines():
        try:
            record = json.loads(line)
        except ValueError:
            continue
        package = names.get(record.get("package_id"))
        if record.get("reason") != "compiler-artifact" or package not in found:
            continue
        if "lib" not in record["target"]["kind"] and "rlib" not in record["target"]["kind"]:
            continue
        # rustc writes <crate>-<hash>.mir beside the hashed library in deps/.
        output = next(Path(f) for f in record["filenames"]
                      if Path(f).parent.name == "deps" and Path(f).name.startswith("lib"))
        mir = output.with_name(output.name[len("lib"):].rsplit(".", 1)[0] + ".mir")
        function = None
        with mir.open(encoding="utf-8", errors="replace") as text:
            for row in text:
                header = MIR_FUNCTION.match(row)
                if header:
                    function = re.sub(r"::\{closure#\d+\}", "", header[1])
                elif function and HASH_ITERATION.search(row):
                    found[package].add(function)
    return found
