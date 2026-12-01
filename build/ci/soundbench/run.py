#!/usr/bin/env python3
"""One Enhanced sound stage run over synthetic battles, driven as tools/prepare.py drives it.

    python run.py GEN WORK --jobs 4 [--memory-mb M] [--ballast-mb B] [--label L] [--timeout S]

GEN is gen.py's output (copied fresh into WORK/content first). As SoundStage does: one
`enhance_audio.py --plan-streams` run, then one `--serve` service (here traced.py, the same tool
with timing) with the plan's workers and memory, four battles in its hands at once, each handed
over on its standard input and waited for. Without --memory-mb the service gets what
prepare.sound_plan gives (the memory free less the reserve, at most 256 MB a core and at least
1.5 GB, less this process's own and 160 MB). --ballast-mb first starts a process that holds that
much memory for the whole run. Writes WORK/result.json: the run's wall time, each battle's,
items by kind, lock waits, processes started, fsync, worker start-up, items in flight over time
and the memory reported; prints a short summary.
"""

import argparse
import json
import os
import queue
import shutil
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = Path(os.environ.get("SB_TOOLS") or HERE.parents[2] / "tools")
sys.path.insert(0, str(TOOLS))
MB = 1 << 20
QUEUED = 4


def plan_memory(jobs):
    import zero_memory as zm
    ceiling = max(1536, 256 * jobs) * MB
    held = zm.own_private() + 160 * MB
    return max(256 * MB, min(zm.budget(), ceiling) - held)


BALLAST = """
import sys, time
import numpy as np
block = np.ones(int(sys.argv[1]) * 131072)
print("ready", flush=True)
sys.stdin.read()
"""


def pct(values, p):
    if not values:
        return None
    values = sorted(values)
    return values[min(len(values) - 1, int(p * len(values)))]


