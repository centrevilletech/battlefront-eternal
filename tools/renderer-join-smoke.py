#!/usr/bin/env python3
"""Join a private bfeserver with real OpenGL and wgpu clients.

Requires built binaries and prepared game data. Run with --help for options.
The bench drives the normal Direct Connect and spawn paths. It also logs the
received world, which lets us check replication independently of the roster.
"""

import argparse
from collections import deque
from contextlib import closing
import http.client
import json
import math
import os
from pathlib import Path
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
from typing import NamedTuple
from urllib.parse import parse_qs

LOOPBACK = "127.0.0.1"
CLIENTS = {"opengl": "GLTest", "modern": "WGPUTest"}
MISSIONS = ("swbf1/bes1:rep:conquest", "swbf2/kam1:cw:con")
HZ = 60
PLAY_SECONDS = 3
TICKS = PLAY_SECONDS * HZ


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def remaining(deadline):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("mission deadline reached")
    return seconds


def request(port, route, deadline, token=None):
    with closing(http.client.HTTPConnection(LOOPBACK, port, timeout=min(2, remaining(deadline)))) as conn:
        if token is None:
            conn.request("GET", route)
        else:
            conn.request("POST", route, '{"action":"status"}',
                         {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        reply = conn.getresponse()
        require(reply.status == 200 or (route == "/healthz" and reply.status == 503),
                f"{route} returned HTTP {reply.status}")
        return json.loads(reply.read(131072))


def ports(guard):
    # The game serves both /info (TCP) and gameplay (UDP) on one port.
    guard.bind((LOOPBACK, 0))
    for _ in range(20):
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp, socket.socket() as admin:
            tcp.bind((LOOPBACK, 0))
            game = tcp.getsockname()[1]
            try:
                udp.bind((LOOPBACK, game))
            except OSError:
                continue
            admin.bind((LOOPBACK, 0))
            return game, admin.getsockname()[1]
    raise RuntimeError("no free loopback game port")


def environment(home, client, guard, display, *, shader_cache=None):
    home.mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith("BFE_")}
    # Online identity.key uses XDG_DATA_HOME independently of the settings.
    for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME",
                "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TMPDIR", "BFE_USER_DATA_DIR"):
        env[key] = str(home)
    # Share shaders across missions in this invocation only. The llvmpipe
    # vector width below can be incompatible with a user's existing cache.
    env["MESA_SHADER_CACHE_DIR"] = str(shader_cache or home)
    env.update(BFE_NO_DESKTOP_INTEGRATION="1", BFE_SCRIPT_TOOL=str(client),
               BFE_SCRIPT_TOOL_ARG="--mission-recorder",
               BFE_MASTER_URL=f"http://{LOOPBACK}:{guard.getsockname()[1]}")
    if display:
        for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        env.update(DISPLAY=display, XDG_RUNTIME_DIR=str(home))
        # llvmpipe's cold shader optimisation can exceed the join timeout.
        env.setdefault("GALLIVM_PERF", "nopt")
        env.setdefault("LP_NATIVE_VECTOR_WIDTH", "128")
        env.setdefault("LP_NUM_THREADS", "4")
    return env


def launch(children, root, name, command, env, *, pipe=False):
    with (root / f"{name}.log").open("wb") as log:
        proc = subprocess.Popen(command, cwd=root / name, env=env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE if pipe else log, stderr=log, start_new_session=True)
    children[name] = proc
    return proc


def private_display(children, root, deadline):
    (root / "xvfb").mkdir()
    proc = launch(children, root, "xvfb", ["Xvfb", "-displayfd", "1", "-screen", "0", "1280x720x24",
                                           "-nolisten", "tcp", "-noreset"], os.environ, pipe=True)
    with proc.stdout as pipe:
        require(select.select([pipe], [], [], min(10, remaining(deadline)))[0], "Xvfb readiness timed out")
        number = os.read(pipe.fileno(), 16).strip()
        require(number.isdigit(), "Xvfb did not return a display number")
        return ":" + number.decode("ascii")


def check_running(children):
    for name, proc in children.items():
        require(proc.poll() is None, f"{name} exited with status {proc.returncode}")


