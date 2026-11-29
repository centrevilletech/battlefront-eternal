#!/usr/bin/env bash
# Print the commit the budgets compare with: BFE_POLICY_BASE, or on GitHub the pull
# request's base or the push's previous head, else the parent commit. Hosted
# checkouts are shallow, so the commit is fetched when it is missing.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
base="${BFE_POLICY_BASE:-}"
if [[ -z "${base}" && -n "${GITHUB_EVENT_PATH:-}" && -f "${GITHUB_EVENT_PATH}" ]]; then
  base="$(python3 - "${GITHUB_EVENT_PATH}" <<'PY'
import json, sys
event = json.load(open(sys.argv[1], encoding="utf-8"))
sha = (event.get("pull_request") or {}).get("base", {}).get("sha") or event.get("before") or ""
print("" if set(sha) <= {"0"} else sha)
PY
)"
fi
if [[ -z "${base}" ]]; then
  # A manual run or a new branch: the parent, or the commit itself on a root commit.
  base="$(git rev-parse -q --verify HEAD^ || git rev-parse HEAD)"
fi
if ! git cat-file -e "${base}^{commit}" 2>/dev/null; then
  git fetch --quiet --no-tags --depth=1 origin "${base}" >&2
fi
git rev-parse "${base}^{commit}"
