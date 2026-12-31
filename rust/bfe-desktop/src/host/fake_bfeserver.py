#!/usr/bin/env python3
import http.server
import json
import os
import sys
import threading
import time

# How a stop winds down (the tests set both): seconds between the stop request and the listeners closing,
# and what /admin "status" answers meanwhile ("stopping" from bfeserver; "running" from earlier releases).
STOP_LINGER = 0.0
STOPPING_STATUS = "running"
LOADING_POLLS = 0
FAULT = None

state_dir = os.environ["BFE_STATE_DIR"]
admin_port = int(os.environ["PORT"])
with open(os.path.join(state_dir, "config.json"), "r", encoding="utf-8") as f:
    cfg = json.load(f)
game_port = int(cfg["gamePort"])
token = "a" * 64
token_path = os.path.join(state_dir, "operator-token")
with open(token_path, "w", encoding="utf-8") as f:
    f.write(token)
os.chmod(token_path, 0o600)

started_at = int(time.time() * 1000)
stop_event = threading.Event()
commands = []

class AdminHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        payload = json.dumps({"error": FAULT}).encode("utf-8")
        self.send_response(503 if FAULT else 200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
    def do_POST(self):
        if self.path != "/admin":
            self.send_response(404)
            self.end_headers()
            return
        auth = self.headers.get("Authorization", "")
        if auth != f"Bearer {token}":
            self.send_response(401)
            self.end_headers()
            return
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        action = body.get("action")
        commands.append(body)
        print(f"admin_action:{action}", flush=True)
        if action == "status":
            status = "loading" if len(commands) <= LOADING_POLLS else "fault" if FAULT else "running"
            resp = {
                "status": STOPPING_STATUS if stop_event.is_set() else status,
                "tick": 120,
                "pid": os.getpid(),
                "startedAt": started_at,
                "bans": [],
                "players": [{"id": "b" * 64, "name": "PilotOne", "rtt": 12.5, "connectionNumber": 7, "team": 2,
                             "teamName": "Republic", "kills": 3, "deaths": 1, "points": 12}],
                "battle": {"match": "m1", "entry": "nab2:rep:conquest", "next": "end1:all:conquest",
                           "previous": "nab1:rep:conquest", "once": None, "resume": None, "pending": False},
            }
        elif action == "stop":
            resp = {"ok": True}
            print("bfeserver stopping: unregistering service and closing sessions", flush=True)
            stop_event.set()
        else:
            resp = {"ok": True, "received": body}
        refused = None
        if action == "change-battle" and body.get("match") != "m1":
            refused = "That battle is over."
        if action == "kick" and body.get("connection", 7) != 7:
            refused = "That player has already left."
        payload = json.dumps({"error": refused} if refused else resp).encode("utf-8")
        self.send_response(400 if refused else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

class InfoHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path != "/info":
            self.send_response(404)
            self.end_headers()
            return
        resp = {
            "id": "c" * 64,
            "name": cfg["name"],
            "query": "?map=nab2&side=rep&ai=classic&seed=1&match=" + ("d" * 32),
            "fingerprint": "bfe-content-sha256-" + ("e" * 64),
            "content": "bfe-content-sha256-" + ("e" * 64),
            "players": 1,
            "maxPlayers": cfg["maxPlayers"],
            "port": game_port,
            "uptime": 5,
            "battle": {
                "map": "nab2",
                "mapName": "Naboo: Theed",
                "side": "rep",
                "era": "cw",
                "mode": "conquest",
            },
        }
        payload = json.dumps(resp).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

admin_srv = http.server.ThreadingHTTPServer(("127.0.0.1", admin_port), AdminHandler)
info_srv = http.server.ThreadingHTTPServer(("127.0.0.1", game_port), InfoHandler)
threading.Thread(target=admin_srv.serve_forever, daemon=True).start()
threading.Thread(target=info_srv.serve_forever, daemon=True).start()
print("bfeserver service started; control menu: bfeserver", flush=True)

while not stop_event.is_set():
    time.sleep(0.05)

# Winding down (unregistering, closing sessions): /admin still answers, the operator endpoint closes last.
time.sleep(STOP_LINGER)
info_srv.shutdown()
info_srv.server_close()
admin_srv.shutdown()
admin_srv.server_close()
print("bfeserver stopped", flush=True)