def stop(children):
    for force in (False, True):
        for proc in reversed(list(children.values())):
            if proc.poll() is None:
                try:
                    if os.name == "posix":
                        os.killpg(proc.pid, signal.SIGKILL if force else signal.SIGTERM)
                    elif force:
                        proc.kill()
                    else:
                        proc.terminate()
                except ProcessLookupError:
                    pass
        until = time.monotonic() + 3
        for proc in children.values():
            try:
                proc.wait(timeout=max(0, until - time.monotonic()))
            except subprocess.TimeoutExpired:
                pass
        if all(proc.returncode is not None for proc in children.values()):
            return
    raise RuntimeError("child process could not be reaped")


def write_json(path, data):
    path.write_text(json.dumps(data), encoding="utf-8")


def server_ready(children, root, admin, deadline):
    while True:
        check_running(children)
        time.sleep(min(0.2, remaining(deadline)))
        try:
            health = request(admin, "/healthz", deadline)
        except (ConnectionRefusedError, ConnectionResetError, TimeoutError):
            continue
        require(health["service"] == "bfeserver", "unexpected service on the control port")
        require(health["status"] != "fault", f"server fault: {health.get('error')}")
        if health["multiplayerReady"]:
            token = (root / "server" / "operator-token").read_text(encoding="utf-8").strip()
            require(token, "missing operator token")
            return token


def client_renderer(mode, openxr):
    return "openxr" if openxr and mode == "modern" else mode


def start_client(children, root, args, mode, map_id, game, env):
    home = root / mode
    name = CLIENTS[mode]
    requested = client_renderer(mode, args.openxr)
    write_json(home / "desktop-settings.json", dict(contentDir=str(args.content_dir), autoCheckUpdates=False,
                                                    discordPresence=False, enhancedSound=False))
    settings = dict(performancePreset="minimum", renderScale=0.5, shadows="off", upscaler="off",
                    waterQuality="low", antialiasing="off", bumpMapping=False, softFocus=False, bloom=False,
                    bloomSwbf2=False, lampLighting=False, viewDistance="short", textureCompression=True,
                    menuTheme="eternal", renderer=requested, playerName=name)
    write_json(home / "player-settings.json", dict(complete=True, profileName=name, privacyNoticeAccepted=False,
                                                   values=settings))
    env.update(BFE_RENDERER=requested, BFE_BENCH=f"map={map_id}&join={LOOPBACK}:{game}&out=bench.jsonl&again=1")
    command = [args.client_bin, "--content-dir", args.content_dir, "--no-audio", "--skip-update-check",
               "--width", "426", "--height", "240", "--record"]
    if mode == "opengl":
        command.append("--desktop-gl")
    launch(children, root, mode, command, env)


def check_info(info, mission, game):
    family, rest = mission.split("/")
    map_id, side, mode = rest.split(":")
    battle = info["battle"]
    expected_map = map_id if family == "swbf1" else f"{family}/{map_id}"
    require(info["port"] == game and info["rotation"] == [mission] and battle["map"] == expected_map
            and battle["mode"] == mode and battle["side" if family == "swbf1" else "era"] == side,
            "unexpected game server mission")
    query = parse_qs(info["query"].lstrip("?"))
    match = query.get("match", [])
    require(query.get("map") == [expected_map] and len(match) == 1 and re.fullmatch("[0-9a-f]{32}", match[0]),
            "missing or invalid match identity")
    require(info["content"] == info["fingerprint"] and re.fullmatch("bfe-content-sha256-[0-9a-f]{64}", info["content"]),
            "server did not report one content fingerprint")
    return match[0]


def check_replay(home, info, family, map_id):
    # The in-progress recording already has the client's admitted content
    # identity. Read just the header, never a file left over from another run.
    files = [p for p in (home / "replays").glob("*") if p.suffix in (".partial", ".bfereplay")]
    if not files:
        return False
    require(len(files) == 1, "multiple client recordings")
    with files[0].open("rb") as replay:
        prefix = replay.read(16)
        if len(prefix) < 16:
            return False
        magic, version, size = struct.unpack("<8sII", prefix)
        require(magic == b"BFEREPL\0" and version == 1 and 0 < size <= 2 * 1024 * 1024, "invalid replay header")
        body = replay.read(size)
        if len(body) != size:
            return False
    header = json.loads(body)
    require(header["source"] == "Client" and header["family"] == family and header["map"] == map_id
            and header["setup"]["mode"] == info["battle"]["mode"] and not header["setup"]["scores_only"]
            and header["tick_rate"] == HZ, f"{home.name} recorded the wrong battle or spectator view")
    for field in ("protocol", "simulation", "fingerprint"):
        require(header[field] == info[field], f"{home.name} {field} differs from server")
    # Replay headers omit the live match token and the server bot count.
    query = parse_qs(info["query"].lstrip("?"))
    recorded = parse_qs(header["query"].lstrip("?"))
    for field in ("map", "side", "mode", "seed"):
        require(recorded.get(field) == query.get(field), f"{home.name} replay disagrees on {field}")
    return True


