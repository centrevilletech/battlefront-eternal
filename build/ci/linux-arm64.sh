#!/usr/bin/env bash
# Native Linux ARM64 (ubuntu-24.04-arm) CI job: run the self-contained
# cross-architecture published-bytes determinism gate and all workspace native
# crate tests with --no-fail-fast and RUST_BACKTRACE=1 --nocapture so any
# architecture-specific golden divergence prints its complete assertion output
# in the workflow log.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"

manifest="rust/Cargo.toml"

# The ARM64 toolchain links with GNU ld, which holds every test binary's debug information in memory
# while several link at once: the hosted runner ran out of memory and was shut down mid-build once
# the client grew. Line tables keep file and line in a panic's backtrace at a fraction of the size,
# and three jobs leave room for the linkers.
export CARGO_PROFILE_DEV_DEBUG=line-tables-only
export CARGO_PROFILE_TEST_DEBUG=line-tables-only
export CARGO_BUILD_JOBS=3

echo "==> Running cross-architecture published-bytes determinism gate on $(uname -m)"
RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked \
  -p sim --test arm64_determinism \
  -- --nocapture

echo "==> Running workspace native crate tests on $(uname -m) (--no-fail-fast, RUST_BACKTRACE=1, --nocapture)"
RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked --no-fail-fast \
  --workspace -- --nocapture

# The script runtime must give the same bits with the optimizer on: its tests run in
# release as well (exceptional arithmetic, the differential corpus, hostile bounds).
if [[ -f "rust/bfe-script/Cargo.toml" ]]; then
  echo "==> bfe-script tests in release on $(uname -m)"
  RUST_BACKTRACE=1 cargo test --manifest-path "${manifest}" --locked --release -p bfe-script -- --nocapture
fi
