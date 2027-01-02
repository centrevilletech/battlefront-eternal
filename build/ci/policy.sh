#!/usr/bin/env bash
# Repository rules that need no game files (docs/invariants.md): the tests of the
# checks themselves, the unsafe and 64-bit budget, the game file policy and the
# released battle table. Budgets compare with build/ci/policy-base.sh's commit.
# Run from anywhere: bash build/ci/policy.sh
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
base="$(bash build/ci/policy-base.sh)"
echo "policy base: ${base}"

# build/ci/quick.sh sets BFE_POLICY_TOOL_TESTS=0 when no file these tests read changed.
if [[ "${BFE_POLICY_TOOL_TESTS:-1}" == 0 ]]; then
  echo "==> Tests of the policy checks: skipped, no file under build/ or .github/ and no toolchain pin changed"
else
  echo "==> Tests of the policy checks"
  python3 -m unittest discover --start-directory build/ci --pattern 'test_*.py'
fi

# The two checks read Git's index. build/ci/quick.sh names in BFE_POLICY_INDEX a copy of it that
# holds every change of the working tree, added or not, as the commit will.
index=()
if [[ -n "${BFE_POLICY_INDEX:-}" ]]; then index=(env "GIT_INDEX_FILE=${BFE_POLICY_INDEX}"); fi

echo "==> Unsafe and 64-bit integer budget (build/ci/source-budget.json)"
${index[@]+"${index[@]}"} python3 build/ci/source-policy.py --base "${base}"

echo "==> No game files; released battle digests move only with a simulation revision"
${index[@]+"${index[@]}"} python3 build/ci/repository_policy.py --base "${base}"
