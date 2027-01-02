#!/usr/bin/env bash
# Two crates' tests read a page under docs/: bfe-desktop checks the player guide
# (docs/MODS.md) against its mod list, and bfe-parity checks that docs/parity.md was made
# by the current parity harness. ci.yml skips a change of documentation only, so for such
# a change that edits either page the repository policy job runs these two tests here, and
# a manual run always. Compares with build/ci/policy-base.sh's commit. Run from anywhere: bash build/ci/page-tests.sh
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
base="$(bash build/ci/policy-base.sh)"
if [[ "${GITHUB_EVENT_NAME:-}" == workflow_dispatch || "${base}" == "$(git rev-parse HEAD)" ]]; then
  # A manual run, or a checkout with no earlier commit to compare with: both tests.
  echo "==> Page tests: no change to compare with, so both run"
else
  # NUL-separated: Git quotes a path with other than plain ASCII in its line form.
  list="$(mktemp)"
  trap 'rm -f "${list}"' EXIT
  git diff --no-renames --name-only -z "${base}" HEAD >"${list}"
  documentation_only=1 page=0
  while IFS= read -r -d '' path; do
    case "${path}" in docs/MODS.md | docs/parity.md) page=1 ;; esac
    # What ci.yml's paths-ignore leaves out: any .md file, docs/ and LICENSE.
    case "${path}" in *.md | docs/* | LICENSE) ;; *) documentation_only=0 ;; esac
  done <"${list}"
  if [[ "${documentation_only}" == 0 ]]; then
    echo "==> Page tests: not a change of documentation only, ci.yml runs them"
    exit 0
  fi
  if [[ "${page}" == 0 ]]; then
    echo "==> Page tests: neither docs/MODS.md nor docs/parity.md changed"
    exit 0
  fi
fi
guide="mods::catalogue::tests::the_remaster_file_page_matches_the_guide_and_can_change_online"
page="the_committed_parity_page_was_made_by_this_harness"
echo "==> Page tests: ${guide} and ${page}"
output="$(cargo test --manifest-path rust/Cargo.toml --locked -p bfe-desktop -p bfe-parity --lib --test page \
  -- --exact "${guide}" "${page}" 2>&1)" || { printf '%s\n' "${output}"; exit 1; }
printf '%s\n' "${output}"
for name in "${guide}" "${page}"; do
  if ! grep -Fqx "test ${name} ... ok" <<<"${output}"; then
    echo "error: ${name} did not run" >&2
    exit 1
  fi
done
