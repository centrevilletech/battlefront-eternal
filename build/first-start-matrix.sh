#!/usr/bin/env bash
# first-start-matrix.sh: every way a player's start of the game can go, played by the packaged
# client itself with the real preparation tools and real copies of the games. Run it before a
# release. It needs what no hosted CI runner has (the two games), so it is run by hand.
#
#   build/first-start-matrix.sh --work DIR --game2004 DIR --game2005 DIR \
#       [--linux APP] [--windows APP --wine PROGRAM] \
#       [--previous-linux APP] [--previous-windows APP] \
#       [--quick] [--cases REGEX] [--jobs N] [--display] [--size WxH] [--no-enhanced-sound]
#
# APP is an unpacked package: the folder that holds bfe-client (bfe-client.exe) beside resources/,
# as build/native/stage.py lays it out and as the AppImage and the Windows installer hold it.
# --game2004 and --game2005 are the installed games (the folders that hold GameData); they are
# only read. DIR of --work keeps the libraries of the previous preview between runs (several GB
# a game) and gets this run's results under out/<time>/. A kept library is put back without the
# tools' record of the sound it verified (that record lies outside it, with the user's caches):
# the start that follows is the start of a library copied from another computer or moved.
# --no-enhanced-sound prepares every library without the Enhanced sound, as a player who clears
# that box: for a slow rig (under Wine the sound stages take hours and the previous preview
# gives them up as too slow). Such libraries are kept apart from the ones with it.
#
# The matrix, for each system given (Linux; Windows, run under Wine):
#
#   the player owns     2004 only | 2005 only | both
#   and starts from     fresh       nothing on the computer but the games, found where Steam keeps
#                                   them: the client finds them, prepares them (PLAY NOW once the
#                                   battles can be played, as a new player would) and opens
#                       upgraded    the library the previous preview prepared, with its settings
#                       unfinished  that library as a preparation that stopped at the shared step
#                                   left it, every file there (what preview 417 did to 2005
#                                   libraries on Windows; not for 2004 only, whose record has no
#                                   such state)
#                       broken      only where the previous preview itself cannot prepare the game
#                                   (preview 417 stops at the shared step of the 2005 game on
#                                   Windows, and under Wine): what it left, as its players have
#                                   it. The build under test must finish that preparation and
#                                   open; the upgraded case has no library then and is skipped
#
# Each case is one start of the client with its own scripted run (--script ia:<battle>): through
# whatever the start shows to the menu, into an Instant Action battle of each game the player
# owns, a second of combat, and out through the pause menu. A case passes when every start ends
# with 0 and a PASS summary without OpenGL errors, the menu came up, the menus offer exactly the
# games the player owns (prepared, and listed by Instant Action with at least one map), no battle
# start failed, the preparation (where one runs) ends without a failure, and after it the 2005
# record is complete. An unfinished library must open with NO preparation; so must an upgraded
# one unless the build under test prepares a newer generation. Where it does, the unfinished case
# cannot be run on that preview's library at all (the build prepares every map again): it is
# skipped with a line that says the kept libraries are too old and which generation is needed.
# A start on a library that was there (upgraded, unfinished, broken) must also have KEPT it, or
# it proves nothing: a library the client takes for another copy's is cleared and prepared from
# nothing, and that start ends as well as any (an upgrade was once "proven" so, with libraries
# copied from another folder). So the library's record must name this run's own copy of the
# game, the library's files must be the same files afterwards (half of them where a preparation
# may run, nearly all where none may), and a preparation that ran must have kept steps. The
# PASS line says how many files and steps were kept.
# A 2005 library of an older generation than the build's is UPDATED, and the build's own rules
# (tools/zero_mission2.py, still_done over GENERATION_RULES) declare how: the steps they drop must
# run again (an unfinished library then prepares too), every other step of the record must be kept,
# not run, and every file those kept steps listed must be the same file afterwards. That replaces
# the share of files for the 2005 library (an update that prepares every map again changes more
# than half of a 2005-only library, rightly); the rest of the library keeps the share rule.
#
# Time, measured on 2 December 2026 on a 50 core build machine that other work shared: --quick
# (the Linux half from the kept libraries: 7 starts, no fresh preparation) 5 min 44 s; the whole
# Linux half (15 starts, three players at once, the previous preview preparing its three
# libraries too) 29 min 16 s. Under Wine a fresh 2005 start alone took 10 min 14 s and the whole
# Windows half takes hours: the Enhanced sound of both games is made there twice. On a 4 core
# machine with a graphics card (--display --jobs 1): a fresh 2005 start, from the game found to
# the end of its battle, 4 min 13 s; the 2004 and both-games fresh starts 23 min (the menu after
# a minute and a half, then the other game and the Enhanced sound behind it); the seven starts
# from kept libraries 3 min 38 s.
#
# What it cannot show:
#   - Windows itself. Wine is not Windows: a fault of the first-start work (the state of a 2005
#     preparation read as the 2004 game's) passed on Linux and under Wine and failed on GitHub's
#     Windows runner. What needs no game runs on that runner in pull request CI: the preparation
#     tools' own tests with the Python the installer ships (job windows-tools), the Windows
#     crates' tests, the app smoke and the installer's package smoke. The starts themselves need
#     the games, so a real Windows machine that has them: this script has run on none.
#   - A graphics driver, unless it is given one. Without --display it draws with software OpenGL
#     in a virtual display. With --display on a machine with a graphics card it is that card's
#     driver (run so on an NVIDIA card on Linux). For the drivers nobody here has, the strict
#     reading of every shader stands in (tools/shader_lint.py in the renderer smoke).
#   - A join: the join rules have their own tests.
#   - Every mission: it starts one battle of each game. build/mission-start-pass.sh starts every
#     2005 mission on a library with every optional pack.
set -uo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
work= game2004= game2005= app_linux= app_windows= prev_linux= prev_windows= wine=${WINE:-wine}
quick=0 cases=. jobs=3 display=0 size=640x360 sound=1
battle2004=${BFE_MATRIX_BATTLE_2004:-nab2} battle2005=${BFE_MATRIX_BATTLE_2005:-swbf2/tat2:gcw:eli}
while [ $# -gt 0 ]; do
  case $1 in
    --work) work=$2; shift 2;; --game2004) game2004=$2; shift 2;; --game2005) game2005=$2; shift 2;;
    --linux) app_linux=$2; shift 2;; --windows) app_windows=$2; shift 2;; --wine) wine=$2; shift 2;;
    --previous-linux) prev_linux=$2; shift 2;; --previous-windows) prev_windows=$2; shift 2;;
    --quick) quick=1; shift;; --cases) cases=$2; shift 2;; --jobs) jobs=$2; shift 2;;
    --no-enhanced-sound) sound=0; shift;;
    --display) display=1; shift;; --size) size=$2; shift 2;;
    -h|--help) sed -n '2,/^set -uo pipefail$/{/^set -uo pipefail$/!p}' "$0"; exit 0;;
    *) echo "unknown argument $1 (see --help)" >&2; exit 2;;
  esac