def roster(status, pid):
    require(status["ok"] and status["multiplayerReady"] and status["pid"] == pid, "wrong or unready server")
    transport = status["transport"]
    require(not transport["worldTickErrors"] and not transport["worldTicksRefused"], "failed server ticks")
    players = {}
    for player in status["players"]:
        net = player["net"]
        path = net["path"]
        require(net["transport"] == "udp" and path["kind"] == "direct" and path["address"] == LOOPBACK
                and player["address"] == LOOPBACK, "unexpected non-loopback session")
        players[player["name"]] = (player["id"], net["totalPacketsIn"], net["totalPacketsOut"])
    require(len(players) == len(status["players"]) and set(players) <= set(CLIENTS.values()), "unexpected server roster")
    if len(players) == 2:
        require(len({p[0] for p in players.values()}) == 2, "clients share an identity")
        require(transport["sessionsActive"] == 2, "expected two active sessions")
    return players


def packet_deltas(initial, players):
    require(initial.keys() == players.keys() and all(initial[k][0] == p[0] for k, p in players.items()),
            "one of the two player sessions changed or left")
    return {name: [p[i] - initial[name][i] for i in (1, 2)] for name, p in players.items()}


class Sample(NamedTuple):
    tick: int
    player: int
    team: int
    position: tuple
    units: dict


class Bench:
    """Consume only complete JSONL rows while the client is still writing."""

    def __init__(self, home, map_id):
        self.path = home / "bench.jsonl"
        self.map_id = map_id
        self.offset = 0
        self.columns = None
        self.samples = deque(maxlen=HZ * 10)
        self.tick = 0

    def read(self):
        if not self.path.exists():
            return
        with self.path.open("rb") as stream:
            stream.seek(self.offset)
            for _ in range(240):
                line = stream.readline(2 * 1024 * 1024)
                require(len(line) < 2 * 1024 * 1024, "oversized bench row")
                if not line.endswith(b"\n"):
                    return
                self.offset = stream.tell()
                row = json.loads(line)
                if self.columns is None:
                    require(row["bench"] == 1 and row["build"] == "native" and row["map"] == self.map_id
                            and row["hz"] == HZ, "unexpected bench header")
                    self.columns = [row["unitColumns"].index(key) for key in ("id", "kind", "team", "alive", "x", "y", "z")]
                    continue
                rules = row.get("rules", {})
                require(not (rules.get("gameOver") or rules.get("over")), "battle ended before the smoke completed")
                player = row["player"]
                tick = player["auth"]["tick"]
                require(tick >= self.tick, "authority tick moved backwards")
                if not player["alive"] or player["spawnScreen"] or player["team"] not in (1, 2):
                    self.samples.clear()
                elif tick > self.tick:
                    units = {}
                    for unit in row["units"]:
                        entity, kind, team, alive, x, y, z = (unit[i] for i in self.columns)
                        if alive:
                            units[entity] = (kind, team, (x, y, z))
                    self.samples.append(Sample(tick, player["id"], player["team"], tuple(player["auth"]["pos"]), units))
                self.tick = tick


def aligned(left, right):
    # Lower frame rates and interpolation can give the two clients different
    # samples. Match distinct authority ticks no more than 200 ms apart.
    a, b = iter(left), iter(right)
    x, y = next(a, None), next(b, None)
    while x and y:
        if x.tick < y.tick - HZ // 5:
            x = next(a, None)
        elif y.tick < x.tick - HZ // 5:
            y = next(b, None)
        else:
            yield x, y
            x, y = next(a, None), next(b, None)


def positions_agree(left, right):
    # Allow for tick skew, quantisation and interpolation of a moving unit.
    return math.dist(left, right) <= 2


def sees_peer(view, peer):
    unit = view.units.get(peer.player)
    return unit is not None and unit[1] == peer.team and positions_agree(unit[2], peer.position)


