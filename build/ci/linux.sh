#!/usr/bin/env bash
# Native Linux CI gate: formatting check, repository policy, per-crate clippy (-D warnings),
# workspace crate test suite, ALSA null-device audio smoke, CLI/server
# startup smoke, and the Python tests of the preparation and packaging tools.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"

manifest="rust/Cargo.toml"

# Line tables keep file and line in a panic's backtrace at a fraction of the size of full
# debug information. With full debug information this job's build folder, which the checks
# cache, packed to 10.9 GB: more than GitHub keeps for all of the repository's caches (10 GB),
# so each save evicted every other job's cache.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-line-tables-only}"

# Flip this to 1 after the one formatting commit (build/ci/format.sh).
BFE_CI_STRICT_FMT="${BFE_CI_STRICT_FMT:-0}"

echo "==> Step 1: cargo fmt --check"
if [[ "${BFE_CI_STRICT_FMT}" == "1" ]]; then
  cargo fmt --manifest-path "${manifest}" --all -- --check
else
  if cargo fmt --manifest-path "${manifest}" --all -- --check >/dev/null 2>&1; then
    echo "cargo fmt --check: clean"
  else
    echo "::warning::cargo fmt --check reported formatting drift in pre-hygiene crates (set BFE_CI_STRICT_FMT=1 in build/ci/linux.sh to enforce)"
  fi
fi

echo "==> Step 1b: repository policy (budgets, game files, released battle table)"
bash build/ci/policy.sh

# Crates that pass clippy --all-targets --no-deps -- -D warnings cleanly.
strict_clippy_crates=(
  basis-transcode
  bfe-online
  audio-decode
  bfe-environment
  bfe-pose
  jsrt
  three
  v8math
  bfe-transport
)

# New crates introduced across the native port lanes. Each is added to both the
# strict clippy gate and the test matrix as soon as its Cargo.toml lands.
wave_crates=(
  sim-gen
  bfe-script
  bfe-test-alloc
  bfe-wide
  bfe-ui
  bfe-interface
  bfe-shell
  bfe-video
  bfe-battle-ui
  bfe-desktop
  bfe-server
  bfe-family
  bfe-storage
  xtask
  bfe-parity
  bfe-vectorize
  bfe-test-gate
)

present_wave_crates=()
for crate in "${wave_crates[@]}"; do
  if [[ -f "rust/${crate}/Cargo.toml" ]]; then
    present_wave_crates+=("${crate}")
    strict_clippy_crates+=("${crate}")
  fi
done

# Crates with existing findings: every finding is counted in build/ci/clippy-budget.json,
# which can only shrink. A crate that reaches zero moves to the strict list.
pre_hygiene_crates=(
  sim
  bfe-render
  bfe-presentation
  content
  audio
  audio-control
  bfe-client
  bfe-content-native
)

echo "==> Step 2: cargo clippy (-D warnings) on strict crate list: ${strict_clippy_crates[*]}"
clippy_pkg_args=()
for crate in "${strict_clippy_crates[@]}"; do
  clippy_pkg_args+=(-p "${crate}")
done
cargo clippy --manifest-path "${manifest}" --locked --all-targets --no-deps \
  "${clippy_pkg_args[@]}" -- -D warnings

# The infantry profile denies the simulation's disallowed floating-point
# methods, including in its unit tests. Keep this check active while the
# rest of sim is outside the default strict crate list.
echo "==> Battlefront II infantry determinism lint"
cargo clippy --manifest-path "${manifest}" --locked -p sim --all-targets --no-deps \
  -- -D warnings -A clippy::all -A unused -A private_interfaces

policy_base="$(bash build/ci/policy-base.sh)"
echo "==> Step 2b: clippy budget of the remaining crates (build/ci/clippy-budget.json)"
python3 build/ci/clippy_budget.py --base "${policy_base}" --strict "${strict_clippy_crates[*]}" \
  "${pre_hygiene_crates[@]}"

echo "==> Step 2c: determinism budget of the simulation (build/ci/determinism-budget.json)"
python3 build/ci/determinism.py --base "${policy_base}"

