#!/usr/bin/env bash
# Adds swap to a hosted Linux runner: bash build/ci/add-swap.sh [GiB]
#
# Linking bfe-client with link-time optimisation takes about 18 GB on ARM64. The hosted ARM64
# runner has 16 GB and 3 GB of swap, and it is shut down without an error when both are full.
set -euo pipefail

[[ "${GITHUB_ACTIONS:-}" == true ]] || { echo "error: only for a hosted runner" >&2; exit 2; }
file=/swapfile-build
sudo fallocate -l "${1:-24}G" "${file}"
sudo chmod 600 "${file}"
sudo mkswap "${file}" > /dev/null
sudo swapon "${file}"
free -m
df -h /