def mutual_views(left, right):
    return [(a, b) for a, b in aligned(left, right)
            if a.player != b.player and sees_peer(a, b) and sees_peer(b, a)]


def travel(start, end):
    return math.hypot(end[0] - start[0], end[2] - start[2])


def player_motion(origin, pairs):
    distances = {}
    for i, mode in enumerate(CLIENTS):
        own, peer = origin[i], origin[1 - i]
        start = peer.units[own.player][2]
        # Both the authority's correction for this player and the other
        # client's view of the player must independently show the movement.
        distances[mode] = 0
        for pair in pairs:
            current, other = pair[i], pair[1 - i]
            if current.player != own.player or current.tick <= own.tick or other.tick <= peer.tick:
                continue
            distance = min(travel(own.position, current.position), travel(start, other.units[own.player][2]))
            distances[mode] = max(distances[mode], distance)
    return distances


def replication(left, right, origin=None):
    """Prove two live players and the same moving actor in both world views."""
    pairs = mutual_views(left, right)
    if len(pairs) < 4:
        return None
    first, last = pairs[0], pairs[-1]
    span = [max(s.tick for s in first), min(s.tick for s in last)]
    if span[1] - span[0] < TICKS:
        return None
    result = dict(ticks=span, pairedSamples=len(pairs), entities={mode: s.player for mode, s in zip(CLIENTS, last)})
    if origin:
        distances = player_motion(origin, pairs)
        if min(distances.values()) < 1:
            return None
        result["controlledMovementMeters"] = {k: round(v, 2) for k, v in distances.items()}
    starts = {}
    if any((a.player, b.player) != (first[0].player, first[1].player) for a, b in pairs):
        return None
    for a, b in pairs:
        for entity in a.units.keys() & b.units.keys():
            u, v = a.units[entity], b.units[entity]
            if u[:2] != v[:2] or not positions_agree(u[2], v[2]):
                continue
            key = (entity, *u[:2])
            tick, x, y = starts.setdefault(key, (a.tick, u[2], v[2]))
            distance = min(travel(x, u[2]), travel(y, v[2]))
            if a.tick - tick >= HZ // 2 and distance >= 1:
                result["motion"] = dict(entity=entity, kind=u[0], meters=round(distance, 2), ticks=[tick, a.tick])
                return result
    return None


def move_players(children, root, display, deadline, modes=CLIENTS, key="w"):
    """Exercise the normal key path only inside the X server this test owns."""
    require("xvfb" in children and re.fullmatch(r":\d+", display), "movement requires private Xvfb")
    env = dict(DISPLAY=display, HOME=str(root), PATH=os.environ.get("PATH", os.defpath))

    def xdo(*args):
        check_running(children)
        return subprocess.check_output(["xdotool", *args], cwd=root, env=env, encoding="utf-8",
                                       timeout=min(3, remaining(deadline))).strip()

    for mode in modes:
        pid = str(children[mode].pid)
        window = xdo("search", "--onlyvisible", "--pid", pid)
        require(window.isdigit() and xdo("getwindowpid", window) == pid, f"ambiguous {mode} window")
        xdo("windowfocus", "--sync", window, "keydown", key)
        try:
            time.sleep(min(2.2, remaining(deadline)))
        finally:
            xdo("keyup", key)


class MovementProbe:
    """A spawn can face a barrier. Try another direction for a blocked avatar."""

    def __init__(self):
        self.reset()

    def reset(self):
        self.origin = None
        self.directions = iter(("w", "a", "s", "d"))
        self.retry_tick = 0

    def command(self, views):
        if self.origin and any(not v or v[0].tick > start.tick
                               for v, start in zip(views, self.origin)):
            # A death clears the samples. Never count respawning as a walk.
            self.reset()
        pairs = mutual_views(*views)
        if not pairs:
            return None
        if self.origin is None:
            self.origin = pairs[-1]
        tick = min(s.tick for s in pairs[-1])
        if tick < self.retry_tick:
            return None
        distances = player_motion(self.origin, pairs)
        blocked = [mode for mode in CLIENTS if distances[mode] < 1]
        if not blocked:
            return None
        key = next(self.directions, None)
        if not key:
            return None
        self.retry_tick = tick + HZ * (3 * len(blocked) + 2)
        return blocked, key


