## Summary

- **What changed and why:**
- **Related issue(s):** Closes #

## Invariants check

> If this PR intentionally changes any rule in `docs/invariants.md` or moves any 2004 battle digest in `build/ci/released-battles.json`, state that here at the top for maintainer review.

- [ ] No invariant in `docs/invariants.md` is broken (or the exception is stated above).

## How this was tested

- Commands run (for example `bash build/ci/quick.sh`, or a `build/ci/focus.py` test):
- Maps, eras and modes tested with your own prepared copy (if applicable):
- Visual, HUD, audio or feel changes: attach before/after screenshots or short clips (beside the original game when fixing Classic fidelity).

## Contributor checklist

- [ ] No original game files, extracted assets, hardcoded game data tables, or code/notes from the original executables are included.
- [ ] The quick check passes after the change (`bash build/ci/quick.sh`). It is a partial check: the policy checks (no new `unsafe`, no new 64-bit integers (`u64`/`i64`/`u128`/`i128`/64-bit atomics), no game files), the generated files, Clippy and the budgets of the crates I edited, and the tests of the crates I changed or that are known to read a file I changed. Code I know it cannot see (a path worked out at run time) I tested myself. Tests that need game data are `#[ignore]`; any I ran with `build/ci/data-tests.py` are named in the description. CONTRIBUTING.md says what CI runs on each platform.
- [ ] If 2004 simulation behaviour could be affected, released-battle digests were checked (`build/ci/released-battles.sh`).
- [ ] Public-facing text distinguishes implemented features from planned items, uses no em dashes, and commits carry no coding-assistant or co-author trailers.
- [ ] I confirm I have the right to license this contribution under `GPL-3.0-only` (`LICENSE`).
