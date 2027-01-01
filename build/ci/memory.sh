# Sourced by the Linux and macOS CI scripts, from the repository's root: keeps a test build
# inside a hosted runner's memory and says in the log how close it came.
#
#   . build/ci/memory.sh
#   fit_the_build_in_memory
#
# Sets, unless the caller already did:
#   RUSTC_WRAPPER     build/ci/rustc-gate.sh, so the compiles that need gigabytes fit in memory
#   CARGO_BUILD_JOBS  two more than the cores, as a compile waiting its turn holds a job
#   CARGO_PROFILE_DEV_DEBUG, CARGO_PROFILE_TEST_DEBUG
#                     0: a panic still names its file and line; the build folder is a third
#                     smaller and links need less. Every step of a script must build with the
#                     same settings, or cargo builds the whole tree again for the next one.
# On a hosted runner it also prints the memory left every minute.

fit_the_build_in_memory() {
  export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
  export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"
  if [[ -z "${RUSTC_WRAPPER:-}" ]]; then
    export RUSTC_WRAPPER="${PWD}/build/ci/rustc-gate.sh"
  fi
  if [[ -z "${CARGO_BUILD_JOBS:-}" ]]; then
    local cores
    cores="$(getconf _NPROCESSORS_ONLN)"
    export CARGO_BUILD_JOBS="$((cores + 2))"
  fi
  watch_memory
}

# What watch_memory prints every minute: the memory left and the programs that hold the most. A
# runner that ends for lack of memory leaves no other trace, and a build that swaps only looks slow.
memory_report() {
  if [[ -r /proc/meminfo ]]; then
    echo "memory: $(awk '/^(MemTotal|MemAvailable|SwapTotal|SwapFree):/{printf "%s %d MB  ", $1, $2/1024}' /proc/meminfo)"
    ps -eo rss=,args= --sort=-rss
  else
    echo "memory: $(sysctl -n vm.swapusage), $(memory_pressure -Q 2>/dev/null | tail -n 1)"
    ps -axmo rss=,args=
  fi | awk '/^memory:/ { print; next }
    # The four largest. The rest is read all the same: a reader that stops early fails the
    # pipe under pipefail, which would end the watcher.
    ++shown > 4 { next }
    { crate = ""
      for (i = 2; i <= NF; i++) if ($i == "--crate-name") crate = $(i + 1)
      for (i = 2; i <= NF; i++) if ($i == "--test" && crate != "") { crate = crate " (tests)"; break }
      for (i = 2; i <= NF; i++) if ($i == "--crate-type" && $(i + 1) == "bin" && crate != "") crate = crate " (bin)"
      printf "memory:   %d MB %s %s\n", $1 / 1024, $2, crate }'
}

memory_watch_pid=""

# An optional path also reports free space on the build volume.
watch_memory() {
  [[ "${GITHUB_ACTIONS:-}" == true && -z "${memory_watch_pid}" ]] || return 0
  (
    # The shell's note that its sleep was ended would read as a failure in the log.
    while sleep "${BFE_CI_MEMORY_SECONDS:-60}"; do
      memory_report || true
      if [[ -n "${1:-}" ]]; then df -h "$1" || true; fi
    done 2>/dev/null
  ) &
  memory_watch_pid=$!
}

# Call from the script's EXIT trap. The watcher's sleep is a program of its own and holds the
# step's output open, so both end.
stop_watching_memory() {
  [[ -n "${memory_watch_pid}" ]] || return 0
  pkill -P "${memory_watch_pid}" 2>/dev/null || true
  kill "${memory_watch_pid}" 2>/dev/null || true
  memory_watch_pid=""
}
