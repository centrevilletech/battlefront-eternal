#!/usr/bin/env bash
# A short, partial check before pushing a branch: the checks that need no full build, and the tests
# of the crates the branch changes. A code pull request gets the rest in CI.
#
#   bash build/ci/quick.sh [--parallel] [--all-budgets] [BASE]
#
# BASE is the commit to compare with (default: where the branch left origin/main). Runs:
#   - the repository policy (game files, the unsafe and 64-bit budget, the released battle table),
#     with the tests of the policy checks when build/, .github/ or a toolchain pin changed
#   - the generated Rust files against their generators (cargo xtask check)
#   - Clippy with -D warnings on the changed crates of the strict list in build/ci/linux.sh, and
#     the simulation's floating-point lint when sim changed
#   - the Clippy budget and the determinism budget of the edited crates; --all-budgets measures
#     every crate that builds with a changed crate (build/ci/quick_select.py), as CI does, and a
#     change to a budget or its tools measures all of them. It names the budgets left to CI.
#   - the tests of the changed crates and of the crates that read a changed file
#     (build/ci/quick_select.py INPUTS), and the release tests of bfe-script; a change to the menus
#     or a language runs the layout tests and the client's translation tests, and fails if they
#     did not run. A file it cannot place tests every crate, and says which file it was.
#   - the Python tests when a Python file changed
# It builds with the pinned compiler (rust/rust-toolchain.toml) and the workspace's own profiles,
# as plain cargo and build/ci/focus.py do, in one target folder, one step after another. On a
# machine with many cores and much memory, --parallel builds the budgets in a folder of their
# own beside the tests. What it leaves to CI is printed at the end. A change of rust/Cargo.toml,
# a crate's Cargo.toml, rust/Cargo.lock, the toolchain or a patched crate tests every crate: that is
# the whole of CI's Linux tests, not a quick check.
set -euo pipefail

parallel=0 all_budgets=()
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --parallel) parallel=1 ;;
    --all-budgets) all_budgets=(--all-budgets) ;;
    *) echo "error: unknown option $1 (--parallel, --all-budgets)" >&2; exit 2 ;;
  esac
  shift
done

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${repo_root}"
manifest="rust/Cargo.toml"

# The pinned compiler for every command below, wherever it runs: rustup reads
# rust/rust-toolchain.toml only inside rust/, and this script runs cargo from the root.
pin="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust/rust-toolchain.toml | head -n 1)"
export RUSTUP_TOOLCHAIN="${pin}"
# What the build needs beyond Rust, checked before anything compiles: each missing tool by name,
# and how to install it.
missing=() install=""
command -v git >/dev/null 2>&1 || missing+=("git")
command -v python3 >/dev/null 2>&1 || missing+=("python3")
case "$(uname -s)" in
  Linux)
    command -v cc >/dev/null 2>&1 || missing+=("a C compiler (cc)")
    if ! command -v pkg-config >/dev/null 2>&1; then
      missing+=("pkg-config")
    else
      for library in fontconfig alsa; do
        pkg-config --exists "${library}" || missing+=("the ${library} development files")
      done
    fi
    install="on Debian, Ubuntu or WSL2: sudo apt-get install build-essential pkg-config libfontconfig1-dev libasound2-dev"
    ;;
  Darwin)
    command -v cc >/dev/null 2>&1 || missing+=("a C compiler (cc)")
    install="xcode-select --install"
    ;;
  MINGW* | MSYS* | CYGWIN*)
    command -v cmake >/dev/null 2>&1 || missing+=("cmake")
    install="cmake comes with the Visual Studio Build Tools' C++ workload but is not on PATH: add its"
    install+=" Common7\\IDE\\CommonExtensions\\Microsoft\\CMake\\CMake\\bin folder to PATH, or run"
    install+=" winget install Kitware.CMake. The quick check itself is meant for WSL2 (CONTRIBUTING.md)"
    ;;
esac
if [[ "${#missing[@]}" -gt 0 ]]; then
  printf 'error: the build needs %s\n' "${missing[@]}" >&2
  if [[ -n "${install}" ]]; then echo "install: ${install}" >&2; fi
  exit 1
fi
if ! cargo clippy --version >/dev/null 2>&1; then
  echo "error: Rust ${pin} with Clippy is needed: rustup toolchain install ${pin} --profile minimal" \
    "--component clippy --component rustfmt" >&2
  exit 1
fi

