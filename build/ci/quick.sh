#!/usr/bin/env bash
# A short check before pushing a branch, for a machine with many cores: the checks that need no
# full build, and the tests of the crates the branch changes. Pull request CI then runs everything.
#
#   bash build/ci/quick.sh [BASE]
#
# BASE is the commit to compare with (default: where the branch left origin/main). Runs:
#   - the repository policy (game files, the unsafe and 64-bit budget, the released battle table)
#   - the generated Rust files against their generators (cargo xtask check)
#   - Clippy with -D warnings on the changed crates of the strict list in build/ci/linux.sh, and
#     the simulation's floating-point lint when sim changed
#   - the Clippy budget and the determinism budget (both over all their crates, as CI runs them)
#   - cargo test of the changed crates, and their release tests for bfe-script
#   - the Python tests when a Python file changed
# What it leaves to CI is printed at the end. A change of rust/Cargo.toml, rust/Cargo.lock or the
# toolchain tests every crate: that is the whole of CI's Linux tests, not a quick check.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"
manifest="rust/Cargo.toml"

base="${1:-}"
if [[ -z "${base}" ]]; then
  base="$(git merge-base HEAD origin/main)"
fi
base="$(git rev-parse "${base}^{commit}")"
export BFE_POLICY_BASE="${base}"
echo "quick check against ${base}"

# As in CI: no debug information. Incremental compiling stays on, as Cargo's default is: this runs
# again and again on one tree. No memory gate: a build host has the memory a runner lacks.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"

changed="$(git diff --name-only "${base}" HEAD; git diff --name-only HEAD; git ls-files --others --exclude-standard)"
changed="$(printf '%s\n' "${changed}" | sed '/^$/d' | sort -u)"
if [[ -z "${changed}" ]]; then
  echo "nothing changed against ${base}"
  exit 0
fi

# The workspace's packages by folder: "rust/<folder> <package>" per line.
packages="$(cargo metadata --manifest-path "${manifest}" --locked --no-deps --format-version 1 |
  python3 -c '
import json, os, sys
root = os.path.realpath("rust")
for package in json.load(sys.stdin)["packages"]:
    folder = os.path.relpath(os.path.dirname(os.path.realpath(package["manifest_path"])), os.path.dirname(root))
    print(folder, package["name"])
')"

