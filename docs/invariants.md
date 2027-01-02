# Invariants

These are the rules a change must never break. Read them, and the
[crate map](crate-map.md), before you change code. Each rule says why it
exists, what enforces it today (a test, lint or CI step you can run) and how to
check your change against it.

A pull request that has to break one of these rules is a decision for the
maintainer, not a review comment: say so at the top of the description.

Commands below run from `rust/` unless they say otherwise. Tests marked
"needs prepared data" are `#[ignore]` tests: set `BFE_CONTENT_DIR` to data
prepared from your own copy of the game and pass `-- --ignored --nocapture`.

## 1. The simulation runs at a fixed 60 Hz, and drawing never changes a battle

**Rule.** Every battle, in Instant Action and online, advances in fixed steps
of 1/60 s. The frame rate, the frame limit, the display, the graphics preset
and every video, audio or interface setting change only what is drawn and
heard, never what happens in the battle.

**Why.** Two players with different computers must play the same battle, a
replay must play back the same way, and the digests in rule 2 only mean
something if the battle does not depend on the machine it was drawn on.

**Enforced today.**

- The step is a constant: `STEP = 1.0 / 60.0` with at most `MAX_STEPS = 8`
  catch-up steps per frame in `rust/bfe-client-core/src/host.rs`; the Instant
  Action world runs on its own thread (`rust/bfe-client-core/src/local/thread.rs`);
  `bfeserver` ticks every `16_666_667` ns
  (`rust/bfe-server/src/local_server.rs`, `TICK_DURATION`). The display gets
  only the fraction between two steps (`present(alpha)`).
- The test `host_steps_before_presentation_and_drops_pause_backlog`
  (`rust/bfe-client/tests/host.rs`) checks that a frame runs its due steps
  before drawing, passes the remainder to presentation and never replays a
  paused backlog.
- The options schema marks the simulation rate `fixed`
  (`rust/bfe-interface/src/options.rs`).
- The crate graph: `sim` does not depend on `bfe-render`, `bfe-interface`,
  `bfe-client` or the settings files ([crate-map.md](crate-map.md)), and the
  presentation, environment and audio crates read published state and never
  write simulation state.

**How to check a change.** If your change touches anything between input and
the world step, or adds a setting, run the world digest test (rule 2) before
and after it. If you need the battle to know about a setting, it is not a
presentation setting: it is a battle option chosen by the authority (rule 3)
and part of what the digest covers.

## 2. A battle computes the same bits on every machine

**Rule.** The simulation gives identical results, bit for bit, on Windows,
Linux and macOS, on x86_64 and ARM64, in debug and release builds. In the
simulation and in anything whose result reaches it (content loading, pose
sampling, the 2005 script runtime, prepared data):

- transcendental functions come from `rust/v8math`, never from Rust's own
  `f64::sin`, `cos`, `tan`, `atan2`, `exp`, `ln`, `powf`, `powi`, `hypot` and
  the rest, whose last bits differ by platform;
- `min`, `max` and rounding follow the simulation's rules (`jsrt::js_min`,
  `jsrt::js_max`, `v8math::round`), not `f64::min`, `f64::max` or
  `f64::round`;
- no fused multiply-add (`mul_add`) outside `v8math`'s power function, which
  uses it on purpose;
- iteration order never depends on hashing: anything iterated in a way that
  reaches the battle or the wire is a `Vec`, a `BTreeMap` or a `BTreeSet`; a
  `HashMap` or `HashSet` is used only for keyed lookups;
- randomness comes from the battle's seeded streams (`jsrt::rng` and the
  simulation's own generators), and time from the tick count, never from the
  wall clock or the operating system. In dedicated play the authenticated
  transport supplies each joining player with a private simulation seed.
  It stays server-side. A reproducible test must supply the same join seeds
  as well as the same battle seed and commands.
- the preparation tools use `tools/portable_math.py` for `sin`, `cos` and
  `atan2`, because their output is fingerprinted and compared between a
  player and a server.

**Why.** Online play predicts on the client and corrects from the server, and
a mismatch shows as rubber-banding or worse. Digests compare whole battles
between builds; they only work if the same build always gives the same bits.

**Enforced today.**

- `rust/sim/clippy.toml` disallows the platform functions listed above. The
  modules `rust/sim/src/movement/soldier/swbf2.rs` and
  `rust/sim/src/combat/powers/mod.rs` deny the lint, and CI fails on it there:
  the step "Battlefront II infantry determinism lint" in `build/ci/linux.sh`
  runs `cargo clippy -p sim --all-targets` with those denials.