base="${1:-}"
if [[ -z "${base}" ]]; then
  base="$(git merge-base HEAD origin/main)"
fi
base="$(git rev-parse "${base}^{commit}")"
export BFE_POLICY_BASE="${base}"
echo "quick check against ${base} with Rust ${pin}"

started=${SECONDS}
step_name=""
step_started=0
# Each step's name as it starts, and its time when the next one starts or the check ends.
step() {
  end_step
  step_name="$1"
  step_started=${SECONDS}
  echo "==> ${step_name} (at $((SECONDS - started)) s)"
}
end_step() {
  if [[ -n "${step_name}" ]]; then
    echo "<== ${step_name}: $((SECONDS - step_started)) s"
  fi
  step_name=""
}

# The strict list and the budgeted crates, read from the CI script so the two never differ.
strict="$(sed -n '/^strict_clippy_crates=(/,/^)/p;/^wave_crates=(/,/^)/p' build/ci/linux.sh | grep -E '^  [a-z0-9-]+$' | tr -d ' ')"
pre_hygiene="$(sed -n '/^pre_hygiene_crates=(/,/^)/p' build/ci/linux.sh | grep -E '^  [a-z0-9-]+$' | tr -d ' ')"

# Git paths can contain newlines. Keep them NUL-delimited until Python reads them.
# A failed pipeline in process substitution would otherwise look like an empty selection.
selection="$(
  {
    git diff --no-renames --name-only -z "${base}" HEAD &&
    git diff --no-renames --name-only -z HEAD &&
    git ls-files -z --others --exclude-standard
  } | python3 build/ci/quick_select.py --null --strict "$(echo ${strict})" --budgeted "$(echo ${pre_hygiene})" \
    ${all_budgets[@]+"${all_budgets[@]}"}
)"
if [[ "${selection}" == unchanged ]]; then
  echo "nothing changed against ${base}: the quick check tests what a branch changes, so run it after an edit"
  exit 0
fi
if [[ -z "${selection}" ]]; then
  echo "error: no answer from quick_select.py" >&2
  exit 1
fi

test_crates=() features=() required=() strict_crates=() budget_crates=() determinism_crates=()
budget_ci=() determinism_ci=()
all_crates=0 whole="" translation_alone=0 python_changed=0 policy_tests=1
fields=""
while read -r key values; do
  fields+=" ${key}"
  words=()
  if [[ -n "${values}" ]]; then read -r -a words <<<"${values}"; fi
  case "${key}" in
    all) all_crates="${values}" ;;
    whole) whole="${values}" ;;
    test) test_crates=(${words[@]+"${words[@]}"}) ;;
    features) features=(${words[@]+"${words[@]}"}) ;;
    require) required=(${words[@]+"${words[@]}"}) ;;
    translation) translation_alone="${values}" ;;
    strict) strict_crates=(${words[@]+"${words[@]}"}) ;;
    clippy-budget) budget_crates=(${words[@]+"${words[@]}"}) ;;
    determinism) determinism_crates=(${words[@]+"${words[@]}"}) ;;
    clippy-budget-ci) budget_ci=(${words[@]+"${words[@]}"}) ;;
    determinism-ci) determinism_ci=(${words[@]+"${words[@]}"}) ;;
    python) python_changed="${values}" ;;
    policy-tests) policy_tests="${values}" ;;
  esac
done <<<"${selection}"
# Each field of build/ci/quick_select.py once, in its order, and nothing else.
expected=" all whole test features require translation strict clippy-budget determinism clippy-budget-ci"
expected+=" determinism-ci python policy-tests"
if [[ "${fields}" != "${expected}" ]]; then
  echo "error: the selector's answer is incomplete or unexpected:${fields}" >&2
  exit 1
fi
if [[ "${all_crates}" == 1 ]]; then
  echo "every crate is tested: ${whole} is the workspace's configuration or a manifest, or no crate" \
    "owns it (build/ci/quick_select.py)"
fi
echo "crates to test: ${test_crates[*]:-none}${features[*]:+ (features ${features[*]})}"

step "Repository policy"
# The policy's checks read Git's index: a copy of it with every change of the working tree, added or
# not, lets them see what the commit will hold. The real index is left as it is.
policy_index="$(mktemp "${TMPDIR:-/tmp}/bfe-quick-index.XXXXXX")"
cp "$(git rev-parse --git-path index)" "${policy_index}" 2>/dev/null || true
GIT_INDEX_FILE="${policy_index}" git add -A
# The policy's own tests check the CI scripts: they run when a file they read changed.
policy_status=0
BFE_POLICY_INDEX="${policy_index}" BFE_POLICY_TOOL_TESTS="${policy_tests}" bash build/ci/policy.sh || policy_status=$?
rm -f "${policy_index}"
if [[ "${policy_status}" != 0 ]]; then exit "${policy_status}"; fi

