#!/usr/bin/env bash
# The join matrix: every offered 2005 mission hosted on a real server, with two
# players joined over the transport (one on each team) who walk, turn, jump and
# fire for TICKS sixtieths. One line per mission: whether each player joined
# (else the refusal), any fault its receiver met, how long it lived, and whether
# its prediction stayed with the server. Needs the game files, so it runs on a
# release machine, never in public CI. With the files present, the bfe-client test
# a_joined_player_on_each_side_plays_a_mission_of_every_2005_map plays one short
# mission of every map (about a minute); without them it has nothing to host.
#   BFE_SWBF2_CONTENT=<prepared swbf2/.content> build/join-matrix.sh [JOBS] [TICKS] [MISSION REGEX]
# The 2004 game's thirty battles, the matrix's control:
#   BFE_CONTENT_DIR=<prepared 2004 content> build/join-matrix.sh --2004 [JOBS] [TICKS] [BATTLE REGEX]
# BFE_JOIN_BIN names an already built bfe-client library test program (skips the
# build); BFE_JOIN_OUT the folder for the logs and table (default: a new one).
set -euo pipefail
game=2005
if [ "${1:-}" = --2004 ]; then game=2004; shift; fi
if [ $game = 2005 ]; then
  : "${BFE_SWBF2_CONTENT:?set BFE_SWBF2_CONTENT to the prepared 2005 content (its swbf2/.content folder)}"
  export BFE_SWBF2_PREPARED="$BFE_SWBF2_CONTENT"
  case_name=a_joined_player_on_each_side_plays_one_hosted_mission
else
  : "${BFE_CONTENT_DIR:?set BFE_CONTENT_DIR to the prepared 2004 content}"
  export BFE_CONTENT_DIR
  case_name=a_joined_player_on_each_side_plays_one_hosted_2004_battle
fi
jobs=${1:-4}
ticks=${2:-1800}
filter=${3:-.}
here=$(cd "$(dirname "$0")/.." && pwd)
bin=${BFE_JOIN_BIN:-}
if [ -z "$bin" ]; then
  bin=$(cd "$here/rust" && cargo test --release --locked -p bfe-client --lib --no-run --message-format=json \
    | python3 -I -c 'import json,sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["target"]["name"] == "bfe_client" and m["profile"]["test"]:
        print(m["executable"])' | tail -1)
fi
[ -x "$bin" ] || { echo "no test program at '$bin'" >&2; exit 2; }
out=${BFE_JOIN_OUT:-$(mktemp -d)}
mkdir -p "$out/logs"
if [ $game = 2005 ]; then
  python3 -I - "$BFE_SWBF2_CONTENT/missions.json" "$filter" > "$out/missions.txt" <<'EOF'
import json, re, sys
for m in json.load(open(sys.argv[1]))["missions"]:
    if m.get("plays") and re.search(sys.argv[2], m["id"]):
        print(m["id"], int(bool(m.get("online"))))
EOF
else
  for b in bes1:rep bes1:all bes2:rep bes2:all end1:all geo1:rep hot1:all kam1:rep kas1:rep kas1:all kas2:rep kas2:all \
    nab1:rep nab1:all nab2:rep nab2:all rhn1:rep rhn1:all rhn2:rep rhn2:all tat1:rep tat1:all tat2:rep tat2:all \
    tat3:rep tat3:all yav1:rep yav1:all yav2:rep yav2:all; do echo "swbf1/$b 1"; done | grep -E -- "$filter" > "$out/missions.txt" || true
fi
echo "$(wc -l < "$out/missions.txt") battles, $jobs at once, $ticks ticks each; logs in $out/logs"
export bin ticks out case_name
# Each run: a wall bound, and a bound on its address space (game data).
cut -d' ' -f1 "$out/missions.txt" | xargs -P "$jobs" -I{} bash -c '
  id="$1"; log="$out/logs/$(echo "$id" | tr "/:" "__").log"
  ( ulimit -v $((24 * 1024 * 1024))
    BFE_JOIN_ENTRY="$id" BFE_JOIN_TICKS="$ticks" timeout $((ticks / 60 * 3 + 300)) "$bin" \
      "online::mission::tests::played::$case_name" \
      --exact --ignored --nocapture --test-threads 1 ) > "$log" 2>&1
  echo "exit $?" >> "$log"' _ {}
python3 -I - "$out" <<'EOF'
import os, re, sys
out = sys.argv[1]
rows, bad = [], 0
for line in open(os.path.join(out, "missions.txt")):
    mid, online = line.split()
    text = open(os.path.join(out, "logs", mid.replace("/", "_").replace(":", "_") + ".log"), errors="replace").read()
    joinall = [l for l in text.splitlines() if l.startswith("JOINALL ")]
    status = re.findall(r"^exit (\d+)$", text, re.M)
    status = status[-1] if status else "?"
    faults = sorted(set(re.findall(r"(?:fault|panicked)[^\n]{0,160}", text)) - {"fault none"})
    detail = joinall[-1].split(" | ", 1)[1] if joinall else (faults[0] if faults else "no result line")
    rows.append(f"| {mid} | {'yes' if online == '1' else 'no'} | {'ok' if status == '0' else 'FAIL (' + status + ')'} | {detail} |")
    bad += status != "0"
with open(os.path.join(out, "table.md"), "w") as f:
    f.write("| mission | listed online | result | detail |\n| --- | --- | --- | --- |\n" + "\n".join(rows) + "\n")
print(open(os.path.join(out, "table.md")).read())
print(f"{len(rows) - bad} of {len(rows)} missions joined and played on both sides")
sys.exit(1 if bad else 0)
EOF