- `#![forbid(unsafe_code)]` crates `v8math`, `jsrt` and `three` hold the
  portable arithmetic, tested against reference bit patterns
  (`cargo test --release -p v8math`).
- The cross-architecture gate `rust/sim/tests/arm64_determinism.rs` steps a
  scenario without game files and compares a SHA-256 of every published byte
  with the committed x86_64 value. CI's `linux-arm64` job runs it first
  (`build/ci/linux-arm64.sh`), then the whole test suite on ARM64.
- `bfe-script` runs its tests in release as well as debug in CI
  (`build/ci/linux.sh`, step 3b), so the optimizer cannot change a script's
  result.
- `tests/test_portable_math.py` checks the tools' portable functions
  (`python3 build/ci/python-tests.py`, in CI).
- The world digest test `rust/bfe-client/tests/world_digest.rs` (needs
  prepared data) runs fixed-seed battles without a window and prints a
  running digest of every publication. Two builds that print the same digests
  computed the same battle. `BFE_DIGEST_MAPS`, `BFE_DIGEST_TICKS`,
  `BFE_DIGEST_SEED` and `BFE_DIGEST_BOTS` choose the battles; the defaults are
  `nab2`, `tat2` and `hot1:all` for 3,600 ticks.
- `tools/world-hash-matrix.txt` lists the standing set of battles; the
  admission test `rust/sim/tests/sim_suite/admit_fleet.rs` loads each one when
  `BFE_CONTENT_DIR` is set.

**What a digest change means.** If your change moves the digest of a battle
that players already have, it changed how that battle plays. That needs the
maintainer's decision. If it is accepted, it also needs a new simulation
revision: raise `simulation` (`bfe-sim-N`) in
`rust/sim/schema/transport-layout.json`, run `cargo xtask transport-schema`,
and describe the revision under "Simulation revisions" in
[network-contract.md](network-contract.md), so that clients and servers of
different revisions refuse each other cleanly instead of disagreeing in a
match (rule 4). A change meant to be a pure refactor must leave every digest
unchanged.

**How to check a change.** Run `cargo clippy -p sim --all-targets` and read
any `disallowed_methods` warning in the code you touched. Run
`cargo test -p sim --test arm64_determinism`. With prepared data, run
`cargo test --release -p bfe-client --test world_digest -- --ignored --nocapture`
on your base and on your change, for both games' battles you touched, and
compare the digests.

## 3. The server owns the battle

**Rule.** One authority runs the battle: `bfeserver` online, the local world
thread in Instant Action, through the same pipeline. A client decides only:

- its own input: held keys, look and mouse totals, action and fire edges,
  spawn-screen and squad choices, and view preferences (the `ClientCommand`
  record, `rust/bfe-client-core/src/generated_input.rs`, has no field for a
  position, a hit, damage, ammunition or a score);
- what it shows: its predicted own soldier or vehicle, everyone else
  interpolated between snapshots, sound, HUD and menus.

The authority decides everything else: movement results, hits and damage,
ammunition, deaths and spawns, command posts, scores, mission script results
and who wins. Prediction replays the client's unacknowledged commands on top
of the last authoritative state with the same rules
(`rust/sim/src/prediction/`, `rust/sim/src/client/`); only a matching
authoritative state releases replay history, and a correction always wins.

**Why.** It keeps every player in the same battle and is most of the
anti-cheat: a modified client can only send commands, and the server
validates them ([MULTIPLAYER.md](../MULTIPLAYER.md), "Netcode" and
"Security").

**Enforced today.**

- The input formats carry commands only (above); the server's mailboxes
  reject duplicates, stale lives and malformed payloads, and
  `rust/bfe-server/src/game_session.rs` limits each player to 75 inputs per
  second (burst 360).
- `rust/bfe-server/tests/server_suite/input_corpus.rs` (`released_input_decoder_corpus`)
  checks that the 2004 decoder accepts, rejects and reads exactly what the
  released one did.
- `rust/bfe-server/tests/inbound_limit.rs` exercises both games over real
  sockets. A sustained flood closes the offending session while another plays.
- The [dedicated server fair play fix](dedicated-fair-play.md) in `bfe-sim-48`
  changes 2004 dedicated action settlement, traffic limits and private
  publication. Offline 2004 digests must still match. Run
  `build/ci/fair-play.sh` for adversarial inputs, receiver baselines, evidence
  handling and the prepared-content checks.
- `rust/sim/tests/sim_suite/fuzz_2005_records.rs` and
  `rust/sim/tests/sim_suite/wire_record_checks.rs` fuzz and check every 2005 record
  reader; none may panic, and nothing is stored before it is checked.