step "Generated Rust files"
bash build/ci/check-generated.sh

if [[ "${#strict_crates[@]}" -gt 0 ]]; then
  step "Clippy -D warnings on the changed strict crates: ${strict_crates[*]}"
  clippy_args=()
  for crate in "${strict_crates[@]}"; do clippy_args+=(-p "${crate}"); done
  cargo clippy --manifest-path "${manifest}" --locked --all-targets --no-deps "${clippy_args[@]}" -- -D warnings
fi
if printf '%s\n' ${test_crates[@]+"${test_crates[@]}"} | grep -qx sim; then
  step "Battlefront II infantry determinism lint"
  cargo clippy --manifest-path "${manifest}" --locked -p sim --all-targets --no-deps \
    -- -D warnings -A clippy::all -A unused -A private_interfaces
fi

# Each budget builds in a folder of its own: run on the same crates with other lint settings, the
# two budgets and the lints above would each re-check every workspace crate the last one checked.
budget_target="${CARGO_TARGET_DIR:-${repo_root}/rust/target}"
budgets() {
  if [[ "${#budget_crates[@]}" -gt 0 ]]; then
    echo "==> Clippy budget (build/ci/clippy-budget.json): ${budget_crates[*]}"
    only=()
    for crate in "${budget_crates[@]}"; do only+=(--only "${crate}"); done
    # shellcheck disable=SC2086
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${budget_target}}/quick-clippy-budget" \
      python3 build/ci/clippy_budget.py --base "${base}" --strict "$(echo ${strict})" "${only[@]}" ${pre_hygiene}
  else
    echo "==> Clippy budget: no edited crate is in it"
  fi
  if [[ "${#determinism_crates[@]}" -gt 0 ]]; then
    echo "==> Determinism budget (build/ci/determinism-budget.json): ${determinism_crates[*]}"
    only=()
    for crate in "${determinism_crates[@]}"; do only+=(--only "${crate}"); done
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${budget_target}}/quick-determinism" \
      python3 build/ci/determinism.py --base "${base}" "${only[@]}"
  else
    echo "==> Determinism budget: no edited crate is in it"
  fi
  if [[ "${#budget_ci[@]}" -gt 0 || "${#determinism_ci[@]}" -gt 0 ]]; then
    echo "==> Budgets not measured here; CI measures all of them on a code change (--all-budgets measures them now):"
    echo "    Clippy budget: ${budget_ci[*]:-none}; determinism budget: ${determinism_ci[*]:-none}"
  fi
}

# Whether a test list (run-tests.py --write-list) holds a test of PROGRAM whose name starts NAME.
ran() {
  awk -F '\t' -v program="$2" -v name="$3" \
    '$1 == program && index($2, name) == 1 && $3 == "run" { found = 1 } END { exit !found }' "$1"
}

# The required tests and the program and name they must show in the list.
layout_program="bfe-ui test ui_suite" layout_name="menu_layout::"
translation_program="bfe-client lib bfe_client" translation_name="app::text_language::coverage::"

