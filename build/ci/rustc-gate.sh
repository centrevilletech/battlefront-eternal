#!/usr/bin/env bash
# RUSTC_WRAPPER of the macOS release and CI test builds (build/ci/memory.sh sets it): the compiles and links that need
# gigabytes share a memory budget, everything else runs beside them as cargo plans it.
#
# The generated UI library and the simulation built with its tests need about 5 GB each to compile,
# the client's libraries and their tests 2.5 to 4 GB, and cargo starts them side by side,
# on runners with 7 GB (macOS) and 16 GB (Linux). The macOS build spent most of an hour swapping,
# and the Linux ARM64 runner was shut down mid-build. Taking one large compile at a time kept them
# in memory but left three of four cores idle for most of a Linux build.
#
# The budget is a row of token files, one a gigabyte: the machine's memory (or the control group's
# limit) less a reserve for the system and the small compiles. A large step locks as many tokens as
# its measured peak needs (all of them at most, so a step larger than the budget runs alone) and
# then becomes the compiler, which holds the locks with the descriptors it inherits, as does the
# linker it starts. The kernel releases them when the last of those ends, however it ends: there is
# no record to clean up after a killed step. Steps are admitted one after another under a lock of
# their own, so the one that came first is served first. Programs that link the client also take
# one of a few link tokens, as many links at once made a slow disk stall the machine.
#
# A program that a compiler starts and that outlives it (a procedural macro could start one) keeps
# the locks as a linker does, and the steps after it would wait for ever. A step therefore waits an
# hour at most, then fails and names what is still held. It never takes a lock that is held. All
# the large compiles of one CI test build, one after another, took at most 31 minutes on 4 threads.
#
#   rustc-gate.sh <rustc> <arguments...>
#
# BFE_RUSTC_GATE_PROFILE=mac-release selects the peaks for the macOS fat LTO build.
# Settings: BFE_RUSTC_GATE_MB (the budget in MB, instead of memory less reserve),
# BFE_RUSTC_GATE_RESERVE_MB, BFE_RUSTC_GATE_LINKS (client programs linked side by side, at least 1),
# BFE_RUSTC_GATE_DIR (the token folder: on a CI runner one per job, in its RUNNER_TEMP; elsewhere one
# per user, shared by the cargo runs of that user), BFE_RUSTC_GATE_WAIT_S (the longest wait, 3600).
set -u
rustc="$1"
shift

crate=""
client_program=0
links=0
harness=0
previous=""
for argument in "$@"; do
  case "${previous}" in
    --crate-name) crate="${argument}" ;;
    --extern)
      # Every program that links the client is a large link of its own.
      case "${argument}" in bfe_client=* | bfe_client_core=*) client_program=1 ;; esac
      ;;
  esac
  case "${argument}" in
    --emit=*link*) links=1 ;;
    --test) harness=1 ;;
  esac
  previous="${argument}"
done

# Peaks measured in MB (Linux x86-64, no debug information), with some room: the UI 4,800; the
# client core's tests 3,855 and library 2,402; the client's tests 2,381 and program 2,438; a program
# that links the client 1,919 at most; the simulation's tests 4,725 and its library 2,755.
weight=0
case "${crate}:${harness}" in
  bfe_ui:*) weight=5120 ;;
  bfe_sim:1) weight=5120 ;;
  bfe_client_core:1) weight=4096 ;;
  bfe_sim:0) weight=3072 ;;
  bfe_client:* | bfe_client_core:0) weight=2560 ;;
  *) if [[ "${client_program}" == 1 ]]; then weight=2048; fi ;;
esac
# Only the macOS release packaging step sets this. Its fat LTO client and server
# peak around 5.9 and 4.9 GiB. Keep the server's full allowance with outlining.
# On a 7 GiB runner the reserve leaves two tokens, so these six jobs serialize.
if [[ "${BFE_RUSTC_GATE_PROFILE:-}" == mac-release && "${harness}" == 0 ]]; then
  case "${crate}" in
    bfe_client)
      if [[ "${CARGO_BIN_NAME:-}" == bfe-client ]]; then weight=6144; else weight=2560; fi ;;
    bfeserver) weight=5120 ;;
    bfe_ui) weight=5632 ;;
    bfe_sim) weight=4608 ;;
    bfe_client_core) weight=3072 ;;
    bfe_desktop) weight=2048 ;;
  esac
fi
# A check (clippy, the budgets) writes no machine code and needs little.
if [[ "${links}" != 1 ]]; then
  exec "${rustc}" "$@"
fi

# The ARM64 Linux runner spends many minutes in GNU ld on test binaries.
# Ask the system compiler driver to use the pinned Rust toolchain's LLD for
# every test binary (not only the memory-gated ones), keeping the normal
# linker for shipped programs and the memory gate for both linkers.
if [[ "${harness}" == 1 && "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == ARM64 ]]; then
  # With both Cargo wrappers active, the workspace wrapper precedes rustc.
  compiler="${rustc}"
  if [[ -x "${1:-}" ]]; then compiler="$1"; fi
  sysroot="$("${compiler}" --print sysroot)" || exit 1
  lld="${sysroot}/lib/rustlib/aarch64-unknown-linux-gnu/bin/gcc-ld"
  if [[ -x "${lld}/ld.lld" ]]; then
    set -- "$@" -C "link-arg=-B${lld}/" -C link-arg=-fuse-ld=lld
  fi
fi

if [[ "${weight}" == 0 ]]; then
  exec "${rustc}" "$@"
fi
large_link=0
case "${crate}" in
  bfe_client | bfe_client_core | bfe_ui | bfe_sim) ;;
  *) large_link="${client_program}" ;;
