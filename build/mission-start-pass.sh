#!/usr/bin/env bash
# The mission start pass: every offered 2005 mission started by the real client, straight into
# Instant Action, on a prepared library, as a player starts it. It is the only check that draws
# every mission: the join matrix (build/join-matrix.sh) hosts and plays them with no graphics, so
# nothing of the battle's drawing is made there, and the start matrix
# (build/first-start-matrix.sh) starts one battle of each game. Run it before a release on a
# library that holds EVERY optional pack (attached, energy, haze, movies, pieces, reticles, water: a library
# the menu's background work has finished, as nearly every player's is); a library without a pack
# proves nothing about that pack, and the pass says which ones it lacks. Space Yavin and Space
# Tatooine did not start with the turrets' pieces pack installed, and with every pack missing
# they did: run it on both kinds when a pack's step changes.
#
#   build/mission-start-pass.sh --client BIN --content DIR [--out DIR] [--jobs N] [--sides]
#       [--filter REGEX] [--timeout SECONDS]
#
# BIN is a built bfe-client; DIR the content folder the client is given with --content-dir (the
# one that holds swbf2/.content). Each client draws with software OpenGL in a virtual display of
# its own (xvfb-run), with its own settings folders, never the user's. A mission STARTS when its
# battle runs (the client's bench tick log reaches tick 60 with the player alive, or tick 600);
# it FAILS when the client says the battle was not played or exits; TIMEOUT otherwise. --sides
# starts each mission once for each side of its era (rep and cis, all and imp). The table
# (OUT/table.md) lists every start; OUT/notes.txt every line of a client's log that names a
# missing resource, a part drawn without, a pack left out or a refusal. Exit 1 when a mission did
# not start. About 40 s a start on a 50 core machine, ten at once: 178 starts in about 15 minutes.
set -euo pipefail
client= content= out= jobs=8 sides=0 filter=. limit=300
while [ $# -gt 0 ]; do
  case $1 in
    --client) client=$2; shift 2;; --content) content=$2; shift 2;; --out) out=$2; shift 2;;
    --jobs) jobs=$2; shift 2;; --sides) sides=1; shift;; --filter) filter=$2; shift 2;;
    --timeout) limit=$2; shift 2;;
    -h|--help) sed -n '2,/^set -euo pipefail$/{/^set -euo pipefail$/!p}' "$0"; exit 0;;
    *) echo "unknown argument $1 (see --help)" >&2; exit 2;;
  esac
done
[ -x "$client" ] && [ -f "$content/swbf2/.content/missions.json" ] || { sed -n '13,14p' "$0" >&2; exit 2; }
command -v xvfb-run >/dev/null || { echo "xvfb-run is needed (package xvfb)" >&2; exit 2; }
out=${out:-$(mktemp -d)}
mkdir -p "$out"
python3 -I - "$client" "$content" "$out" "$jobs" "$sides" "$filter" "$limit" <<'EOF'
import json, os, re, resource, signal, subprocess as sp, sys, threading, time
from pathlib import Path

client, content, out = (Path(a).resolve() for a in sys.argv[1:4])
jobs, sides, flt, limit = int(sys.argv[4]), sys.argv[5] == "1", sys.argv[6], float(sys.argv[7])
library = content / "swbf2/.content"
lacking = [p for p in ("attached", "energy", "haze", "movies", "pieces", "reticles", "water") if not (library / p).is_dir()]
print("optional packs missing from this library: " + (", ".join(lacking) if lacking else "none"))
runs = []
for m in json.loads((library / "missions.json").read_text())["missions"]:
    if m.get("plays") and re.search(flt, m["id"]):
        pair = {"cw": ("rep", "cis"), "gcw": ("all", "imp")}.get(m.get("era"), (None,)) if sides else (None,)
        runs += [(m["id"], side) for side in pair]
print(f"{len(runs)} starts, {jobs} at once, at most {limit:.0f} s each; logs in {out}", flush=True)
NOTE = re.compile(r"missing|has no part|leave \d+ model|Skipping|not played|admission failed|panicked", re.I)
lock = threading.Lock()
queue = list(enumerate(runs))
rows, notes = [], []
displays = set()

