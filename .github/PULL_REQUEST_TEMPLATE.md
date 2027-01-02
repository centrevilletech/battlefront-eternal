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
- [ ] The quick check passes after the change (`bash build/ci/quick.sh`; on a branch with no change it has nothing to check). It is a partial check: the generated-file and policy checks (no new `unsafe`, no new 64-bit integers (`u64`/`i64`/`u128`/`i128`/64-bit atomics), no game files), Clippy and the budgets over the crates the change affects, and the tests of the crates it changes or that read a file it changes. You do not need to run the full suite: CI runs it (all crates on Linux x86_64, most of them on Windows and macOS, see CONTRIBUTING.md), and you do not need to repeat it each time `main` moves. New behaviour is covered by tests on synthetic data (tests needing game data are `#[ignore]`).
- [ ] If 2004 simulation behaviour could be affected, released-battle digests were checked (`build/ci/released-battles.sh`).
- [ ] Public-facing text distinguishes implemented features from planned items, uses no em dashes, and commits carry no coding-assistant or co-author trailers.
- [ ] I confirm I have the right to license this contribution under `GPL-3.0-only` (`LICENSE`).
