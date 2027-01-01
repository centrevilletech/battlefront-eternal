#!/usr/bin/env bash
# Native Linux ARM64 (ubuntu-24.04-arm) CI job: run the self-contained
# cross-architecture published-bytes determinism gate and all workspace native
# crate tests with --no-fail-fast and RUST_BACKTRACE=1 --nocapture so any
# architecture-specific golden divergence prints its complete assertion output
# in the workflow log.
#
#   bash build/ci/linux-arm64.sh [all|gate|units|programs]
#
# gate runs the determinism gate alone (pull requests); all (the default) runs everything. On main
# the workspace tests run as two jobs side by side, as build/ci/linux.sh does (the same crates in
# both, so every crate is built with the same features): units is the gate, the libraries' unit
# tests and doc tests; programs the programs' unit tests, the integration tests, the examples'
# build and the script runtime's tests in release.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"

manifest="rust/Cargo.toml"

part="${1:-all}"
case "${part}" in
  all | gate | units | programs) ;;
  *) echo "usage: build/ci/linux-arm64.sh [all|gate|units|programs]" >&2; exit 2 ;;
esac
wants() { [[ "${part}" == all || "${part}" == "$1" ]]; }

# The client's library and its tests need about 9 GB each to compile, and side by side they ended
# the 16 GB hosted runner mid-build: the large compiles and links share a memory budget, with no
# debug information (build/ci/memory.sh).
. build/ci/memory.sh
fit_the_build_in_memory
trap stop_watching_memory EXIT

if [[ "${part}" != programs ]]; then
  echo "==> Running cross-architecture published-bytes determinism gate on $(uname -m)"
  RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked \
    -p sim --test arm64_determinism \
    -- --nocapture
fi

if [[ "${part}" == gate ]]; then
  exit 0
fi

# Every step of a part runs to its end, and the part fails if any did. The runner runs every program
# and the doc tests to their end (as --no-fail-fast did) and prints each one's whole output
# (build/ci/run-tests.py).
tests_status=0
if wants units; then
  echo "==> Running workspace library unit tests and doc tests on $(uname -m) (RUST_BACKTRACE=1, --nocapture)"
  RUST_BACKTRACE=1 python3 build/ci/run-tests.py --doc -- --manifest-path "${manifest}" --locked \
    --workspace --lib -- --nocapture || tests_status=$?
fi

if wants programs; then
  echo "==> Running workspace program and integration tests on $(uname -m) (RUST_BACKTRACE=1, --nocapture)"
  RUST_BACKTRACE=1 python3 build/ci/run-tests.py -- --manifest-path "${manifest}" --locked \
    --workspace --bins --test '*' -- --nocapture || tests_status=$?
  # Built as cargo test builds them (it runs none), with the test profile.
  cargo build --manifest-path "${manifest}" --locked --workspace --profile test --examples || tests_status=$?

  # The script runtime must give the same bits with the optimizer on: its tests run in
  # release as well (exceptional arithmetic, the differential corpus, hostile bounds).
  if [[ -f "rust/bfe-script/Cargo.toml" ]]; then
    echo "==> bfe-script tests in release on $(uname -m)"
    RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked --release -p bfe-script -- --nocapture ||
      tests_status=$?
  fi
fi

if [[ "${tests_status}" -ne 0 ]]; then
  echo "error: a workspace test step failed (see above)" >&2
  exit 1
fi
