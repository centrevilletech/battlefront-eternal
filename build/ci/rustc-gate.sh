#!/usr/bin/env bash
# RUSTC_WRAPPER of the CI test builds (build/ci/memory.sh sets it): the compiles that need
# gigabytes run one at a time, everything else beside them as cargo plans it.
#
# The client's library and the same library built with its tests each peak near 5 GB, the
# simulation's near 2 GB, and cargo starts them side by side: about 12 GB at once, on runners
# with 7 GB (macOS) and 16 GB (Linux). The macOS build spent most of an hour swapping, and the
# Linux ARM64 runner was shut down mid-build.
#
#   rustc-gate.sh <rustc> <arguments...>
set -u
rustc="$1"
shift

heavy=0
links=0
harness=0
previous=""
for argument in "$@"; do
  case "${previous}" in
    --crate-name)
      case "${argument}" in bfe_client | bfe_client_core | bfe_sim | bfe_ui) heavy=1 ;; esac
      ;;
    --extern)
      # Every program that links the client is a large link of its own.
      case "${argument}" in bfe_client=* | bfe_client_core=*) heavy=1 ;; esac
      ;;
  esac
  case "${argument}" in
    --emit=*link*) links=1 ;;
    --test) harness=1 ;;
  esac
  previous="${argument}"
done
# A check (clippy, the budgets) writes no machine code and needs little.
if [[ "${heavy}" != 1 || "${links}" != 1 ]]; then
  exec "${rustc}" "$@"
fi

# The ARM64 Linux runner spends many minutes in GNU ld on these test binaries.
# Ask the system compiler driver to use the pinned Rust toolchain's LLD. Keep
# the normal linker for shipped programs and the memory gate for both linkers.
if [[ "${harness}" == 1 && "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == ARM64 ]]; then
  sysroot="$("${rustc}" --print sysroot)" || exit 1
  lld="${sysroot}/lib/rustlib/aarch64-unknown-linux-gnu/bin/gcc-ld"
  if [[ -x "${lld}/ld.lld" ]]; then
    set -- "$@" -C "link-arg=-B${lld}/" -C link-arg=-fuse-ld=lld
  fi
fi

# One gate for the compiles of one cargo run: they are all its children.
gate="${TMPDIR:-/tmp}/bfe-rustc-gate.${PPID}"
ownerless=0
until mkdir "${gate}" 2>/dev/null; do
  owner="$(cat "${gate}/owner" 2>/dev/null || true)"
  if [[ -n "${owner}" ]]; then
    ownerless=0
  else
    ownerless=$((ownerless + 1))
  fi
  # The owner ended without opening the gate (killed): open it. A gate seen without an owner for
  # ten seconds on end was left between its two steps.
  if { [[ -n "${owner}" ]] && ! kill -0 "${owner}" 2>/dev/null; } || (( ownerless > 10 )); then
    rm -rf "${gate}"
    ownerless=0
    continue
  fi
  sleep 1
done
echo "$$" >"${gate}/owner"
trap 'rm -rf "${gate}"' EXIT
"${rustc}" "$@"
