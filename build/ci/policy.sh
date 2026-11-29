#!/usr/bin/env bash
# Repository rules that need no game files (docs/invariants.md): the tests of the
# checks themselves, the unsafe and 64-bit budget, the game file policy and the
# released battle table. Budgets compare with build/ci/policy-base.sh's commit.
# Run from anywhere: bash build/ci/policy.sh
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
base="$(bash build/ci/policy-base.sh)"
echo "policy base: ${base}"

echo "==> Tests of the policy checks"
python3 -m unittest discover --start-directory build/ci --pattern 'test_*.py'

echo "==> Unsafe and 64-bit integer budget (build/ci/source-budget.json)"
python3 build/ci/source-policy.py --base "${base}"

echo "==> No game files; released battle digests move only with a simulation revision"
python3 build/ci/repository_policy.py --base "${base}"
