#!/usr/bin/env bash
# Run on a machine with the owner's prepared 2004 content. The public CI job
# checks the recorded commitments and revision without any game data.
set -euo pipefail
: "${BFE_CONTENT_DIR:?Set the path to prepared 2004 content}"
base="${1:?Pass the comparison commit}"
cd "$(dirname "$0")/../.."
log=$(mktemp)
trap 'rm -f "$log"' EXIT
export BFE_DIGEST_MAPS=geo1,kas2,kam1,nab1,rhn2,yav2 BFE_DIGEST_TICKS=2400
export BFE_DIGEST_SEED=1 BFE_DIGEST_BOTS=classic,medium BFE_DIGEST_ORDERS=
(cd rust && cargo test --release --locked -p bfe-client --test world_digest -- world_digest --exact --ignored --nocapture) | tee "$log"
python3 build/ci/repository_policy.py --base "$base" --digest-log "$log"