echo "==> Step 3: cargo test across native workspace crates"
base_test_crates=(
  sim
  bfe-render
  bfe-presentation
  bfe-pose
  content
  v8math
  jsrt
  three
  audio
  audio-decode
  basis-transcode
  bfe-environment
  audio-control
  bfe-client
  bfe-content-native
  bfe-transport
  bfe-online
)

test_pkg_args=()
for crate in "${base_test_crates[@]}" "${present_wave_crates[@]}"; do
  test_pkg_args+=(-p "${crate}")
done

# One build job and no debug information: the client's library and its unit test are compiled as
# two crates, each needing about half a hosted runner's memory, and side by side they end the runner.
CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  cargo test --manifest-path "${manifest}" --locked "${test_pkg_args[@]}"

# The script runtime must give the same bits with the optimizer on: its tests run in
# release as well (exceptional arithmetic, the differential corpus, hostile bounds).
if [[ -f "rust/bfe-script/Cargo.toml" ]]; then
  echo "==> Step 3b: bfe-script tests in release"
  cargo test --manifest-path "${manifest}" --locked --release -p bfe-script
fi

echo "==> Step 4: Native audio null-device test (ALSA null plugin)"
alsa_conf="$(mktemp "${TMPDIR:-/tmp}/bfe-alsa-null.XXXXXX")"
smoke_tmp="$(mktemp -d "${TMPDIR:-/tmp}/bfe-ci-smoke.XXXXXX")"
trap 'rm -rf "${alsa_conf}" "${smoke_tmp}"' EXIT
cat > "${alsa_conf}" <<'EOF'
</usr/share/alsa/alsa.conf>
pcm.!default {
  type plug
  slave {
    pcm {
      type null
    }
    rate 48000
    channels 2
    format S16_LE
  }
}
EOF

ALSA_CONFIG_PATH="${alsa_conf}" \
BFE_AUDIO_NULL=1 \
  cargo test --manifest-path "${manifest}" --locked -p bfe-client \
    --test audio -- --ignored --nocapture

echo "==> Step 5: Dedicated server startup smoke"
if [[ -f "rust/bfe-server/Cargo.toml" ]]; then
  echo "==> Testing bfeserver CLI and --serve operator startup"
  cargo build --manifest-path "${manifest}" --locked -p bfe-server --bin bfeserver
  bfeserver_bin="rust/target/debug/bfeserver"
  version_out="$("${bfeserver_bin}" --version)"
  echo "bfeserver version: ${version_out}"
  if [[ "${version_out}" != bfeserver* ]]; then
    echo "error: unexpected bfeserver --version output: ${version_out}" >&2
    exit 1
  fi

  server_state="${smoke_tmp}/server-state"
  mkdir -p "${server_state}"
  BFE_STATE_DIR="${server_state}" PORT=28450 "${bfeserver_bin}" --serve >"${smoke_tmp}/bfeserver.log" 2>&1 &
  srv_pid=$!
  status_ok=0
  for _ in $(seq 1 30); do
    if status_json="$(BFE_STATE_DIR="${server_state}" PORT=28450 "${bfeserver_bin}" --admin '{"action":"status"}' 2>/dev/null)"; then
      if [[ "${status_json}" == *"\"ok\": true"* ]]; then
        status_ok=1
        break
      fi
    fi
    sleep 0.1
  done
  kill "${srv_pid}" 2>/dev/null || true
  wait "${srv_pid}" 2>/dev/null || true
  if [[ "${status_ok}" -ne 1 ]]; then
    echo "error: bfeserver --serve did not respond to operator status query" >&2
    cat "${smoke_tmp}/bfeserver.log" >&2 || true
    exit 1
  fi
fi

echo "==> Step 5b: the test-only open gate stays out of what ships"
bash build/ci/check-release-gate.sh rust/target/debug/bfeserver

echo "==> Step 6: Python tests of the preparation and packaging tools"
python3 build/ci/python-tests.py

echo "==> Native Linux CI checks passed"