all_crates=0
crates=()
while IFS= read -r path; do
  case "${path}" in
    rust/Cargo.toml | rust/Cargo.lock | rust/rust-toolchain.toml | rust/.cargo/*) all_crates=1 ;;
  esac
  while read -r folder name; do
    if [[ "${path}" == "${folder}/"* ]]; then
      crates+=("${name}")
    fi
  done <<<"${packages}"
done <<<"${changed}"
if [[ "${all_crates}" == 1 ]]; then
  echo "the workspace's manifest, lock file or toolchain changed: every crate is tested"
  crates=()
  while read -r _ name; do crates+=("${name}"); done <<<"${packages}"
fi
if [[ "${#crates[@]}" -gt 0 ]]; then
  mapfile -t crates < <(printf '%s\n' "${crates[@]}" | sort -u)
fi
echo "changed crates: ${crates[*]:-none}"

echo "==> Repository policy"
bash build/ci/policy.sh

echo "==> Generated Rust files"
bash build/ci/check-generated.sh

# The strict list and the remaining crates, read from the CI script so the two never differ.
strict="$(sed -n '/^strict_clippy_crates=(/,/^)/p;/^wave_crates=(/,/^)/p' build/ci/linux.sh | grep -E '^  [a-z0-9-]+$' | tr -d ' ')"
pre_hygiene="$(sed -n '/^pre_hygiene_crates=(/,/^)/p' build/ci/linux.sh | grep -E '^  [a-z0-9-]+$' | tr -d ' ')"
present_strict=()
for crate in ${strict}; do
  # A wave crate counts only once it exists, as in linux.sh.
  if grep -q " ${crate}\$" <<<"${packages}"; then
    present_strict+=("${crate}")
  fi
done

clippy_args=()
for crate in ${crates[@]+"${crates[@]}"}; do
  for strict_crate in "${present_strict[@]}"; do
    if [[ "${crate}" == "${strict_crate}" ]]; then
      clippy_args+=(-p "${crate}")
    fi
  done
done
if [[ "${#clippy_args[@]}" -gt 0 ]]; then
  echo "==> Clippy -D warnings on the changed strict crates"
  cargo clippy --manifest-path "${manifest}" --locked --all-targets --no-deps "${clippy_args[@]}" -- -D warnings
fi
if printf '%s\n' ${crates[@]+"${crates[@]}"} | grep -qx sim; then
  echo "==> Battlefront II infantry determinism lint"
  cargo clippy --manifest-path "${manifest}" --locked -p sim --all-targets --no-deps \
    -- -D warnings -A clippy::all -A unused -A private_interfaces
fi

if [[ "${#crates[@]}" -gt 0 ]]; then
  # The two budgets build in a folder of their own, beside the tests: on a machine with many cores
  # the two builds then take the time of the longer one, not of both.
  target="${CARGO_TARGET_DIR:-${repo_root}/rust/target}"
  budget_log="$(mktemp "${TMPDIR:-/tmp}/bfe-quick-budgets.XXXXXX")"
  trap 'rm -f "${budget_log}"' EXIT
  echo "==> Clippy budget and determinism budget, beside the tests ($(date -u +%T))"
  (
    export CARGO_TARGET_DIR="${target}/quick-budgets"
    echo "==> Clippy budget (build/ci/clippy-budget.json)"
    # shellcheck disable=SC2086
    python3 build/ci/clippy_budget.py --base "${base}" --strict "${present_strict[*]}" ${pre_hygiene}
    echo "==> Determinism budget (build/ci/determinism-budget.json) ($(date -u +%T))"
    python3 build/ci/determinism.py --base "${base}"
    echo "==> Budgets done ($(date -u +%T))"
  ) >"${budget_log}" 2>&1 &
  budgets_pid=$!

  echo "==> Tests of the changed crates ($(date -u +%T))"
  test_args=()
  for crate in "${crates[@]}"; do test_args+=(-p "${crate}"); done
  tests_status=0
  python3 build/ci/run-tests.py -- --manifest-path "${manifest}" --locked "${test_args[@]}" || tests_status=$?
  if [[ "${tests_status}" == 0 ]] && printf '%s\n' "${crates[@]}" | grep -qx bfe-script; then
    echo "==> bfe-script tests in release"
    cargo test --manifest-path "${manifest}" --locked --release -p bfe-script || tests_status=$?
  fi
  echo "==> Tests done ($(date -u +%T)), waiting for the budgets"
  budgets_status=0
  wait "${budgets_pid}" || budgets_status=$?
  cat "${budget_log}"
  if [[ "${tests_status}" != 0 || "${budgets_status}" != 0 ]]; then
    echo "error: tests exit ${tests_status}, budgets exit ${budgets_status}" >&2
    exit 1
  fi
fi

if grep -qE '\.py$' <<<"${changed}"; then
  echo "==> Python tests of the preparation and packaging tools"
  python3 build/ci/python-tests.py
fi

cat <<EOF
==> Quick check passed. Left to pull request CI:
  - the tests of the crates this branch does not change (a change can break a crate that uses it)
  - Clippy -D warnings on unchanged strict crates
  - the audio null-device test, the server's start and the test gate check (build/ci/linux.sh)
  - the Python tests when no Python file changed
  - Linux arm64, Windows (the crates, and the preparation tools with the installer's Python),
    the app and renderer smokes, and the macOS check of the project Mac
Before a release, by hand (it needs both games): build/first-start-matrix.sh, the start of every
kind of player with the packaged client; --quick takes about 6 minutes. When a change touches what
a battle loads or draws: build/mission-start-pass.sh, every 2005 mission started by the real client
on a library with every optional pack (about 15 minutes on a 50 core machine).
EOF