- Instant Action and online share one pipeline by design: the local thread
  publishes through the same publisher and receiver as a server
  ([native-client.md](native-client.md)).

**How to check a change.** If a client could gain anything by sending a
different value, the value belongs to the authority. Do not add a field that
lets a client state a result; add a command and let the authority work out
the result. Run the `bfe-server` and `sim` tests.

## 4. Versions are checked on the wire, and updates need no manual step

**Rule.** A client and a server agree on the network contract before a
session starts: `protocol`, `profile` and `simulation`
(`rust/sim/schema/transport-layout.json`, generated into
`rust/bfe-transport/src/layout.rs`). A mismatch is refused in the handshake
with a message that says which side must update. Inside a 2005 match, each
2005 record kind carries a revision (`rust/sim/src/wire/revisions.rs`), and
content is compared per battle by its fingerprint. What changes when:

| What | Raise it when | On a mismatch |
| --- | --- | --- |
| `protocol` | a 2004 format or the framing both games share changes | the join is refused with "update required" |
| `simulation` (`bfe-sim-N`) | a rule the client predicts changes, or a released battle's digest moves (rule 2) | the same |
| a 2005 record revision | a 2005 format or predicted 2005 rule changes | that match alone refuses the client; the server's other battles are unaffected |
| a content generation (`tools/content-version.json`) | preparation writes different output | the app and the server rebuild that part of their prepared data on their next start |

No update may need a manual step from a player or a server operator: the app
updates itself at start ([desktop-updates.md](desktop-updates.md)), stale
prepared data is rebuilt from the installed game, existing settings and
configuration keep working, and a server set up with the updater follows the
release channel ([server-updates.md](server-updates.md)).

**Why.** Previews ship often. Players and community servers update at
different times, and a half-compatible pair would desync inside a match
instead of refusing at the door.

**Enforced today.**

- `rust/bfe-server/src/network_contract.rs` validates the contract before a
  server advertises a playable world;
  `wire_contract_accepts_only_integral_schema_versions_in_range`
  (`rust/bfe-server/tests/server_tests.rs`).
- `version_refusal_says_which_side_is_behind`
  (`rust/bfe-client-core/src/online/info.rs`).
- `cargo xtask check` (CI: `build/ci/check-generated.sh`) fails when the
  generated contract differs from its schema.
- Released-format tests keep the 2004 wire as it was:
  `rust/sim/tests/sim_suite/wire_legacy_bytes.rs`,
  `rust/sim/tests/sim_suite/wire_released_receiver.rs`,
  `rust/bfe-client/tests/client_suite/released_discovery.rs` and
  `rust/bfe-server/tests/server_suite/input_corpus.rs`, all compared with output captured
  from the released build.
- `prepare_checks_whether_prepared_content_matches_current_importer_versions`
  and `startup_content_resolves_menu_confirm_prepare_and_outdated_modes`
  (`rust/bfe-desktop/tests/desktop_suite.rs`) cover the automatic rebuild of
  outdated prepared data.