def renderer(log, mode, game, map_id):
    for failure in ("using OpenGL for this", "battle admission failed", "display admission failed",
                    "battle stopped:", "bench: log failed", "panicked at", "VUID-"):
        require(failure not in log, f"{mode}: {failure}")
    require("validation error" not in log.lower(), f"{mode}: graphics validation error")
    if mode == "openxr":
        for failure in ("graphics: OpenXR unavailable", "graphics: OpenXR stopped"):
            require(failure not in log, failure)
    active = re.search(r"^startup: active renderer (\w+)\n", log, re.MULTILINE)
    if active:
        require(active[1] == mode, f"{mode} client selected {active[1]}")
    if not active or f"online join: {LOOPBACK}:{game} answered" not in log:
        return None
    if f"bench: battle 1 started map={map_id}\n" not in log:
        return None
    if mode == "opengl":
        require("graphics: wgpu Slint pages" not in log, "OpenGL client used wgpu pages")
        return "OpenGL" if "desktop OpenGL context" in log else None
    backend = re.search(r"^graphics: wgpu (\w+) on ", log, re.MULTILINE)
    if backend and "graphics: wgpu battle HUD " in log:
        if mode == "openxr":
            require(backend[1] == "Vulkan", f"unexpected OpenXR backend {backend[1]}")
            if ("graphics: OpenXR stereo battle frame submitted\n" not in log
                    or "graphics: wgpu battle HUD native\n" not in log):
                return None
            return "wgpu Vulkan OpenXR"
        require(backend[1] in ("Vulkan", "Metal", "Dx12"), f"unexpected wgpu backend {backend[1]}")
        return "wgpu " + backend[1]
    return None


def play(children, root, mission, game, admin, token, info, deadline, move_display, openxr):
    family, rest = mission.split("/")
    map_id = rest.split(":")[0]
    benches = {mode: Bench(root / mode, map_id) for mode in CLIENTS}
    recorded = set()
    baseline = None
    movement = MovementProbe() if move_display else None
    while True:
        check_running(children)
        backends = {}
        for mode, bench in benches.items():
            log = (root / f"{mode}.log").read_text(encoding="utf-8", errors="replace")
            backends[mode] = renderer(log, client_renderer(mode, openxr), game, map_id)
            if mode not in recorded and check_replay(root / mode, info, family, map_id):
                recorded.add(mode)
            bench.read()
        status = request(admin, "/admin", deadline, token)
        players = roster(status, children["server"].pid)
        if baseline is None and len(players) == 2:
            baseline = time.monotonic(), status["tick"], players
            print(f"{mission}: both players connected, checking live replication", file=sys.stderr, flush=True)
        if baseline:
            started, tick, initial = baseline
            traffic = packet_deltas(initial, players)
            if (time.monotonic() - started >= PLAY_SECONDS and status["tick"] - tick >= TICKS
                    and len(recorded) == 2 and all(backends.values()) and all(min(d) > 0 for d in traffic.values())):
                views = [b.samples for b in benches.values()]
                if movement:
                    command = movement.command(views)
                    if command:
                        move_players(children, root, move_display, deadline, *command)
                        continue
                    if movement.origin is None:
                        time.sleep(0.25)
                        continue
                evidence = replication(*views, movement.origin if movement else None)
                if evidence and evidence["ticks"][1] - tick >= TICKS:
                    current = request(game, "/info", deadline)
                    for field in ("id", "query", "fingerprint", "protocol", "simulation"):
                        require(current[field] == info[field], f"server {field} changed during the test")
                    match = check_info(current, mission, game)
                    require(current["players"] == 2, "game endpoint did not confirm both players")
                    check_running(children)
                    return dict(ok=True, mission=mission, gamePort=game, match=match, fingerprint=info["fingerprint"],
                                renderers=backends, serverTicks=[tick, status["tick"]],
                                roster={k: v[0][:12] for k, v in players.items()}, packetsInOut=traffic,
                                replication=evidence)
        if time.monotonic() >= deadline - 0.3:
            samples = {k: (v.tick, len(v.samples)) for k, v in benches.items()}
            detail = ""
            if movement:
                distances = player_motion(movement.origin, mutual_views(*(b.samples for b in benches.values()))) if movement.origin else None
                detail = f", observed player movement={distances}"
            raise TimeoutError(f"no verified play, players={list(players)}, renderers={backends}, "
                               f"recordings={sorted(recorded)}, (tick, live samples)={samples}{detail}")
        time.sleep(0.25)


