#!/usr/bin/env bash
# Native Linux ARM64 (ubuntu-24.04-arm) CI job: run the self-contained
# cross-architecture published-bytes determinism gate and all workspace native
# crate tests with --no-fail-fast and RUST_BACKTRACE=1 --nocapture so any
# architecture-specific golden divergence prints its complete assertion output
# in the workflow log.
#
#   bash build/ci/linux-arm64.sh [all|gate]
#
# gate runs the determinism gate alone (pull requests); all (the default) runs everything.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"

manifest="rust/Cargo.toml"

part="${1:-all}"
case "${part}" in
  all | gate) ;;
  *) echo "usage: build/ci/linux-arm64.sh [all|gate]" >&2; exit 2 ;;
esac

# The client's library and its tests need about 9 GB each to compile, and side by side they ended
# the 16 GB hosted runner mid-build: the large compiles and links take turns, with no debug
# information (build/ci/memory.sh).
. build/ci/memory.sh
fit_the_build_in_memory
trap stop_watching_memory EXIT

echo "==> Running cross-architecture published-bytes determinism gate on $(uname -m)"
RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked \
  -p sim --test arm64_determinism \
  -- --nocapture

if [[ "${part}" == gate ]]; then
  exit 0
fi

echo "==> Running workspace native crate tests on $(uname -m) (--no-fail-fast, RUST_BACKTRACE=1, --nocapture)"
RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked --no-fail-fast \
  --workspace -- --nocapture

# The script runtime must give the same bits with the optimizer on: its tests run in
# release as well (exceptional arithmetic, the differential corpus, hostile bounds).
if [[ -f "rust/bfe-script/Cargo.toml" ]]; then
  echo "==> bfe-script tests in release on $(uname -m)"
  RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked --release -p bfe-script -- --nocapture
fi
