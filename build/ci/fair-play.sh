#!/usr/bin/env bash
# Reproducible defensive regressions. No external directory or game server needed.
set -euo pipefail
cd "$(dirname "$0")/../../rust"
export BFE_FAIR_PLAY_CASES="${BFE_FAIR_PLAY_CASES:-1000000}"
export BFE_INPUT_STEPS="${BFE_INPUT_STEPS:-12000}"

cargo xtask transport-schema --check
cargo test --locked -p bfe-transport
cargo test --locked -p sim --lib -- players::fair_play wire::
cargo test --locked -p sim --test combat_history
cargo test --locked -p sim --test sim_suite -- fuzz_2005_records:: wire_record_checks::
# The regular socket suite uses its own generated content and mock services.
env -u BFE_CONTENT_DIR -u BFE_SWBF2_PREPARED cargo test --locked -p bfe-server \
    --lib --test inbound_limit --test player_reports --test local_moderation --test server_tests
env -u BFE_CONTENT_DIR -u BFE_SWBF2_PREPARED cargo test --locked -p bfe-server \
    --test server_suite -- input_corpus::
cargo test --locked -p bfe-server --test server_suite -- received_input:: --nocapture --test-threads=1

if [[ -n "${BFE_CONTENT_DIR:-}" ]]; then
    cargo test --locked -p bfe-server --test server_suite -- --ignored --exact \
        received_input::a_2004_battle_survives_hostile_input --nocapture --test-threads=1
    cargo test --locked -p bfe-server --test server_tests -- sixty_four_concurrent_clients
    cargo test --locked -p bfe-server --test server_tests -- --ignored --exact \
        ten_minute_eight_bot_battle_with_four_native_clients_joining_leaving_and_rejoining --nocapture
    cargo test --locked -p bfe-server --lib -- --ignored recording_a_dedicated_battle --nocapture
else
    echo 'Skipped prepared 2004 input, 64-player, ten-minute battle and recording checks. Set BFE_CONTENT_DIR.' >&2
fi
if [[ -n "${BFE_SWBF2_PREPARED:-}" ]]; then
    cargo test --locked -p bfe-server --test pilot_alloc -- --include-ignored --test-threads=1
    cargo test --locked -p bfe-server --test server_suite -- hero_offer:: --include-ignored --test-threads=1
    cargo test --locked -p bfe-server --lib -- --ignored a_recording_names_the_table
else
    echo 'Skipped prepared 2005 hero, pilot and recording checks. Set BFE_SWBF2_PREPARED.' >&2
fi