done
[ -n "$work" ] && [ -n "$app_linux$app_windows" ] || { sed -n '2,12p' "$0" >&2; exit 2; }
mkdir -p "$work"; work=$(cd "$work" && pwd)
abs() { [ -n "$1" ] && (cd "$1" 2>/dev/null && pwd) || true; }
game2004=$(abs "$game2004"); game2005=$(abs "$game2005")
app_linux=$(abs "$app_linux"); app_windows=$(abs "$app_windows"); prev_linux=$(abs "$prev_linux"); prev_windows=$(abs "$prev_windows")
[ "$quick" = 1 ] && app_windows=
out=$work/out/$(date -u +%Y%m%dT%H%M%SZ); mkdir -p "$out"
started=$(date +%s)

# The version a package names itself, for the name of the libraries it prepared (a package with
# no version file is named by its client's digest).
version_of() {
  python3 -I -c 'import hashlib, json, sys
from pathlib import Path
for rel in ("resources/bfe-release.json", "bfe-release.json"):
    try:
        print(json.loads((Path(sys.argv[1]) / rel).read_bytes())["version"]); break
    except Exception: pass
else:
    client = next(p for p in (Path(sys.argv[1]) / n for n in ("bfe-client", "bfe-client.exe")) if p.is_file())
    print("client-" + hashlib.sha256(client.read_bytes()).hexdigest()[:12])' "$1"
}

