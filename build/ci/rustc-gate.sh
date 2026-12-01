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
previous=""
for argument in "$@"; do
  case "${previous}" in
    --crate-name)
      case "${argument}" in bfe_client | bfe_sim | bfe_ui) heavy=1 ;; esac
      ;;
    --extern)
      # Every program that links the client is a large link of its own.
      case "${argument}" in bfe_client=*) heavy=1 ;; esac
      ;;
  esac
  case "${argument}" in --emit=*link*) links=1 ;; esac
  previous="${argument}"
done
# A check (clippy, the budgets) writes no machine code and needs little.
if [[ "${heavy}" != 1 || "${links}" != 1 ]]; then
  exec "${rustc}" "$@"
fi

# One gate for the compiles of one cargo run: they are all its children.
gate="${TMPDIR:-/tmp}/bfe-rustc-gate.${PPID}"
waited=0
until mkdir "${gate}" 2>/dev/null; do
  owner="$(cat "${gate}/owner" 2>/dev/null || true)"
  # The owner ended without opening the gate (killed): open it. A gate with no owner for ten
  # seconds was left between its two steps.
  if { [[ -n "${owner}" ]] && ! kill -0 "${owner}" 2>/dev/null; } || { [[ -z "${owner}" ]] && (( waited > 10 )); }; then
    rm -rf "${gate}"
    continue
  fi
  sleep 1
  waited=$((waited + 1))
done
echo "$$" >"${gate}/owner"
trap 'rm -rf "${gate}"' EXIT
"${rustc}" "$@"
