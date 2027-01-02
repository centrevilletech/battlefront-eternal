#!/usr/bin/env bash
# The step before a compiled cache is restored (restore-cargo-deps, restore-release-deps): pins
# the job's toolchain for every later step, wherever it runs cargo from, and writes the
# compatibility digest of build/ci/cache_key.py to the step's outputs, after giving the patched
# crates' files their fixed time. Any doubt fails the step and writes no digest: the action then
# restores and saves no compiled cache.
#
#   bash build/ci/cache-digest.sh [TARGET]
set -euo pipefail

python="${BFE_CACHE_PYTHON:-}"
if [[ -z "${python}" ]]; then
  if [[ "${RUNNER_OS:-}" == Windows ]]; then python=python; else python=python3; fi
fi
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

toolchain="$("${python}" "${here}/cache_key.py" pin)"
echo "RUSTUP_TOOLCHAIN=${toolchain}" >> "${GITHUB_ENV}"

digest="$("${python}" "${here}/cache_key.py" settle ${1:+--target "$1"})"
if [[ ! "${digest}" =~ ^[0-9a-f]{64}$ ]]; then
  echo "error: no compatibility digest (got '${digest:0:80}'): no compiled cache" >&2
  exit 1
fi
echo "compatibility digest ${digest}"
echo "digest=${digest}" >> "${GITHUB_OUTPUT}"
