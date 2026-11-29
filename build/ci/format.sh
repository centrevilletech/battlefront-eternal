#!/usr/bin/env bash
# Prepare the one mechanical formatting commit (not applied by CI):
#   bash build/ci/format.sh
# On a clean checkout it formats every Rust file with rust/rustfmt.toml, puts the
# generated files back to their generators' output and marks their modules
# #[rustfmt::skip], then proves nothing but layout changed: the same tokens in every
# file (cargo xtask same-tokens) and generated files that still match their
# generators (cargo xtask check). It leaves the result uncommitted. After committing
# it: add the commit's hash to .git-blame-ignore-revs, and set BFE_CI_STRICT_FMT=1 in
# build/ci/linux.sh in the same pull request.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
if [[ -n "$(git status --porcelain)" ]]; then
  echo "error: run on a clean checkout" >&2
  exit 1
fi

echo "==> rustfmt"
(cd rust && cargo fmt --all)

echo "==> Generated files back to their generators' output"
git diff --name-only -- '*.rs' > "${TMPDIR:-/tmp}/bfe-formatted.txt"
(cd rust && cargo xtask build >/dev/null)
generated=()
while IFS= read -r path; do
  if git diff --quiet -- "${path}"; then
    generated+=("${path}")
  fi
done < "${TMPDIR:-/tmp}/bfe-formatted.txt"
rm -f "${TMPDIR:-/tmp}/bfe-formatted.txt"
echo "${#generated[@]} generated files kept as generated"

# rustfmt follows `mod` declarations, so the skip goes on each generated module's
# declaration in its parent (an outer attribute: stable Rust).
python3 - "${generated[@]}" <<'PY'
import re, sys
from pathlib import Path
DECLARATION = re.compile(r'^([ \t]*)(?:#\[path\s*=\s*"([^"]+)"\]\s*\n[ \t]*)?(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;', re.M)

def declares(parent, match, target):
    if match[2]:
        return (parent.parent / match[2]).resolve() == target
    if parent.name in ("mod.rs", "lib.rs", "main.rs"):
        folder = parent.parent
    else:
        folder = parent.with_suffix("")
    return target in ((folder / f"{match[3]}.rs").resolve(), (folder / match[3] / "mod.rs").resolve())

generated = {Path(name).resolve() for name in sys.argv[1:]}
for name in sys.argv[1:]:
    target = Path(name).resolve()
    candidates = sorted(target.parent.glob("*.rs")) + sorted(target.parent.parent.glob("*.rs"))
    for parent in candidates:
        text = parent.read_text()
        match = next((m for m in DECLARATION.finditer(text) if declares(parent, m, target)), None)
        if match:
            # Inside a generated (skipped) module rustfmt skips the children too.
            if parent.resolve() not in generated and not text[:match.start()].rstrip().endswith("#[rustfmt::skip]"):
                parent.write_text(text[:match.start()] + f"{match[1]}#[rustfmt::skip]\n" + text[match.start():])
            break
    else:
        sys.exit(f"no module declaration found for generated file {name}")
PY
(cd rust && cargo fmt --all)

echo "==> Same tokens in every changed file"
git diff --name-only -- '*.rs' | (cd rust && cargo xtask same-tokens)

echo "==> Generated files match their generators"
(cd rust && cargo xtask check)
(cd rust && cargo fmt --all -- --check)
git diff --shortstat