tests() {
  if [[ "${#test_crates[@]}" -eq 0 && "${translation_alone}" != 1 ]]; then
    echo "no crate to test"
    return 0
  fi
  list="$(mktemp "${TMPDIR:-/tmp}/bfe-quick-tests.XXXXXX")"
  status=0
  if [[ "${#test_crates[@]}" -gt 0 ]]; then
    test_args=()
    for crate in "${test_crates[@]}"; do test_args+=(-p "${crate}"); done
    if [[ "${#features[@]}" -gt 0 ]]; then test_args+=(--features "${features[*]}"); fi
    python3 build/ci/run-tests.py --write-list "${list}" -- --manifest-path "${manifest}" --locked \
      "${test_args[@]}" || status=$?
  fi
  if [[ "${status}" == 0 && "${translation_alone}" == 1 ]]; then
    echo "==> The client's translation tests"
    python3 build/ci/run-tests.py --write-list "${list}.translation" -- --manifest-path "${manifest}" --locked \
      -p bfe-client --lib -- "${translation_name}" || status=$?
    cat "${list}.translation" >>"${list}" 2>/dev/null || true
  fi
  if [[ "${status}" == 0 ]]; then
    # Each tested crate ran at least one test that is not ignored.
    for crate in ${test_crates[@]+"${test_crates[@]}"}; do
      if ! awk -F '\t' -v crate="${crate} " '$3 == "run" && index($1, crate) == 1 { found = 1 }
          END { exit !found }' "${list}"; then
        echo "error: no test of ${crate} ran that is not ignored" >&2
        status=1
      fi
    done
    for name in ${required[@]+"${required[@]}"}; do
      case "${name}" in
        generator) program="sim lib bfe_sim" test_name="gen_tests::" ;;
        layout) program="${layout_program}" test_name="${layout_name}" ;;
        translation) program="${translation_program}" test_name="${translation_name}" ;;
        *) echo "error: unknown required test ${name}" >&2; status=1; continue ;;
      esac
      if ! ran "${list}" "${program}" "${test_name}"; then
        echo "error: no ${test_name} test of ${program} ran: the ${name} tests were not built or were skipped" >&2
        status=1
      fi
    done
  fi
  rm -f "${list}" "${list}.translation"
  if [[ "${status}" == 0 ]] && printf '%s\n' ${test_crates[@]+"${test_crates[@]}"} | grep -qx bfe-script; then
    echo "==> bfe-script tests in release"
    cargo test --manifest-path "${manifest}" --locked --release -p bfe-script || status=$?
  fi
  # The build dependency must run separately from sim. Include tests added to
  # the generator crate itself as well as sim's required gen_tests:: cases.
  if [[ "${status}" == 0 ]] && printf '%s\n' ${required[@]+"${required[@]}"} | grep -qx generator; then
    cargo test --manifest-path "${manifest}" --locked -p sim-gen || status=$?
  fi
  return "${status}"
}

if [[ "${parallel}" == 1 ]]; then
  # A folder of their own for the budgets, beside the tests: the two builds then take the time of
  # the longer one, at the cost of a second set of dependencies and twice the memory.
  target="${CARGO_TARGET_DIR:-${repo_root}/rust/target}"
  budget_log="$(mktemp "${TMPDIR:-/tmp}/bfe-quick-budgets.XXXXXX")"
  trap 'rm -f "${budget_log}"' EXIT
  step "Budgets (in the background) and the tests"
  (export CARGO_TARGET_DIR="${target}/quick-budgets"; budgets) >"${budget_log}" 2>&1 &
  budgets_pid=$!
  tests_status=0
  tests || tests_status=$?
  echo "==> Tests done at $((SECONDS - started)) s, waiting for the budgets"
  budgets_status=0
  wait "${budgets_pid}" || budgets_status=$?
  cat "${budget_log}"
  if [[ "${tests_status}" != 0 || "${budgets_status}" != 0 ]]; then
    echo "error: tests exit ${tests_status}, budgets exit ${budgets_status}" >&2
    exit 1
  fi
else
  step "Budgets"
  budgets
  step "Tests"
  tests
fi

if [[ "${python_changed}" == 1 ]]; then
  step "Python tests of the preparation and packaging tools"
  python3 build/ci/python-tests.py
fi
end_step

cat <<EOF
==> The quick check's steps passed in $((SECONDS - started)) s. It is a partial check. It leaves out:
  - ignored tests, including private game data tests (run build/ci/data-tests.py separately)
  - what a crate reads through a path worked out at run time, which the selection cannot see
  - the tests of the crates this branch does not change (a change can break a crate that uses it)
  - Clippy -D warnings on unchanged strict crates, and the budgets of the crates not measured here${budget_ci[*]:+
    (Clippy budget: ${budget_ci[*]})}${determinism_ci[*]:+
    (determinism budget: ${determinism_ci[*]})}
  - the audio null-device test, the server's start and the test gate check (build/ci/linux.sh)
  - the Python tests when no Python file changed
  - Linux arm64, Windows (the crates, and the preparation tools with the installer's Python),
    the app and renderer smokes, and the macOS check of the project Mac
Before a release, by hand (it needs both games): build/first-start-matrix.sh, the start of every
kind of player with the packaged client; --quick takes about 6 minutes. When a change touches what
a battle loads or draws: build/mission-start-pass.sh, every 2005 mission started by the real client
on a library with every optional pack (about 15 minutes on a 50 core machine).
EOF
