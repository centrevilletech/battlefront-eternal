#!/usr/bin/env bash
# The full CI smoke and the Linux ARM64 package must build the same client.
set -euo pipefail
cd "$(dirname "$0")/../.."

# A lost runner never reports the final peak. Sample during the link too.
. build/ci/memory.sh
export BFE_CI_MEMORY_SECONDS=15
watch_memory .
trap stop_watching_memory EXIT
timer=()
if /usr/bin/time -f '' true 2>/dev/null; then
  timer=(/usr/bin/time -f 'Peak resident size of the largest build process: %M KiB')
fi

pr_build=(build --manifest-path rust/Cargo.toml --locked --release -p bfe-client --bin bfe-client)
case "${1:-}" in
  pr)
    # Keep the lighter client-only smoke on pull requests.
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    "${timer[@]}" cargo "${pr_build[@]}"
    client=rust/target/release/bfe-client
    ;;
  pr-deps)
    # Only the outside crates of a pull request's build, as it compiles them (build/ci/deps_only.py):
    # the job that saves them for pull requests on main.
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    # Not exec: the EXIT trap must still stop the memory watcher.
    python3 build/ci/deps_only.py -- "${pr_build[@]}"
    exit 0
    ;;
  app)
    # Build both at once. The server enables bfe-storage/server-json for the client too.
    export RUSTC_WORKSPACE_WRAPPER="$PWD/build/ci/rustc-arm64-client.sh"
    cd rust
    "${timer[@]}" cargo build --release --locked --target aarch64-unknown-linux-gnu --bin bfe-client --bin bfeserver
    client=rust/target/aarch64-unknown-linux-gnu/release/bfe-client
    ;;
  *) echo "usage: $0 pr|app|pr-deps" >&2; exit 2 ;;
esac

if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
  echo "client=$client" >> "$GITHUB_OUTPUT"
fi