def run(args, mission, root):
    deadline = time.monotonic() + args.timeout
    children = {}
    with socket.socket() as guard:
        try:
            display = private_display(children, root, deadline) if args.xvfb else None
            game, admin = ports(guard)
            state = root / "server"
            env = environment(state, args.client_bin, guard, display)
            env.update(PORT=str(admin), BFE_BIND=LOOPBACK)
            config = dict(name="RendererTest", data=str(args.content_dir), gamePort=game, bind=LOOPBACK,
                          discovery=False, onlineNoticeAccepted=False, relayPolicy="never", rotation=[mission],
                          minPlayers=2, maxPlayers=2, autoSpawn=True, spawnWave=0, spawnProtection=10,
                          ai="classic", aiUnitsPerTeam=8)
            write_json(state / "config.json", config)
            launch(children, root, "server", [args.server_bin, "--serve", "--dir", state], env)
            token = server_ready(children, root, admin, deadline)
            info = request(game, "/info", deadline)
            check_info(info, mission, game)
            print(f"{mission}: joining {LOOPBACK}:{game}", file=sys.stderr, flush=True)
            for mode in CLIENTS:
                env = environment(root / mode, args.client_bin, guard, display, shader_cache=root.parent)
                start_client(children, root, args, mode, mission.split("/")[1].split(":")[0], game, env)
            return play(children, root, mission, game, admin, token, info, deadline,
                        display if args.move_players else None, args.openxr)
        except Exception:
            for name, proc in children.items():
                if name == "xvfb" and proc.poll() is None:
                    continue
                log = (root / f"{name}.log").read_text(encoding="utf-8", errors="replace")
                for line in log.splitlines()[-8:]:
                    if not line.startswith("bench world census:"):
                        print(f"{name}> {line[:300]}", file=sys.stderr)
            raise
        finally:
            stop(children)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-bin", required=True, type=Path, help="built bfe-client with both renderers")
    parser.add_argument("--server-bin", required=True, type=Path, help="matching bfeserver")
    parser.add_argument("--content-dir", required=True, type=Path, help="prepared content root for both peers and server")
    parser.add_argument("--mission", action="append", help=f"repeatable rotation entry, defaults to {', '.join(MISSIONS)}")
    parser.add_argument("--timeout", type=int, default=180, help="seconds per mission including startup (default 180)")
    parser.add_argument("--openxr", action="store_true",
                        help="require the wgpu player to submit a stereo battle frame to an OpenXR runtime")
    parser.add_argument("--xvfb", action="store_true", default=sys.platform == "linux" and not os.environ.get("DISPLAY"),
                        help="use a private Xvfb display (automatic on Linux without DISPLAY)")
    parser.add_argument("--move-players", action="store_true",
                        help="use xdotool in private Xvfb and require both players' movement in both views")
    args = parser.parse_args()
    if args.move_players and (not args.xvfb or not shutil.which("xdotool")):
        parser.error("--move-players requires --xvfb and xdotool")
    if not 1 <= args.timeout <= 600:
        parser.error("--timeout must be between 1 and 600 seconds")
    for mission in args.mission or MISSIONS:
        if not re.fullmatch(r"swbf[12]/[a-z0-9_]+:[a-z0-9_]+:[a-z0-9_]+", mission):
            parser.error(f"expected a family/map:side:mode mission, got {mission!r}")
    for label in ("client_bin", "server_bin", "content_dir"):
        path = getattr(args, label).resolve()
        if not (path.is_dir() if label == "content_dir" else path.is_file() and os.access(path, os.X_OK)):
            parser.error(f"invalid {label}: {path}")
        setattr(args, label, path)
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    with tempfile.TemporaryDirectory(prefix="bfe-join-") as tmp:
        for mission in args.mission or MISSIONS:
            try:
                with tempfile.TemporaryDirectory(dir=tmp) as root:
                    result = run(args, mission, Path(root))
                    print(json.dumps(result, sort_keys=True), flush=True)
            except (RuntimeError, OSError, ValueError, KeyError, TypeError, http.client.HTTPException,
                    subprocess.SubprocessError) as error:
                print(f"{mission} failed: {error}", file=sys.stderr)
                return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