def summarise(work, started, ended_at, events, args, memory_mb):
    trace = work / "trace"
    lines = []
    for path in trace.glob("*.jsonl"):
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                lines.append(json.loads(line))
            except ValueError:
                pass
    items = [e for e in lines if e.get("ev") == "item"]
    by_kind = {}
    for kind in ("sample", "segment"):
        mine = [e for e in items if e["kind"] == kind]
        made = [e for e in mine if not e["busy"]]
        dur = [e["end"] - e["begin"] for e in made]
        by_kind[kind] = {
            "count": len(mine), "made_or_reused": len(made), "busy_returns": sum(1 for e in mine if e["busy"]),
            "errors": sum(1 for e in mine if e["error"]),
            "seconds_sum": round(sum(dur), 2), "mean": round(statistics.mean(dur), 4) if dur else None,
            "p50": round(pct(dur, .5), 4) if dur else None, "p95": round(pct(dur, .95), 4) if dur else None,
            "max": round(max(dur), 3) if dur else None,
            "lock_wait_sum": round(sum(e["lock"] for e in mine), 2),
            "lock_wait_max": round(max((e["lock"] for e in mine), default=0), 3),
            "popen": sum(e["popen"] for e in mine), "popen_s": round(sum(e["popen_s"] for e in mine), 2),
            "encode_s": round(sum(e["encode_s"] for e in mine), 2),
            "fsync_n": sum(e["fsync_n"] for e in mine), "fsync_s": round(sum(e["fsync"] for e in mine), 2),
        }
    starts = [e for e in lines if e.get("ev") == "start"]
    service = next((e for e in starts if e["role"] == "service"), None)
    workers = [e for e in starts if e["role"] == "worker"]
    first_item = {}
    for e in items:
        first_item[e["pid"]] = min(first_item.get(e["pid"], e["begin"]), e["begin"])
    ticks = sorted((e for e in lines if e.get("ev") == "tick"), key=lambda e: e["t"])
    jobs = args.jobs
    full = sum(1 for e in ticks if e["inflight"] >= jobs)
    memory = next((e for e in lines if e.get("ev") == "memory"), {})
    battles = [e for e in lines if e.get("ev") == "battle"]
    again = [e for e in lines if e.get("ev") == "again"]
    result = {
        "label": args.label, "platform": sys.platform, "cpus": os.cpu_count(), "jobs": jobs, "memory_mb": memory_mb,
        "ballast_mb": args.ballast_mb, "wall_s": round(ended_at - started, 1),
        "battles": events,
        "items": by_kind,
        "requeued": len(again),
        "battle_setup_s": {e["battle"]: round(e["setup"], 2) for e in battles},
        "battle_items": {e["battle"]: e["items"] for e in battles},
        "service": {"start_after_launch_s": round(service["started"] - started, 2) if service else None,
                    "import_s": round(service["imported"], 2) if service else None},
        "workers": {
            "count": len(workers),
            "import_s": sorted(round(e["imported"], 2) for e in workers),
            "process_start_s": sorted(round(e["started"] - service["t"], 2) for e in workers) if service else None,
            "first_item_after_service_s": sorted(round(t - service["t"], 2) for t in first_item.values()) if service else None,
        },
        "inflight": {
            "ticks": len(ticks),
            "mean": round(statistics.mean(e["inflight"] for e in ticks), 2) if ticks else None,
            "share_full": round(full / len(ticks), 3) if ticks else None,
            "histogram": {str(n): sum(1 for e in ticks if e["inflight"] == n) for n in range(0, jobs + 1)},
        },
        "memory": {
            "total_mb": (memory.get("total") or 0) // MB, "free_mb": (memory.get("free") or 0) // MB,
            "available_mb": (memory.get("available") or 0) // MB, "budget_mb": (memory.get("budget") or 0) // MB,
            "reserve_mb": (memory.get("reserve") or 0) // MB,
            "available_min_mb": min((e["available"] or 0) for e in ticks) // MB if ticks else None,
            "service_own_max_mb": max((e["own"] or 0) for e in ticks) // MB if ticks else None,
        },
    }
    # In flight over time, every 5 s (for the report's picture).
    result["timeline"] = [[round(e["t"] - started), e["inflight"], (e["available"] or 0) // MB]
                          for e in ticks[::5]]
    return result


def processes():
    """The process list (pid, parent, command line), for a dump."""
    if os.name == "nt":
        command = ["powershell", "-NoProfile", "-Command",
                   "Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'python|ffmpeg|conhost' } | "
                   "Select-Object ProcessId,ParentProcessId,ThreadCount,WorkingSetSize,CommandLine | Format-List | Out-String -Width 400"]
    else:
        command = ["ps", "-eo", "pid,ppid,stat,wchan:24,etime,args"]
    try:
        return subprocess.run(command, capture_output=True, text=True, timeout=60).stdout
    except (OSError, subprocess.SubprocessError) as error:
        return f"process list failed: {error}"


def python_pids(text):
    pids = []
    if os.name == "nt":
        pid = None
        for line in text.splitlines():
            if line.startswith("ProcessId"):
                pid = int(line.split(":", 1)[1])
            elif line.startswith("CommandLine") and pid and "python" in line.lower() and "run.py" not in line:
                pids.append(pid)
    else:
        for line in text.splitlines()[1:]:
            parts = line.split(None, 5)
            if len(parts) == 6 and "python" in parts[5] and ("enhance_audio" in parts[5] or "traced.py" in parts[5]
                                                            or "multiprocessing" in parts[5]):
                pids.append(int(parts[0]))
    return pids


def dump(work, reason):
    """Where every process waits: the process list, py-spy's stacks (native too) when it is there, and
    the faulthandler stacks the processes write themselves (SB_STACKS)."""
    text = [f"== {reason} at {time.strftime('%H:%M:%S')}", processes()]
    spy = shutil.which("py-spy")
    for pid in python_pids(text[1]):
        if spy:
            try:
                out = subprocess.run([spy, "dump", "--native", "--pid", str(pid)], capture_output=True, text=True,
                                     timeout=60)
                text.append(f"== py-spy {pid}\n{out.stdout}\n{out.stderr}")
            except (OSError, subprocess.SubprocessError) as error:
                text.append(f"== py-spy {pid} failed: {error}")
    with open(work / "hang-dump.txt", "a", encoding="utf-8") as handle:
        handle.write("\n".join(text) + "\n")
    print("\n".join(text)[:20000], flush=True)


def kill_tree(process):
    if process.poll() is not None:
        return
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
    else:
        try:
            os.killpg(process.pid, 9)
        except OSError:
            process.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("gen", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--memory-mb", type=int, default=0)
    parser.add_argument("--ballast-mb", type=int, default=0)
    parser.add_argument("--label", default="")
    parser.add_argument("--timeout", type=float, default=3600)
    parser.add_argument("--stall", type=float, default=240, help="a hang: no output from the sound for this long")
    parser.add_argument("--stacks", type=float, default=0, help="every process dumps its stacks this often (s)")
    parser.add_argument("--plain", action="store_true", help="tools/enhance_audio.py itself, not traced.py")
    parser.add_argument("--mode", choices=("serve", "single"), default="serve",
                        help="serve: one --serve service (preview 398); single: one enhance_audio.py per battle (390)")
    parser.add_argument("--no-window", action="store_true",
                        help="Windows: run as the desktop app runs prepare.py (no console window, stdin a file)")
    parser.add_argument("--inner", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()

    if args.no_window and not args.inner and os.name == "nt":
        args.work.mkdir(parents=True, exist_ok=True)
        lock = args.work.parent / f"{args.work.name}.lock"
        lock.write_bytes(b"")
        with open(lock, "rb") as stdin:
            inner = subprocess.Popen([sys.executable, "-u", __file__, *sys.argv[1:], "--inner"], stdin=stdin,
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=0x08000000)
            for line in inner.stdout:
                sys.stdout.buffer.write(line)
                sys.stdout.flush()
            return inner.wait()

    work = args.work.resolve()
    shutil.rmtree(work, ignore_errors=True)
    content = work / "content"
    shutil.copytree(args.gen / "audio", content / "audio")
    (work / "game").mkdir(parents=True)
    battles = json.loads((args.gen / "battles.json").read_text())
    env = dict(os.environ, BFE_FAMILY="swbf2", BFE_CONTENT_DIR=str(content), BFE_GAME_DIR=str(work / "game"),
               SB_TRACE=str(work / "trace"), SB_TOOLS=str(TOOLS), PYTHONUNBUFFERED="1", PYTHONDONTWRITEBYTECODE="1",
               PYTHONIOENCODING="utf-8")
    env.pop("PYTHONPATH", None)
    if args.stacks:
        env["SB_STACKS"] = str(args.stacks)
        env["PYTHONPATH"] = str(HERE / "stacks")
    os.environ.update({k: env[k] for k in ("BFE_FAMILY", "BFE_CONTENT_DIR", "BFE_GAME_DIR")})

    ballast = None
    if args.ballast_mb:
        ballast = subprocess.Popen([sys.executable, "-c", BALLAST, str(args.ballast_mb)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, text=True)
        ballast.stdout.readline()

    memory = args.memory_mb * MB if args.memory_mb else plan_memory(args.jobs)
    session = content / ".locks" / "streams-bench"
    session.mkdir(parents=True)
    log = open(work / "service.log", "w", encoding="utf-8")
    log_lock = threading.Lock()
    started = time.time()
    activity = {"last": started, "progress": 0, "lines": 0}
    plan = subprocess.run([sys.executable, "-u", str(TOOLS / "enhance_audio.py"), "--plan-streams", *battles,
                           "--stream-session", str(session)], env=env, cwd=TOOLS.parent,
                          stdout=log, stderr=subprocess.STDOUT)
    plan_s = time.time() - started
    print(f"[{args.label}] plan-streams {plan_s:.1f} s code {plan.returncode}", flush=True)
    tool = TOOLS / "enhance_audio.py" if args.plain else HERE / "traced.py"
    popen_extra = {} if os.name == "nt" else {"start_new_session": True}
    answers = {name: queue.Queue() for name in battles}
    children = []

    def pump(process, own=None):
        """A sound process's output: battle ends to their steps, progress counted, the rest to the log."""
        for line in process.stdout:
            activity["last"] = time.time()
            activity["lines"] += 1
            if line.startswith("@@"):
                try:
                    event = json.loads(line[2:])
                except ValueError:
                    event = {}
                if event.get("event") == "battle" and event.get("battle") in answers:
                    answers[event["battle"]].put(event)
                    continue
                if event.get("event") == "progress":
                    activity["progress"] += 1
                    continue
            with log_lock:
                log.write(line)
                log.flush()
        code = process.wait()
        if own is not None:
            answers[own].put({"ok": code == 0, "tail": [f"exit {code}"]})
        else:
            for q in answers.values():
                q.put({"ok": False, "tail": ["service ended"]})

    service = None
    if args.mode == "serve":
        service = subprocess.Popen([sys.executable, "-u", str(tool), "--serve", "--jobs", str(args.jobs),
                                    "--memory-mb", str(memory // MB)], cwd=TOOLS.parent,
                                   env=dict(env, BFE_STEP_PROGRESS="1"), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace", bufsize=1,
                                   **popen_extra)
        children.append(service)
        threading.Thread(target=pump, args=(service,), daemon=True).start()
    events = {}
    todo = queue.Queue()
    for name in battles:
        todo.put(name)
    write_lock = threading.Lock()

    def step():
        while True:
            try:
                name = todo.get_nowait()
            except queue.Empty:
                return
            handed = time.time()
            if service is not None:
                with write_lock:
                    try:
                        service.stdin.write(json.dumps({"battle": name, "session": str(session)}) + "\n")
                        service.stdin.flush()
                    except OSError:
                        pass
            else:
                one = subprocess.Popen([sys.executable, "-u", str(tool), name, "--jobs", str(args.jobs),
                                        "--stream-session", str(session)], cwd=TOOLS.parent,
                                       env=dict(env, BFE_STEP_PROGRESS="1"), stdin=subprocess.DEVNULL,
                                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8",
                                       errors="replace", bufsize=1, **popen_extra)
                children.append(one)
                threading.Thread(target=pump, args=(one, name), daemon=True).start()
            event = answers[name].get()
            events[name] = {"handed_s": round(handed - started, 1), "ended_s": round(time.time() - started, 1),
                            "wall_s": round(time.time() - handed, 1), "ok": bool(event.get("ok")),
                            "tail": event.get("tail") or []}
            activity["last"] = time.time()
            print(f"[{args.label}] {name}: {events[name]['wall_s']} s ok={events[name]['ok']}", flush=True)

    steps = [threading.Thread(target=step, daemon=True) for _ in range(QUEUED)]
    for thread in steps:
        thread.start()
    deadline = started + args.timeout
    outcome = "done"
    while any(thread.is_alive() for thread in steps):
        time.sleep(2)
        now = time.time()
        if now - activity["last"] > args.stall:
            outcome = "stalled"
        elif now > deadline:
            outcome = "timeout"
        else:
            continue
        print(f"[{args.label}] {outcome}: {len(events)} of {len(battles)} battles ended, "
              f"{activity['progress']} progress lines, {activity['lines']} lines, "
              f"last output {now - activity['last']:.0f} s ago", flush=True)
        if args.stacks:
            time.sleep(args.stacks + 5)  # one more round of the processes' own stack dumps
        dump(work, outcome)
        break
    all_done = time.time()
    if service is not None:
        try:
            service.stdin.close()
        except OSError:
            pass
        try:
            service.wait(timeout=60 if outcome == "done" else 10)
        except subprocess.TimeoutExpired:
            if outcome == "done":
                outcome = "service did not exit"
                dump(work, outcome)
    exited = time.time()
    for child in children:
        kill_tree(child)
    if ballast:
        ballast.kill()
    try:
        result = summarise(work, started, all_done, events, args, memory // MB)
    except Exception as error:  # noqa: BLE001 - a plain run has no trace
        result = {"label": args.label, "platform": sys.platform, "cpus": os.cpu_count(), "jobs": args.jobs,
                  "memory_mb": memory // MB, "wall_s": round(all_done - started, 1), "battles": events,
                  "requeued": None, "summary_error": repr(error)}
    result.update({"mode": args.mode, "plain": args.plain, "no_window": args.no_window, "outcome": outcome,
                   "plan_streams_s": round(plan_s, 2), "service_exit_after_last_s": round(exited - all_done, 2),
                   "progress_lines": activity["progress"], "output_lines": activity["lines"],
                   "service_code": service.poll() if service else None})
    (work / "result.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
    brief = {k: result.get(k) for k in ("label", "platform", "cpus", "jobs", "memory_mb", "mode", "plain", "no_window",
                                        "outcome", "wall_s", "requeued", "progress_lines")}
    print("RESULT " + json.dumps(brief), flush=True)
    for kind, row in (result.get("items") or {}).items():
        print(kind, json.dumps(row))
    for key in ("workers", "inflight", "memory"):
        if key in result:
            print(key, json.dumps(result[key]))
    return 0 if outcome == "done" and events and all(e["ok"] for e in events.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
