#!/usr/bin/env bash
# The effects matrix: in a frozen battle frame, a thermal detonator's blast and
# a rifle bolt are started in front of a fixed eye, and the frame is drawn at
# every combination of upscaler (spatial, temporal, off), render scale (1.0,
# 1.5, 2.0), antialiasing (off, 4x, 8x) and water quality (low, ultra), with its
# effect draws and without them. The client counts the window pixels the
# effects change in each half (bolt left, blast right) and fails a battle where
# either count falls under a quarter of its largest (or to nothing). Each battle
# runs on both GL paths (OpenGL ES, then desktop OpenGL). Needs the game files
# and a display, so it runs on a release or graphics machine, never in public CI.
#   build/effects-matrix.sh BFE_CLIENT CONTENT_DIR [BATTLE...]
# A battle is a 2004 map (kas2) or a 2005 one as Instant Action names it
# (swbf2/kas2:cw:con), with optional bench keys after a '&' (an eye of its own:
# &eye=x,y,z,yaw,pitch,fovY). Default: kas2 in both games, Mustafar and a space
# battle. BFE_EFFECTS_OUT names the folder for the logs (default: a new one).
set -euo pipefail
bin=${1:?the bfe-client program}
content=${2:?the prepared content folder}
shift 2
battles=("$@")
[ ${#battles[@]} -gt 0 ] || battles=(kas2 swbf2/kas2:cw:con swbf2/mus1:cw:con swbf2/spa3:cw:ass)
out=${BFE_EFFECTS_OUT:-$(mktemp -d "${TMPDIR:-/tmp}/effects-matrix.XXXXXX")}
mkdir -p "$out"
failed=0
for battle in "${battles[@]}"; do
  map=${battle%%&*}
  extra=${battle#"$map"}
  for path in es desktop; do
    name=$(printf '%s-%s' "$map" "$path" | tr '/:' '__')
    run="$out/$name"
    mkdir -p "$run/user" "$run/shots" "$run/home"
    flag=()
    [ $path = desktop ] && flag=(--desktop-gl)
    # A home of the run's own: nothing written beside the machine owner's settings.
    HOME="$run/home" BFE_USER_DATA_DIR="$run/user" BFE_NO_DESKTOP_INTEGRATION=1 \
      BFE_BENCH="fixed_battle=$map&owner=1&tick=2400&aiUnits=32&subject=inf&effects=all&view=$run/view.json$extra" \
      "$bin" "${flag[@]}" --content-dir "$content" --skip-update-check --width 2560 --height 1405 \
      --shots-dir "$run/shots" --no-audio > "$run/client.log" 2>&1 || true
    if grep -q "effects check: done" "$run/client.log"; then
      echo "$battle $path: $(grep -m1 'effects check: done' "$run/client.log" | cut -d: -f2-)"
    else
      failed=1
      echo "$battle $path: $(grep -m1 -E 'effects check: FAILED|error|panicked' "$run/client.log" | cut -c1-300 || echo 'no result')"
    fi
  done
done
echo "logs: $out"
exit $failed
