## Summary

- **What changed and why:**
- **Related issue(s):** Closes #

## Invariants check

> If this PR intentionally changes any rule in `docs/invariants.md` or moves any 2004 battle digest in `build/ci/released-battles.json`, state that here at the top for maintainer review.

- [ ] No invariant in `docs/invariants.md` is broken (or the exception is stated above).

## How this was tested

- Commands run (for example `bash build/ci/check-generated.sh`, `BFE_POLICY_BASE=origin/main bash build/ci/policy.sh`, `bash build/ci/linux.sh`):
- Maps, eras and modes tested with your own prepared copy (if applicable):
- Visual, HUD, audio or feel changes: attach before/after screenshots or short clips (beside the original game when fixing Classic fidelity).

## Contributor checklist

- [ ] No original game files, extracted assets, hardcoded game data tables, or code/notes from the original executables are included.
- [ ] Generated files match their schemas and shaders (`bash build/ci/check-generated.sh`).
- [ ] Policy and budget checks pass (`BFE_POLICY_BASE=origin/main bash build/ci/policy.sh`): no new `unsafe`, no new 64-bit integers (`u64`/`i64`/`u128`/`i128`/64-bit atomics), no game files.
- [ ] The quick check passes (`bash build/ci/quick.sh`: it tests only the crates you changed). CI runs the full suite on every platform, so you do not need to run it yourself or repeat it each time `main` moves. New behaviour is covered by tests on synthetic data (tests needing game data are `#[ignore]`).
- [ ] If 2004 simulation behaviour could be affected, released-battle digests were checked (`build/ci/released-battles.sh`).
- [ ] Public-facing text distinguishes implemented features from planned items, uses no em dashes, and commits carry no coding-assistant or co-author trailers.
- [ ] I confirm I have the right to license this contribution under `GPL-3.0-only` (`LICENSE`).