- The package smoke workflow (`.github/workflows/ci.yml`, run by hand with a
  release's packages) installs the new Windows installer over an older
  release as well as on a clean machine.

**How to check a change.** Ask which row of the table your change falls in.
If it changes a format either side reads, add a test that a peer of the
other revision is refused cleanly, and raise the version in the same pull
request. If it changes what preparation writes, raise the matching content
generation. If it renames or moves a setting or a configuration key, keep
reading the old one.

## 5. The released 2004 game does not change behind 2005 work

**Rule.** Work on Battlefront II leaves Battlefront (2004) exactly as
released: the same battles, digests, sounds, wire bytes, content fingerprint,
prepared data layout and saved files. The family dispatch rule keeps it so:
where a released function exists, it stays as it is, and the 2005 behaviour
is a new function beside it, chosen by `GameFamily`
(`rust/bfe-family`). For example, `Battle::load_for_family`
(`rust/content/src/battle.rs`) and `fingerprint::hash_for_family`
(`rust/bfe-content-admission/src/fingerprint.rs`) call the released
`Battle::load` and `hash` unchanged for `swbf1` and take a separate path for
`swbf2`. 2004 prepared data stays where released builds keep it; 2005 data
lives in its own `swbf2/.content` folder ([battlefront-ii.md](battlefront-ii.md),
"Protecting the 2004 game").

A real bug in the 2004 game may be fixed, but only as its own named change
with its own test, never as a side effect.

**Why.** The 2004 game is what players have been playing; Battlefront II
support must not cost them their game.

**Enforced today.**

- Golden tests compare 2004 behaviour with outputs captured from the released
  build: `every_2004_entry_keeps_the_released_host_browser_and_playlist_answers`
  and `a_released_player_settings_file_reads_and_saves_byte_for_byte`
  (`rust/bfe-client/tests/client_suite/family_golden.rs`),
  `every_2004_entry_keeps_the_released_query_menu_answer_and_admission`
  (`rust/bfe-server/tests/server_suite/family_golden.rs`),
  `released_command_functions_keep_their_outputs`
  (`rust/sim/tests/sim_suite/released_command_corpus.rs`) and the wire tests of rule 4.
  The captured outputs are in `rust/bfe-family/tests/fixtures/`.
- The world digest test (rule 2) on 2004 battles.
- `bfe-test-gate` keeps the test-only gate out of shipped binaries
  (`build/ci/check-release-gate.sh`, run in CI).

**How to check a change.** If you touch a function a 2004 battle calls, the
2004 path must be byte for byte the code that was there, or the change must
be a named 2004 fix. Run the golden tests above, and with prepared 2004 data
run the world digest test on your base and your change: every 2004 digest
must match.

## 6. No game files in the repository

**Rule.** Nothing from the original games, and nothing derived from them, is
committed: no archives, textures, models, sounds, movies, localized text,
scripts, prepared data or dumps of any of these, and no code or text taken
from the games' executables. Game data stays in the ignored folders
(`data/game/`, `extract/`, `public/maps`, `public/sides`, `public/common`,
`public/audio`); the app prepares it on the player's own computer. Game
values (damage, speeds, timings) are read from the player's files at
preparation, never written into the code.

**Why.** The project distributes only its own code. Players bring their own
copies of the games.

**Enforced today.** `.gitignore` covers the data folders, and review checks
every pull request ([CONTRIBUTING.md](../CONTRIBUTING.md)). Test fixtures are
synthetic, or outputs of this project's own released builds over made-up
inputs. The Python tool tests read no game files (`build/ci/python-tests.py`).

**How to check a change.** `git diff --stat` before you commit: no binary
file, no file under the data folders, no large table of numbers copied from
the game. A test that needs real data is an `#[ignore]` test that reads
`BFE_CONTENT_DIR`.

## 7. No `unsafe` and no new 64-bit integers in new code

**Rule.** New code adds no `unsafe` blocks, functions or impls, and no new
`u64`, `i64`, `u128`, `i128` or 64-bit atomic types. `f64` is fine. Use the
32-bit types the code already has for ticks, counters and ids; for a digest,
seed or bit set that needs 64 bits, use `bfe_wide::Wide` and `bfe_wide::Fnv`.
Where an existing interface takes a 64-bit value, pass it through without
widening anything else.

The two desktop GPU bindings have a one-time, file-scoped exception.
`bfe-metalfx` uses 11 `unsafe` tokens for Metal and Objective-C interop.
`bfe-xess` uses 46 for Vulkan device and queue access, dispatch, and the
Intel ABI, including function pointer declarations. The [reviewed file
limits](../build/ci/gpu_bindings.py) allow none in public entry points,
tests or new files. Both packages have zero wide integer allowance. The
ordinary per-package budget can only decrease after introduction.
The shared renderer, upscaling interface and FSR have no such exception.

**Why.** Safe Rust keeps memory errors out of the game and the server, and
32-bit arithmetic keeps results the same everywhere. The existing tree still
has both: `unsafe` at the OpenGL, windowing, operating system and allocator
boundaries, in the `basis-transcode` foreign-code boundary, and in some
simulation and presentation code (access to the collision world's global
state, byte views of word buffers), and 64-bit integers in most crates. New
code does not add to them, and removing existing uses is welcome as its own
change.

**Enforced today.** `#![forbid(unsafe_code)]` in `v8math`, `jsrt`, `three`,
`bfe-wide` and `bfe-script`. Everywhere else, review, with the check below.

**How to check a change.** From the repository root:

```bash
git diff origin/main...HEAD -- rust | grep '^+' \
  | grep -nE '\bunsafe\b|\b[ui](64|128)\b|Atomic[UI]64'
```

It must print nothing.

## 8. No allocation per tick or per frame on hot paths

**Rule.** After a battle is admitted and warmed up, the world tick, snapshot
publication and decoding, prediction, presentation and per-frame UI do not
allocate on the heap. Storage is reserved at admission and reused; when a
reservation is full, the code refuses or drops in a defined way rather than
growing.

**Why.** Allocation in a 60 Hz loop costs time at unpredictable moments and
shows up as hitches, on the server for every player at once.

**Enforced today.** Allocation-counting tests, which install the shared
counting allocator (`rust/bfe-test-alloc`) or one of their own and run in CI
with their crates' tests, among them:

- simulation: `warm_scoring_ticks_and_visible_hud_timer_perform_zero_allocations`
  (`rust/sim/tests/script_allocations.rs`),
  `hot_path_zero_alloc_and_deterministic_replay_digest`
  (`rust/sim/tests/swbf2_combo_zero_alloc.rs`),
  `routing_and_large_group_toggles_do_not_allocate`
  (`rust/sim/tests/ai_nav_swbf2_alloc.rs`),
  `rejected_infantry_steps_allocate_no_slot_or_heap_storage`
  (`rust/sim/tests/leaf_owners.rs`), and the counts in
  `rust/sim/tests/space_battles.rs`;
- client and server: `paused_publication_burst_keeps_newest_records_without_allocating`
  and `full_input_bursts_remain_bounded_without_allocating_after_admission`
  (`rust/bfe-client/tests/local_runtime.rs`),
  `online_space_receive_publish_and_predict_allocate_nothing`
  (`rust/bfe-client/tests/online.rs`),
  `pilot_record_adds_zero_allocations_in_server_decoder`
  (`rust/bfe-server/tests/pilot_alloc.rs`);
- drawing and UI: `browser_rows_cost_no_allocation_per_frame`
  (`rust/bfe-client/tests/ui_zero_alloc.rs`),
  `screen_moves_cost_no_allocation_per_frame`
  (`rust/bfe-client/tests/menu_motion_alloc.rs`), and the frame tests in
  `rust/bfe-presentation/tests/` and `rust/bfe-render/tests/`.

**How to check a change.** If you add work to a per-tick or per-frame path,
add or extend an allocation test for it with `bfe_test_alloc`
(`measure_thread` around the warm loop, expecting zero), and run the
crate's tests.

## 9. Saved files stay byte identical until the player changes something

**Rule.** Loading and saving the player's settings, the desktop settings and
the profile without a change writes back exactly the bytes that were there, including keys this build does not know and keys a
released build wrote. A setting is saved when the player changes it. New
values go under new keys (the 2005 game's under `games`), never into the
meaning of an existing key. A file that cannot be read is kept as a backup
before anything replaces it (`rust/bfe-storage`).

**Why.** Players move between versions, and between a new client and an older
one. A save that rewrites or drops what it does not understand loses their
settings.

**Enforced today.**

- `a_released_player_settings_file_reads_and_saves_byte_for_byte`
  (`rust/bfe-client/tests/client_suite/family_golden.rs`), against a settings file the
  released build wrote.
- `settings_golden_bytes_and_games_extra_match_released_behavior`
  (`rust/bfe-desktop/tests/released_parity.rs`), the desktop settings against
  the released build's bytes, with unusual `games` values.
- `saving_after_a_failed_read_keeps_the_original_profile_bytes` and the other
  tests in `rust/bfe-client/tests/client_suite/settings_saves.rs`.

**How to check a change.** If you add a setting, add it to the golden round
trip and check that a file without it loads, saves and comes back unchanged.
Run the tests above.

## 10. Classic matches the original; Enhanced is an option that never changes the rules

**Rule.** Classic is the original game's behaviour, quirks included: for each
game, what that game does, measured against it. Enhanced is an option beside
Classic and never changes the game's rules (weapon and vehicle values,
damage, scoring, mission scripts, the 60 Hz step):

- Enhanced sound and Enhanced picture options are presentation (rule 1): they
  change what is heard and drawn, never the battle.
- Enhanced AI is a battle option chosen by the authority before the battle
  starts. It changes only the bots' decisions
  ([ai-enhanced.md](ai-enhanced.md)), and a Classic battle with a given seed
  plays exactly as it did before Enhanced existed.

**Why.** Players come for the games as they were. Additions are welcome only
as choices that leave the original intact.

**Enforced today.**

- The crate graph of rule 1, and the released-build golden tests of rule 5.
- Classic AI against released behaviour: `released_command_functions_keep_their_outputs`
  (`rust/sim/tests/sim_suite/released_command_corpus.rs`), and whole-battle comparison
  with the world digest test (`BFE_DIGEST_BOTS=classic,medium`, the default,
  or `enhanced,hard` and so on).
- Classic sound: the fixed-seed audio regression harness
  `rust/bfe-client/tests/client_suite/audio_regression.rs` (needs prepared data).

**How to check a change.** If your change is visible in Classic, show what
the original game does (its own data or a capture of it) and that the change
matches. If it is an Enhanced addition, check that the Classic digests do not
move.
