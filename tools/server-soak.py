"""Run both bot battles for ten minutes each against this checkout's release server (Linux)."""
import argparse
import http.client
import json
import os
from pathlib import Path
import socket
import statistics
import subprocess
import tempfile
import time

LOOPBACK = "127.0.0.1"
SECONDS = 600


def request(port, path, token=None):
    connection = http.client.HTTPConnection(LOOPBACK, port, timeout=3)
    try:
        if token:
            connection.request("POST", path, '{"action":"metrics"}', {
                "Content-Type": "application/json", "Authorization": "Bearer " + token,
            })
        else:
            connection.request("GET", path)
        response = connection.getresponse()
        payload = response.read(131073)
        if len(payload) > 131072:
            raise ValueError("oversized test response")
        if response.status != 200 and path != "/healthz":
            raise ValueError(f"{path} returned HTTP {response.status}")
        return json.loads(payload)
    finally:
        connection.close()


def rss_kib(pid):
    for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    raise RuntimeError("server process has no resident memory sample")


def battle(binary, content, mission, fixtures):
    with tempfile.TemporaryDirectory(prefix="bfe-server-soak-") as folder:
        state = Path(folder)
        with socket.socket() as game, socket.socket() as admin, socket.socket(type=socket.SOCK_DGRAM) as check_udp:
            game.bind((LOOPBACK, 0))
            game_port = game.getsockname()[1]
            check_udp.bind((LOOPBACK, game_port))
            admin.bind((LOOPBACK, 0))
            admin_port = admin.getsockname()[1]
        (state / "config.json").write_text(json.dumps({
            "data": str(content), "gamePort": game_port, "bind": LOOPBACK, "discovery": False,
            "onlineNoticeAccepted": False, "name": "Soak", "rotation": [mission],
            "minPlayers": 0, "aiUnitsPerTeam": 8, "ai": "classic",
        }), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith("BFE_")}
        env.update(PORT=str(admin_port), BFE_MASTER_URL="http://127.0.0.1:9")
        with (state / "server.log").open("w", encoding="utf-8") as log:
            child = subprocess.Popen([str(binary), "--serve", "--dir", folder], env=env, stdout=log, stderr=log)
            try:
                until = time.monotonic() + 120
                while True:
                    if child.poll() is not None or time.monotonic() >= until:
                        raise RuntimeError("server did not become ready")
                    try:
                        health = request(admin_port, "/healthz")
                    except OSError:
                        time.sleep(0.25)
                        continue
                    if health["multiplayerReady"]:
                        break
                    if health["status"] == "fault":
                        raise RuntimeError(health["error"])
                    time.sleep(0.25)
                token = (state / "operator-token").read_text(encoding="utf-8").strip()
                started = time.monotonic()
                next_sample = started
                samples = []
                sent = 0
                last = None
                with socket.socket(type=socket.SOCK_DGRAM) as probe:
                    while True:
                        now = time.monotonic()
                        if child.poll() is not None:
                            raise RuntimeError("server exited during battle")
                        if now >= next_sample:
                            health = request(admin_port, "/healthz")
                            info = request(game_port, "/info")
                            metrics = request(admin_port, "/admin", token)
                            if not health["multiplayerReady"] or metrics["worldTickErrors"] or metrics["worldTicksRefused"]:
                                raise RuntimeError(f"battle stopped making progress: {health}")
                            current = (info["query"], health["tick"], metrics["worldTickAttempts"], metrics["malformed"])
                            if last and current[0] == last[0] and any(a <= b for a, b in zip(current[1:], last[1:])):
                                raise RuntimeError(f"stalled battle or packet counters: {last} -> {current}")
                            last = current
                            samples.append(rss_kib(child.pid))
                            print(json.dumps({"mission": mission, "seconds": round(now - started), "rssKiB": samples[-1],
                                              "tick": current[1], "attempts": current[2], "malformed": current[3]}), flush=True)
                            next_sample += 10
                            if now - started >= SECONDS:
                                break
                        probe.sendto(fixtures[sent % len(fixtures)], (LOOPBACK, game_port))
                        sent += 1
                        time.sleep(0.25)
                warm = samples[12:]
                growth = statistics.median(warm[-6:]) - statistics.median(warm[:6])
                print(json.dumps({"mission": mission, "datagrams": sent, "elapsed": round(time.monotonic() - started, 2),
                                  "rssMinKiB": min(warm), "rssMaxKiB": max(warm), "rssGrowthKiB": growth}), flush=True)
                if growth > 16384 or max(warm) - min(warm) > 32768:
                    raise RuntimeError("resident memory did not plateau after warmup")
            except BaseException:
                print((state / "server.log").read_text(encoding="utf-8")[-8192:], flush=True)
                raise
            finally:
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("content", type=Path)
    args = parser.parse_args()
    corpus = Path(__file__).resolve().parents[1] / "rust/bfe-transport/tests/fixtures/discovery-datagrams.txt"
    for entry in ("swbf1/nab2:rep:conquest", "swbf2/spa6:cw:ass"):
        battle(args.binary.resolve(strict=True), args.content.resolve(strict=True), entry, corpus.read_bytes().splitlines())
