#!/usr/bin/env bash
# Regenerates docs/parity.md from a player's prepared game files: the behaviour
# measurements of a scripted soldier, then the parity harness over every 2004
# map and every offered 2005 mission (docs/parity-harness.md). Needs the game
# files, so it runs on a release machine, never in public CI.
#   BFE_CONTENT_DIR=<prepared 2004 content> BFE_SWBF2_CONTENT=<prepared swbf2/.content> build/parity.sh
set -euo pipefail
: "${BFE_CONTENT_DIR:?set BFE_CONTENT_DIR to the prepared 2004 content}"
: "${BFE_SWBF2_CONTENT:?set BFE_SWBF2_CONTENT to the prepared 2005 content (its swbf2/.content folder)}"
cd "$(dirname "$0")/../rust"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
# The original game's movement was measured on Mos Eisley and its open-field
# jumps on Geonosis: our soldier is measured on both.
for case in "tat2:cw:con|1|rep_inf_ep3_rifleman" "geo1:cw:con|1|rep_inf_ep2_rifleman"; do
  BFE_SWBF2_PREPARED="$BFE_SWBF2_CONTENT" BFE_BEHAVIOUR_CASE="$case" \
    cargo test --release --locked -p bfe-client --test client_suite -- --ignored --exact \
      swbf2_parity_behaviour::a_scripted_soldier_measures_how_he_moves --nocapture >> "$work/behaviour.txt"
done
cargo run --release --locked -p bfe-parity -- --behaviour "$work/behaviour.txt" --json "$work/parity.json" --page ../docs/parity.md
echo "docs/parity.md regenerated"