# A whole number a JSON file holds under KEY (nothing where it cannot be read): the generation
# of the 2005 game a library's record names, or the one a package's tools prepare.
number_in() { # number_in FILE KEY
  python3 -I -c 'import json, sys
try:
    value = json.load(open(sys.argv[1], encoding="utf-8"))[sys.argv[2]]
    if type(value) is int: print(value)
except Exception: pass' "$1" "$2"
}

# The games as Steam keeps them, in the lane's own home (Linux) or Wine prefix (Windows): hard
# links to the copies given, which nothing writes to.
steam_library() { # steam_library DIR OWN
  local dir=$1 own=$2 game name app src
  for game in 2004 2005; do
    [ "$own" = both ] || [ "$own" = "$game" ] || continue
    if [ $game = 2004 ]; then name="Star Wars Battlefront (Classic, 2004)"; app=1058020; src=$game2004
    else name="Star Wars Battlefront II Classic"; app=6060; src=$game2005; fi
    mkdir -p "$dir/steamapps/common"
    [ -d "$dir/steamapps/common/$name" ] || cp -al "$src" "$dir/steamapps/common/$name" 2>/dev/null \
      || cp -a "$src" "$dir/steamapps/common/$name"
    printf '"AppState"\n{\n\t"appid"\t\t"%s"\n\t"installdir"\t\t"%s"\n}\n' "$app" "$name" > "$dir/steamapps/appmanifest_$app.acf"
  done
}

# Where a lane's client keeps its data, and its games.
lane_paths() { # lane_paths PLATFORM OWN: sets root, userdata, steam
  root=$work/lane/$1-$2
  if [ "$1" = linux ]; then
    userdata="$root/home/.config/Battlefront Eternal"; steam=$root/home/.local/share/Steam
  else
    userdata="$root/prefix/drive_c/users/${USER:-player}/AppData/Roaming/Battlefront Eternal"
    steam="$root/prefix/drive_c/Program Files (x86)/Steam"
  fi
}

winpath() { printf 'Z:%s' "${1//\//\\}"; }