def start(slot, idx, mission, side):
    d = out / (mission.replace("swbf2/", "").replace(":", "_") + (f"_{side}" if side else ""))
    for sub in ("user", "cache", "config", "data", "home"):
        (d / sub).mkdir(parents=True, exist_ok=True)
    (d / "user/player-settings.json").write_text(json.dumps({"complete": True, "profileName": "PASS",
        "privacyNoticeAccepted": True, "values": {"masterVolume": 0, "playerName": "PASS", "aiMode": "classic", "frameLimit": "60"}}))
    (d / "user/desktop-settings.json").write_text(json.dumps({"presence": {"discord": "off"}, "discordPresence": False,
        "steam": {"declined": True}, "autoCheckUpdates": False}))
    ticks = d / "ticks.jsonl"
    ticks.unlink(missing_ok=True)
    env = dict(os.environ, BFE_USER_DATA_DIR=str(d / "user"), XDG_CACHE_HOME=str(d / "cache"), XDG_DATA_HOME=str(d / "data"),
               XDG_CONFIG_HOME=str(d / "config"), HOME=str(d / "home"), BFE_MASTER_URL="http://127.0.0.1:9",
               BFE_BENCH=f"map={mission}&seed=7" + (f"&side={side}" if side else "") + f"&out={ticks}",
               BFE_DEV_SWBF2_DIRECT_SPAWN="1", BFE_DEV_SWBF2_IA="1", LP_NUM_THREADS="4")
    env.pop("WAYLAND_DISPLAY", None)
    with lock:  # a virtual display no one else holds
        display = next(n for n in range(110, 1000) if n not in displays and not Path(f"/tmp/.X{n}-lock").exists())
        displays.add(display)
    command = ["xvfb-run", "-n", str(display), "-s", "-screen 0 1024x600x24 -nolisten tcp", str(client), "--content-dir", str(content),
               "--skip-update-check", "--no-audio", "--width", "960", "--height", "540"]
    def bounds():  # game data: a bound on the address space
        resource.setrlimit(resource.RLIMIT_AS, (24 << 30, 24 << 30))
    log_path = d / "native.log"
    with log_path.open("w") as log:
        began = time.monotonic()
        p = sp.Popen(command, env=env, stdout=log, stderr=sp.STDOUT, start_new_session=True, preexec_fn=bounds)
        result, tick = "TIMEOUT", 0
        alive = False
        while time.monotonic() - began < limit:
            time.sleep(1)
            if re.search(r"not played:|battle admission failed", log_path.read_text(errors="replace")):
                result = "FAIL"; break
            if p.poll() is not None:
                result = f"EXIT {p.returncode}"; break
            try:
                row = json.loads(ticks.read_bytes().splitlines()[-2])
            except (FileNotFoundError, ValueError, IndexError):
                continue
            tick = row.get("tick", 0); alive = alive or bool((row.get("player") or {}).get("alive"))
            if tick >= 60 and (alive or tick >= 600):
                result = "START"; break
        seconds = time.monotonic() - began
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGTERM); p.wait(10)
            except (sp.TimeoutExpired, ProcessLookupError):
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                p.wait()
    with lock:
        displays.discard(display)
    text = log_path.read_text(errors="replace")
    why = re.findall(r"not played: (.*)", text)
    lines = sorted({l.strip()[:300] for l in text.splitlines() if NOTE.search(l) and not l.startswith("battle input:")})
    with lock:
        rows.append((idx, mission, side or "", result, seconds, why[-1] if why else ""))
        notes.extend((idx, mission, side or "", l) for l in lines)
        print(f"{len(rows)}/{len(runs)} {mission} {side or ''} {result} {seconds:.0f} s", flush=True)

def worker(slot):
    while True:
        with lock:
            if not queue:
                return
            idx, (mission, side) = queue.pop(0)
        start(slot, idx, mission, side)

threads = [threading.Thread(target=worker, args=(s,)) for s in range(jobs)]
for t in threads:
    t.start()
for t in threads:
    t.join()
rows.sort(); notes.sort()
with open(out / "table.md", "w") as f:
    f.write("| mission | side | result | seconds | why |\n| --- | --- | --- | --- | --- |\n")
    f.writelines(f"| {m} | {s} | {r} | {t:.0f} | {w} |\n" for _, m, s, r, t, w in rows)
with open(out / "notes.txt", "w") as f:
    f.writelines(f"{m} {s}: {l}\n" for _, m, s, l in notes)
bad = [r for r in rows if r[3] != "START"]
print(f"{len(rows) - len(bad)} of {len(rows)} started" + ("" if not bad else "; not started: " + ", ".join(f"{m} {s} {r}".replace("  ", " ") for _, m, s, r, _, _ in bad)))
print(f"table {out}/table.md, log lines {out}/notes.txt")
sys.exit(1 if bad else 0)
EOF
