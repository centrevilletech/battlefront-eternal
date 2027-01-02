#!/usr/bin/env bash
# Native Windows (x86_64-pc-windows-msvc) CI gate: run device-independent crate
# tests and verify CLI startup.
#
#   bash build/ci/windows.sh [all|units|programs|script]
#   bash build/ci/windows.sh units I/N
#
# CI runs the parts as jobs side by side, as build/ci/linux.sh does (units and programs take the
# same crates, so every crate is built with the same features): units runs the libraries' unit
# tests (I/N builds them all and runs one of N shares of them, build/ci/run-tests.py --share),
# programs the programs' unit tests, the integration tests, the doc tests (they link the libraries
# as the programs do, which units does not build), the examples' build and the CLI startup smoke,
# script the script runtime's tests in release. With no argument (or all) every part runs.
set -euo pipefail

part="${1:-all}"
case "${part}" in
  all | units | programs | script) ;;
  *) echo "usage: build/ci/windows.sh [all|units|programs|script]" >&2; exit 2 ;;
esac
share=()
if [[ $# -gt 1 ]]; then
  [[ "${part}" == units ]] || { echo "error: only units runs in shares" >&2; exit 2; }
  share=(--share "$2")
fi
wants() { [[ "${part}" == all || "${part}" == "$1" ]]; }
# The hosted runner's Python is python; python3 there may be the store's placeholder.
python="${BFE_CI_PYTHON:-python}"

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"

manifest="rust/Cargo.toml"
target="${CARGO_BUILD_TARGET:-x86_64-pc-windows-msvc}"

# No debug information: a panic still names its file and line, and the program databases that
# are not written were more than half of a 7.6 GB build folder.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"

# Use the pinned Rust toolchain's bundled LLD on x86_64-pc-windows-msvc test builds instead of
# link.exe (matches the Linux x86_64 default). Keep a clean fallback if absent or overridden.
if [[ "${target}" == x86_64-pc-windows-msvc && -z "${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER:-}" ]]; then
  sysroot="$(rustc --print sysroot 2>/dev/null || true)"
  if [[ -n "${sysroot}" ]]; then
    if command -v cygpath >/dev/null 2>&1; then
      sysroot="$(cygpath -m "${sysroot}")"
    fi
    rust_lld="${sysroot}/lib/rustlib/${target}/bin/rust-lld.exe"
    if [[ -f "${rust_lld}" ]]; then
      export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="${rust_lld}"
    fi
  fi
fi

# On x86_64-pc-windows-msvc, rustc still passes /DEBUG to the linker even when debug=0, writing
# a .pdb beside every test executable. Suppress unused PDB generation when debug info is off
# (panic file:line locations stay in the binary). Set BFE_CI_WINDOWS_PDB=1 to keep PDBs.
if [[ "${target}" == x86_64-pc-windows-msvc && "${CARGO_PROFILE_DEV_DEBUG}" == "0" && "${CARGO_PROFILE_TEST_DEBUG}" == "0" && "${BFE_CI_WINDOWS_PDB:-0}" == "0" ]]; then
  case " ${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS:-} " in
    *" /DEBUG:"* | *"link-arg=/DEBUG:"*) ;;
    *)
      export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS:+${CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS} }-C link-arg=/DEBUG:NONE"
      ;;
  esac
fi

# The hosted runner's temporary folder is on its system disk, which is several times slower than
# the disk the job works on: the desktop library's unit tests alone took 92 to 103 seconds with it
# and 42 to 46 with a folder on the work disk. The build and the tests get a folder in the
# runner's own work area (RUNNER_TEMP, which the runner empties for each job). Off a runner, or
# with BFE_CI_WINDOWS_TEMP=0, the system's folder stays.
if [[ -n "${RUNNER_TEMP:-}" && "${BFE_CI_WINDOWS_TEMP:-1}" != 0 ]]; then
  if command -v cygpath >/dev/null 2>&1; then
    work_temp="$(cygpath -u "${RUNNER_TEMP}")/bfe-ci"
    mkdir -p "${work_temp}"
    work_temp="$(cygpath -w "${work_temp}")"
  else
    work_temp="${RUNNER_TEMP}/bfe-ci"
    mkdir -p "${work_temp}"
  fi
  export TEMP="${work_temp}" TMP="${work_temp}"
fi

# The programs without any test dependency's features are built by the app's own CI job.
echo "==> Step 1: Running device-independent Windows crate tests (${target})"
test_crates=(
  bfe-client
  bfe-client-core
  bfe-content-native
  bfe-transport
  bfe-online
)

optional_crates=(
  sim-gen
  bfe-script
  bfe-text
  bfe-ui
  bfe-ui-test-support
  bfe-interface
  bfe-shell
  bfe-video
  bfe-battle-ui
  bfe-desktop
  bfe-content-admission
  bfe-server
  bfe-family
  bfe-storage
  xtask
  bfe-parity
  bfe-vectorize
  bfe-upscale
  bfe-fsr
  bfe-metalfx
  bfe-xess
)
for crate in "${optional_crates[@]}"; do
  if [[ -f "rust/${crate}/Cargo.toml" ]]; then
    test_crates+=("${crate}")
  fi
done

test_pkg_args=()
for crate in "${test_crates[@]}"; do
  test_pkg_args+=(-p "${crate}")
done

# The test programs run side by side once they are built (build/ci/run-tests.py).
if wants units; then
  "${python}" build/ci/run-tests.py "${share[@]}" -- --manifest-path "${manifest}" --locked --target "${target}" \
    "${test_pkg_args[@]}" --lib
fi
if wants programs; then
  # The examples are built as cargo test builds them (it runs none), even after a failed test.
  tests_status=0
  "${python}" build/ci/run-tests.py --doc -- --manifest-path "${manifest}" --locked --target "${target}" \
    "${test_pkg_args[@]}" --bins --test '*' || tests_status=$?
  cargo build --manifest-path "${manifest}" --locked --target "${target}" "${test_pkg_args[@]}" \
    --profile test --examples
  if [[ "${tests_status}" -ne 0 ]]; then
    echo "error: the program and integration tests failed (exit ${tests_status})" >&2
    exit 1
  fi
fi

# The script runtime must give the same bits with the optimizer on: its tests run in
# release as well (exceptional arithmetic, the differential corpus, hostile bounds), in a part of
# their own: they share nothing with the other builds (BFE_CI_SCRIPT_RELEASE=0 leaves them out).
if [[ -f "rust/bfe-script/Cargo.toml" && "${BFE_CI_SCRIPT_RELEASE:-1}" != 0 ]] && wants script; then
  echo "==> Step 1b: bfe-script tests in release"
  cargo test --manifest-path "${manifest}" --locked --target "${target}" --release -p bfe-script
fi

if ! wants programs; then
  echo "==> Native Windows CI checks passed (${part})"
  exit 0
fi

echo "==> Step 2: Windows CLI startup smoke"
bin_dir="rust/target/${target}/debug"

if [[ -f "rust/bfe-server/Cargo.toml" ]]; then
  bfeserver_bin="${bin_dir}/bfeserver.exe"
  version_out="$("${bfeserver_bin}" --version)"
  echo "bfeserver version: ${version_out}"
  if [[ "${version_out}" != bfeserver* ]]; then
    echo "error: unexpected bfeserver.exe --version output: ${version_out}" >&2
    exit 1
  fi
fi

echo "==> Native Windows CI checks passed (${part})"