# One start of the client of APP in the lane, into BATTLE; everything it leaves goes to DIR.
start_client() { # start_client PLATFORM OWN APP BATTLE DIR LIMIT [PLAY_NOW] [WAIT_LATER]
  local platform=$1 own=$2 app=$3 battle=$4 dir=$5 limit=$6 play_now=${7:-0} w=${size%x*} h=${size#*x} rc
  # After the battle, back in the menus: how long the run stays while the work PLAY NOW left for
  # the menu's background goes on (the other game of a player who owns both).
  export BFE_GATE_WAIT_LATER=${8:-0}
  lane_paths "$platform" "$own"
  mkdir -p "$dir/gate" "$userdata/logs"
  local log; for log in prepare.log battle-errors.log; do rm -f "$userdata/logs/$log"; done
  local run=()
  [ "$display" = 1 ] || run=(xvfb-run -a -s "-screen 0 ${size}x24" env LIBGL_ALWAYS_SOFTWARE=1)
  # What the library is before this start (its files by name, size and time, and its records),
  # for the check that a start on an existing library kept it.
  library_files() { [ -d "$userdata/game-data" ] && (cd "$userdata/game-data" && find . -type f -printf '%P\t%s\t%T@\n') > "$1"; }
  rm -f "$dir"/library-*.tsv "$dir"/record-*-before.json
  library_files "$dir/library-before.tsv"
  cp "$userdata/game-data/.prepare.json" "$dir/record-2004-before.json" 2>/dev/null
  cp "$userdata/game-data/swbf2/.content/.prepare-swbf2.json" "$dir/record-2005-before.json" 2>/dev/null
  local client
  if [ "$platform" = linux ]; then
    (cd "$dir" && exec env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u BFE_USER_DATA_DIR -u BFE_CONTENT_DIR -u BFE_GAME_DIR \
      HOME="$root/home" BFE_MASTER_URL=http://127.0.0.1:9 BFE_GATE_BATTLE_SECONDS=1 BFE_GATE_PLAY_NOW=$play_now \
      timeout -k 20 "$limit" "${run[@]}" "$app/bfe-client" --no-audio --skip-update-check --width "$w" --height "$h" \
      --script "ia:$battle" --shots-dir "$dir/gate" > "$dir/client.log" 2>&1 < /dev/null) &
  else
    (cd "$app" && exec env -u BFE_USER_DATA_DIR -u BFE_CONTENT_DIR -u BFE_GAME_DIR WINEPREFIX="$root/prefix" WINEDEBUG=-all \
      WINEDLLOVERRIDES="mscoree,mshtml=" BFE_MASTER_URL=http://127.0.0.1:9 BFE_GATE_BATTLE_SECONDS=1 BFE_GATE_PLAY_NOW=$play_now \
      timeout -k 20 "$limit" "${run[@]}" "$wine" "$app/bfe-client.exe" --no-audio --skip-update-check --desktop-gl \
      --width "$w" --height "$h" --script "ia:$battle" --shots-dir "$(winpath "$dir/gate")" > "$dir/client.log" 2>&1 < /dev/null) &
  fi
  client=$!
  # The build under test ends by itself on a page that stops its start. A client from before
  # that (preview 417) stays on the page until its time limit: once the tools' log says a step
  # failed and no menu has come for a minute, it is stopped here.
  (
    stuck=0
    while kill -0 "$client" 2>/dev/null; do
      sleep 5
      if grep -aqs '"event": "finished".*"failed": \["' "$userdata/logs/prepare.log" && ! grep -aqs "startup: menu" "$dir/client.log"; then
        stuck=$((stuck + 5))
        if [ "$stuck" -ge 60 ]; then
          echo "first-start-matrix: stopped, it stayed on the page of a failed preparation" >> "$dir/client.log"
          kill "$client" 2>/dev/null
          break
        fi
      else
        stuck=0
      fi
    done
  ) &
  wait "$client"; rc=$?
  [ "$platform" = linux ] || WINEPREFIX="$root/prefix" timeout 60 "${wine}server" -k > /dev/null 2>&1
  echo "$rc" > "$dir/exit"
  library_files "$dir/library-after.tsv"
  cp -a "$userdata/logs" "$dir/logs" 2>/dev/null
  cp "$userdata/game-data/swbf2/.content/.prepare-swbf2.json" "$dir/record-2005.json" 2>/dev/null
  return 0
}

# A new lane: an empty home or prefix with the games in it and nothing of the client's.
new_lane() { # new_lane PLATFORM OWN
  lane_paths "$1" "$2"
  rm -rf "$root"; mkdir -p "$root"
  if [ "$1" = windows ]; then
    WINEPREFIX="$root/prefix" WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml=" timeout 300 "$wine" wineboot -i > /dev/null 2>&1
    # A desktop of its own inside the virtual display: without one a window has no monitor to ask.
    WINEPREFIX="$root/prefix" WINEDEBUG=-all "$wine" reg add 'HKCU\Software\Wine\Explorer' /v Desktop /d Default /f > /dev/null 2>&1
    WINEPREFIX="$root/prefix" WINEDEBUG=-all "$wine" reg add 'HKCU\Software\Wine\Explorer\Desktops' /v Default /d "$size" /f > /dev/null 2>&1
    WINEPREFIX="$root/prefix" timeout 60 "${wine}server" -k > /dev/null 2>&1
  fi
  steam_library "$steam" "$2"
  # --no-enhanced-sound: the one setting a player's cleared ENHANCED SOUND box writes.
  [ "$sound" = 1 ] || { mkdir -p "$userdata" && printf '{"enhancedSound": false}\n' > "$userdata/desktop-settings.json"; }
}

# What a start left, judged: appends PASS or FAIL lines for NAME to the results.
judge() { # judge NAME DIR OWN BATTLE PREPARATION(must|none|may) OFFER(all|skip) LIBRARY(new|kept) STEAM APP
  python3 -I - "$1" "$2" "$3" "$4" "$5" "$out/results.txt" "${6:-all}" "${7:-new}" "${8:-}" "${9:-}" <<'EOF'
import json, sys
from pathlib import Path
name, folder, own, battle, preparation, results, offer, library, steam, app = sys.argv[1:11]
folder = Path(folder)
why = []
said = ""
def read(path):
    try: return path.read_text(encoding="utf-8", errors="replace")
    except OSError: return ""
# A 2005 library of an older generation than the build's: what the build's rules say its update
# runs again and keeps (None for any other start).
update = None
try:
    before2005 = json.loads(read(folder / "record-2005-before.json")) if library == "kept" and own != "2004" else {}
except ValueError:
    before2005 = {}
if isinstance(before2005.get("swbf2Version"), int) and app:
    sys.path.insert(0, str(Path(app) / "resources" / "tools"))
    try:
        import zero_mission2
        generation = before2005["swbf2Version"]
        if generation < zero_mission2.PREPARED_VERSION:
            done = [key for key in before2005.get("done") or [] if isinstance(key, str)]
            kept = set(zero_mission2.still_done(done, generation))
            update = (generation, zero_mission2.PREPARED_VERSION, set(done) - kept, kept)
    except (ImportError, AttributeError, TypeError, ValueError) as error:
        why.append(f"the build's generation rules could not be read: {error}")
if update and preparation == "none":
    preparation = "may"  # the update is the preparation the rules declare
if read(folder / "exit").strip() != "0":
    why.append(f"the client ended with {read(folder / 'exit').strip() or 'nothing'}")
log = read(folder / "client.log")
if "startup: menu" not in log:
    why.append("the menu never came up")
try:
    summary = json.loads(read(folder / "gate/gate-summary.json"))
except ValueError:
    summary = None
if summary is None:
    why.append("no summary of the scripted run")
else:
    if summary.get("status") != "PASS":
        why.append(f"the scripted run says {summary.get('status')}")
    if summary.get("glErrors"):
        why.append(f"{summary['glErrors']} OpenGL errors")
    owned = {"swbf1": own in ("2004", "both"), "swbf2": own in ("2005", "both")}
    offered = summary.get("offered")
    if offer == "skip":
        pass
    elif not isinstance(offered, dict):
        why.append("the summary does not say what the menus offer (a client from before the matrix)")
    else:
        if offered.get("prepared") != owned:
            why.append(f"prepared games {offered.get('prepared')}, owned {owned}")
        games = sorted(offered.get("instantActionGames") or [])
        if games != sorted(game for game, has in owned.items() if has):
            why.append(f"Instant Action offers {games}")
        for game, has in owned.items():
            count = (offered.get("instantActionMaps") or {}).get(game, 0)
            if has != (count > 0):
                why.append(f"Instant Action lists {count} maps of {game}")
errors = read(folder / "logs/battle-errors.log")
if errors:
    why.append("a battle start failed: " + errors.strip().splitlines()[-1][:160])
prepared = read(folder / "logs/prepare.log")
if preparation == "none" and prepared:
    why.append("a preparation ran")
if preparation == "must" and not prepared:
    why.append("no preparation ran")
if prepared:
    finished = [json.loads(line[2:]) for line in prepared.splitlines() if line.startswith('@@{"event": "finished"')]
    failures = [f"{item.get('label') or item.get('id') or item.get('key')}: {item.get('error') or item.get('reason')}"
                for event in finished for item in event.get("failures") or []]
    if failures:
        why.append("the preparation failed: " + "; ".join(failures)[:300])
    if not finished:
        why.append("the preparation did not finish")
if own != "2004":
    try:
        record = json.loads(read(folder / "record-2005.json"))
    except ValueError:
        record = {}
    if record.get("complete") is not True or record.get("failed") or "common" not in (record.get("done") or []):
        why.append("the 2005 record is not complete")
if library == "kept":
    # A start on a library that was there must have kept it. A library the client takes for
    # another copy's is cleared and prepared from nothing, and such a start ends as well as any:
    # it would pass every check above and prove nothing about a library a player already has.
    # So the record must name this run's own copy of the game, most of the library's files must
    # be the same files afterwards, and a preparation that ran must have kept steps of it.
    folders = {"2004": "Star Wars Battlefront (Classic, 2004)", "2005": "Star Wars Battlefront II Classic"}
    for game, title in folders.items():
        if own not in (game, "both"):
            continue
        try:
            recorded = json.loads(read(folder / f"record-{game}-before.json")).get("game") or ""
        except ValueError:
            recorded = ""
        mine = (steam if name.startswith("linux-") else "C:/Program Files (x86)/Steam") + "/steamapps/common/" + title + "/"
        if not recorded.replace("\\", "/").lower().startswith(mine.lower()):
            why.append(f"the {game} library is recorded for another game folder ({recorded or 'none'}), not this run's")
    def files(table):
        return dict(line.split("\t", 1) for line in read(folder / table).splitlines() if "\t" in line)
    before, after = files("library-before.tsv"), files("library-after.tsv")
    steps = [json.loads(line[2:]) for line in prepared.splitlines() if line.startswith('@@{"event": "step"')]
    cached = {step.get("key") for step in steps if step.get("cached")}
    ran = {step.get("key") for step in steps if step.get("status") == "start"}
    # The update's own 2005 library is judged by its rules below; the rest by the share of files.
    judged = {path: stamp for path, stamp in before.items() if not (update and path.startswith("swbf2/"))}
    same = sum(1 for path, stamp in judged.items() if after.get(path) == stamp)
    share = 0.98 if preparation == "none" else 0.5
    if not before:
        why.append("there was no library before the start")
    elif same < share * len(judged):
        why.append(f"the library was not kept: {same} of {len(judged)} files are as they were")
    if prepared and not cached:
        why.append(f"the preparation kept no step of the library ({len(ran)} ran)")
    said = f" (library kept: {same} of {len(judged)} files as they were" + (f"; {len(cached)} steps kept, {len(ran)} ran" if prepared else "; no preparation") + ")"
    if update:
        generation, newer, rerun, keep = update
        outputs = before2005.get("outputs") if isinstance(before2005.get("outputs"), dict) else {}
        guarded = {"swbf2/.content/" + row[0] for key in keep for row in outputs.get(key) or []
                   if isinstance(row, list) and row and isinstance(row[0], str)}
        changed = sorted(path for path in guarded if path in before and after.get(path) != before[path])
        missing = sorted(rerun - ran)
        extra = sorted(keep & ran)
        try:
            after2005 = json.loads(read(folder / "record-2005.json"))
        except ValueError:
            after2005 = {}
        if after2005.get("swbf2Version") != newer:
            why.append(f"the update ended at generation {after2005.get('swbf2Version')}, not {newer}")
        unreported = sorted(keep - cached)
        if prepared and unreported:
            why.append(f"the update {generation} -> {newer} did not report {len(unreported)} steps its rules keep as kept ({', '.join(unreported[:4])})")
        undone = sorted(keep - set(after2005.get("done") or []))
        if undone:
            why.append(f"the record after the update lacks {len(undone)} steps its rules keep ({', '.join(undone[:4])})")
        if missing:
            why.append(f"the update {generation} -> {newer} did not run again {len(missing)} steps its rules drop ({', '.join(missing[:4])})")
        if extra:
            why.append(f"the update {generation} -> {newer} ran again {len(extra)} steps its rules keep ({', '.join(extra[:4])})")
        if changed:
            why.append(f"the update {generation} -> {newer} changed {len(changed)} files of steps its rules keep ({changed[0]})")
        said += (f" (update {generation} -> {newer} as its rules declare: {len(rerun)} steps ran again, {len(keep)} kept,"
                 f" {len(guarded) - len(changed)} of {len(guarded)} of their files as they were)")
line = f"PASS {name}{said}" if not why else f"FAIL {name}: " + "; ".join(why)
with open(results, "a", encoding="utf-8") as handle:
    handle.write(line + "\n")
print(line, flush=True)
EOF
}

# The battles of a case: one start for each game the player owns, the lane's library as it is.
# A fresh start is the 2004 battle where the player owns both: PLAY NOW opens the menu once the
# 2004 battles can be played and the 2005 game is prepared behind the menu, which that start
# waits out after its battle; the next start then plays a 2005 battle.
play() { # play PLATFORM OWN APP CASE PREPARATION PLAY_NOW [OFFER] [LIBRARY(new|kept)]
  local platform=$1 own=$2 app=$3 name=$4 preparation=$5 play_now=$6 offer=${7:-all} library=${8:-new} game battle dir limit later first
  for game in 2004 2005; do
    [ "$own" = both ] || [ "$own" = "$game" ] || continue
    battle=$battle2005; [ $game = 2004 ] && battle=$battle2004
    dir=$out/$name-battle$game limit=1800 later=0 first=$offer
    if [ "$preparation" = must ]; then
      limit=10800
      # What the menus offer is judged once both games are in: at the next start.
      [ "$own" = both ] && [ "$play_now" = 1 ] && { later=7200; first=skip; }
    fi
    start_client "$platform" "$own" "$app" "$battle" "$dir" "$limit" "$play_now" "$later"
    judge "$name battle-$game" "$dir" "$own" "$battle" "$preparation" "$first" "$library" "$steam" "$app"
    # Only the start of a fresh case has to prepare; a later start may finish optional work.
    [ "$preparation" = must ] && preparation=may
  done
}

# The record of a 2005 library as a preparation that stopped at the shared step leaves it: the
# step no longer done, the list its last finished run installed kept aside, every file there,
# and the suns as the menu wrote them into older libraries (in no list).
unfinish() { # unfinish RECORD
  python3 -I - "$1" <<'EOF'
import json, os, sys
path = sys.argv[1]
record = json.load(open(path, encoding="utf-8"))
rows = [row for row in record["outputs"].pop("common") if not row[0].startswith("common/sky/")]
record["previousOutputs"] = {"common": rows, "*": record["outputs"].get("*", [])}
record["done"] = [key for key in record["done"] if key != "common"]
if isinstance(record.get("sharedFiles"), dict):
    record["sharedFiles"].pop("common", None)
record.update(complete=False, failed=["common"], failures=[{
    "id": "common", "label": "Shared animations, loading screens and HUD",
    "error": "The loading screen or the battle interface: output path escapes the family root: "
             "common\\shell\\load\\dea1\\00\\dea_1.png"}])
with open(path + ".new", "w", encoding="utf-8") as handle:
    json.dump(record, handle, indent=1, sort_keys=True)
os.replace(path + ".new", path)
EOF
}

# One player: fresh, then the previous preview's library upgraded, then that library unfinished.
lane() { # lane PLATFORM OWN APP PREVIOUS
  local platform=$1 own=$2 app=$3 previous=$4 name kept have makes
  lane_paths "$platform" "$own"
  wanted() { [[ "$1" =~ $cases ]]; }
  name=$platform-$own-fresh
  if [ "$quick" = 0 ] && wanted "$name"; then
    new_lane "$platform" "$own"
    play "$platform" "$own" "$app" "$name" must 1
  fi
  wanted "$platform-$own-upgraded" || wanted "$platform-$own-unfinished" || return 0
  [ -n "$previous" ] || { echo "SKIP $platform-$own-upgraded and -unfinished: no package of the previous preview given" | tee -a "$out/results.txt"; return 0; }
  kept=$work/kept/$platform-$own-$(version_of "$previous")
  [ "$sound" = 1 ] || kept=$kept-nosound
  if [ ! -f "$kept/ready" ]; then
    [ "$quick" = 0 ] || { echo "SKIP $platform-$own-upgraded and -unfinished: the previous preview's library is not kept yet (run once without --quick)" | tee -a "$out/results.txt"; return 0; }
    # The previous preview prepares its own library, to the end (its Enhanced sound too).
    new_lane "$platform" "$own"
    play "$platform" "$own" "$previous" "previous-$platform-$own" must 0 skip
    if grep -q "^FAIL previous-$platform-$own " "$out/results.txt"; then
      # The previous preview could not prepare the game here (preview 417 stopped at the shared
      # step on Windows, under Wine too). That is its fault and no failure of the build under
      # test, and what it left is the library its players have: the build under test must open
      # on it, finishing what was left, and that library then stands for the unfinished case.
      sed -i "s/^FAIL previous-$platform-$own /BROKEN previous-$platform-$own /" "$out/results.txt"
      name=$platform-$own-broken
      if wanted "$name"; then
        play "$platform" "$own" "$app" "$name" may 0 all kept
        name=$platform-$own-unfinished
        if [ "$own" != 2004 ] && wanted "$name" && ! grep -q "^FAIL $platform-$own-broken " "$out/results.txt"; then
          unfinish "$userdata/game-data/swbf2/.content/.prepare-swbf2.json"
          play "$platform" "$own" "$app" "$name" none 0 all kept
        fi
      fi
      echo "SKIP $platform-$own-upgraded: the previous preview left no whole library here" | tee -a "$out/results.txt"
      return 0
    fi
    rm -rf "$kept"; mkdir -p "$kept"; cp -a "$userdata" "$kept/userdata" && : > "$kept/ready"
  fi
  restore() { new_lane "$platform" "$own"; mkdir -p "$(dirname "$userdata")"; rm -rf "$userdata"; cp -a "$kept/userdata" "$userdata"; }
  name=$platform-$own-upgraded
  if wanted "$name"; then
    restore
    play "$platform" "$own" "$app" "$name" may 0 all kept
  fi
  name=$platform-$own-unfinished
  if [ "$own" != 2004 ] && wanted "$name"; then
    # An unfinished library must open with no preparation, which only a library of the generation
    # this build prepares can do: on an older one the build prepares every map again, as it
    # should. That is no fault of the build and no proof of anything, so the case is not run and
    # the results say why (the upgraded case above is the one that proves the older library).
    have=$(number_in "$kept/userdata/game-data/swbf2/.content/.prepare-swbf2.json" swbf2Version)
    makes=$(number_in "$app/resources/tools/content-version.json" swbf2)
    if [ -n "$have" ] && [ -n "$makes" ] && [ "$have" != "$makes" ]; then
      echo "SKIP $name: the kept library is too old for this case. The previous preview given prepared generation $have of the 2005 game and this build prepares generation $makes, so it prepares every map again and no library of that preview can open without a preparation. Give a previous preview that prepares generation $makes (--previous-$platform, once without --quick, which keeps its libraries) to run it." | tee -a "$out/results.txt"
    else
      restore
      unfinish "$userdata/game-data/swbf2/.content/.prepare-swbf2.json"
      play "$platform" "$own" "$app" "$name" none 0 all kept
    fi
  fi
}

for own in 2005 2004 both; do
  [ "$own" != 2005 ] && [ -z "$game2004" ] && continue
  [ "$own" != 2004 ] && [ -z "$game2005" ] && continue
  for platform in linux windows; do
    app=$app_linux previous=$prev_linux
    [ $platform = windows ] && { app=$app_windows; previous=$prev_windows; }
    [ -n "$app" ] || continue
    while [ "$(jobs -rp | wc -l)" -ge "$jobs" ]; do wait -n; done
    lane "$platform" "$own" "$app" "$previous" > "$out/lane-$platform-$own.log" 2>&1 &
  done
done
wait
# The lanes' libraries are several GB each; what a start left is in out/.
[ -n "${BFE_MATRIX_KEEP_LANES:-}" ] || rm -rf "$work/lane"
echo
sort "$out/results.txt"
took=$(( $(date +%s) - started ))
passed=$(grep -c "^PASS " "$out/results.txt"); failed=$(grep -c "^FAIL " "$out/results.txt"); skipped=$(grep -c "^SKIP " "$out/results.txt")
echo "first-start matrix: $passed passed, $failed failed, $skipped skipped in $((took / 60)) min $((took % 60)) s; everything is in $out"
[ "$failed" = 0 ] && [ "$passed" -gt 0 ]