esac

# The memory this build may use, in MB: the smallest control group limit above this process, or
# the machine's memory.
memory_mb() {
  local total="" limit group path
  if [[ -r /proc/meminfo ]]; then
    total="$(awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo)"
    group="$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)"
    path="/sys/fs/cgroup${group}"
    while [[ -n "${group}" && "${path}" == /sys/fs/cgroup* ]]; do
      if [[ -r "${path}/memory.max" ]]; then
        limit="$(cat "${path}/memory.max")"
        if [[ "${limit}" =~ ^[0-9]+$ ]] && (( limit / 1048576 < total )); then
          total=$((limit / 1048576))
        fi
      fi
      [[ "${path}" == /sys/fs/cgroup ]] && break
      path="${path%/*}"
    done
  else
    total="$(($(sysctl -n hw.memsize) / 1048576))"
  fi
  echo "${total}"
}

if [[ -n "${BFE_RUSTC_GATE_MB:-}" ]]; then
  budget="${BFE_RUSTC_GATE_MB}"
else
  memory="$(memory_mb)"
  # The system, cargo and the small compiles beside the large ones: a quarter, at least 5 GB.
  reserve="${BFE_RUSTC_GATE_RESERVE_MB:-$((memory / 4 > 5120 ? memory / 4 : 5120))}"
  budget=$((memory - reserve))
fi
link_cap="${BFE_RUSTC_GATE_LINKS:-2}"
wait_s="${BFE_RUSTC_GATE_WAIT_S:-3600}"
if ! [[ "${budget}" =~ ^-?[0-9]+$ && "${link_cap}" =~ ^[0-9]+$ && "${wait_s}" =~ ^[0-9]+$ ]] ||
  (( link_cap < 1 || wait_s < 1 )); then
  echo "rustc-gate: BFE_RUSTC_GATE_MB must be a number," \
    "BFE_RUSTC_GATE_LINKS and BFE_RUSTC_GATE_WAIT_S at least 1" >&2
  exit 2
fi
tokens=$((budget / 1024))
(( tokens < 1 )) && tokens=1
need=$(((weight + 1023) / 1024))
(( need > tokens )) && need="${tokens}"
if [[ -n "${BFE_RUSTC_GATE_DIR:-}" ]]; then
  gate="${BFE_RUSTC_GATE_DIR}"
elif [[ -n "${RUNNER_TEMP:-}" ]]; then
  gate="${RUNNER_TEMP}/bfe-rustc-gate"
else
  gate="${TMPDIR:-/tmp}/bfe-rustc-gate-$(id -u)"
fi

# Python's fcntl gives the same advisory locks on Linux and macOS (flock(1) is not on macOS).
exec python3 -c '
import fcntl, os, signal, sys, time
gate = sys.argv[1]
tokens, need, link_cap, large_link, wait_s = map(int, sys.argv[2:7])
command = sys.argv[7:]
deadline = time.monotonic() + wait_s
class Expired(Exception):
    pass
def expire(*_):
    raise Expired()
def give_up(what, held):
    sys.exit("rustc-gate: %s: waited %d s for %s; still held: %s. A program started by an earlier "
             "compiler may have kept them: find it with fuser or lsof on those files." % (
                 gate, wait_s, what, ", ".join(held)))
try:
    os.makedirs(gate, mode=0o700, exist_ok=True)
    admission = os.open(os.path.join(gate, "admission"), os.O_RDWR | os.O_CREAT, 0o600)
    # Wait for admission in the kernel, as before; the timer ends that wait.
    signal.signal(signal.SIGALRM, expire)
    original = signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGALRM})
    signal.setitimer(signal.ITIMER_REAL, wait_s)
    try:
        fcntl.flock(admission, fcntl.LOCK_EX)
    except Expired:
        give_up("admission", ["admission"])
    finally:
        # A timer still running would survive the exec and end the compiler.
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.pthread_sigmask(signal.SIG_SETMASK, original)
    def take(prefix, count, wanted):
        held = set()
        while len(held) < wanted:
            for i in range(count):
                if i in held:
                    continue
                fd = os.open(os.path.join(gate, "%s-%d" % (prefix, i)), os.O_RDWR | os.O_CREAT, 0o600)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    os.close(fd)
                    continue
                os.set_inheritable(fd, True)
                held.add(i)
                if len(held) == wanted:
                    return
            # The compilers holding the rest free them when they end. Nobody else is admitted
            # meanwhile, so the room taken so far stays with this step.
            if time.monotonic() >= deadline:
                give_up("%d %s file(s) of %d" % (wanted, prefix, count),
                        ["%s-%d" % (prefix, i) for i in range(count) if i not in held])
            time.sleep(0.25)
    if large_link:
        take("link", link_cap, 1)
    take("token", tokens, need)
    os.close(admission)
except OSError as error:
    sys.exit("rustc-gate: %s: %s" % (gate, error))
os.execvp(command[0], command)
' "${gate}" "${tokens}" "${need}" "${link_cap}" "${large_link}" "${wait_s}" "${rustc}" "$@"
