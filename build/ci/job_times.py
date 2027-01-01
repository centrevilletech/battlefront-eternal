#!/usr/bin/env python3
"""Each job's time in this workflow run against its budget in build/ci/job-times.txt.

The last job of ci.yml and release.yml runs this. It reads the run's jobs from the GitHub API
(the workflow's own token with `actions: read`, which a pull request from a fork has too),
writes a table to the step summary and warns, never fails:

- for each job that took longer than its budget, naming its slowest step;
- for each job of the run that has no budget, and each budgeted job missing from the run.

Time is from a job's start to its end. The wait for a runner is shown but not counted.

    python3 build/ci/job_times.py --workflow CI --event pull_request --self "Job times (not required)"
    python3 build/ci/job_times.py --workflow CI --event push --jobs recorded.json   # offline
"""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import sys
import urllib.request

BUDGET = Path(__file__).resolve().with_name("job-times.txt")
EVENTS = {"pull_request", "push", "workflow_dispatch", "packages"}


def read_budget(text):
    """(goal minutes, {workflow: [(minutes, events or None for any, job name)]})."""
    goal, workflows, current = None, {}, None
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            current = workflows.setdefault(line[1:-1], [])
            continue
        words = line.split(None, 2)
        if words[0] == "goal" and len(words) == 2:
            goal = float(words[1])
            continue
        if current is None or len(words) != 3:
            raise ValueError(f"job-times.txt:{number}: expected 'minutes events name' in a [workflow]: {raw!r}")
        events = None if words[1] == "any" else set(words[1].split(","))
        if events is not None and not events <= EVENTS:
            raise ValueError(f"job-times.txt:{number}: unknown events {sorted(events - EVENTS)}")
        current.append((float(words[0]), events, words[2]))
    if goal is None:
        raise ValueError("job-times.txt: no 'goal' line")
    return goal, workflows


def when(stamp):
    return datetime.fromisoformat(stamp.replace("Z", "+00:00")) if stamp else None


def seconds(start, end):
    return (end - start).total_seconds() if start and end else None


def minutes(value):
    if value is None:
        return ""
    value = int(round(value))
    return f"{value // 60}m{value % 60:02d}s"


def budget_text(limit):
    return "" if limit is None else f"{limit:g} min"


def slowest_step(job, now):
    best = None
    for step in job.get("steps") or []:
        took = seconds(when(step.get("started_at")), when(step.get("completed_at")) or
                       (now if step.get("status") == "in_progress" else None))
        if took is not None and (best is None or took > best[0]):
            best = (took, step["name"])
    return best


def report(jobs, budget, goal, event, own_name=None, now=None):
    """(markdown table, warnings) for the run's `jobs` (the API's job objects)."""
    now = now or datetime.now(timezone.utc)
    expected = [(limit, name) for limit, events, name in budget
                if (events is None or event in events) and name != own_name]
    limits = {name: limit for limit, name in expected}
    known = {name for _, _, name in budget}
    rows, warnings, seen = [], [], set()
    for job in jobs:
        name = job["name"]
        if name == own_name:
            continue
        seen.add(name)
        status, conclusion = job.get("status"), job.get("conclusion")
        started, created = when(job.get("started_at")), when(job.get("created_at"))
        if conclusion == "skipped" or started is None or status in ("queued", "waiting", "pending", "requested"):
            rows.append((-1, name, conclusion or status, "", "", budget_text(limits.get(name)), ""))
            continue
        running = status != "completed"
        took = seconds(started, now if running else when(job.get("completed_at")))
        queue = seconds(created, started)
        step = slowest_step(job, now)
        step_text = f"{step[1]} ({minutes(step[0])})" if step else ""
        limit = limits.get(name)
        result = "running" if running else (conclusion or status)
        if name not in known:
            warnings.append(f"{name} has no time budget: add it to build/ci/job-times.txt (took {minutes(took)})")
        elif limit is not None and took is not None and took > limit * 60:
            warnings.append(f"{name} took {minutes(took)}, over its budget of {budget_text(limit)}; "
                            f"slowest step: {step_text or 'none recorded'}")
            result += ", over budget"
        rows.append((took or 0, name, result, minutes(queue), minutes(took), budget_text(limit),
                     step_text))
    for limit, name in expected:
        if name not in seen:
            warnings.append(f"{name} did not run in this run: remove or rename it in build/ci/job-times.txt")
            rows.append((-1, name, "missing", "", "", budget_text(limit), ""))
    rows.sort(key=lambda row: (-row[0], row[1]))
    table = ["| Job | Result | Queue (not counted) | Time | Budget | Slowest step |",
             "| --- | --- | --- | --- | --- | --- |"]
    for _, name, result, queue, took, limit, step in rows:
        cell = lambda text: str(text).replace("|", "\\|")
        table.append("| " + " | ".join(cell(part) for part in (name, result, queue, took, limit, step)) + " |")
    above = sorted(name for limit, name in expected if limit > goal)
    if above:
        table.append("")
        table.append(f"Budgets above the goal of {budget_text(goal)} (today's times until the job meets it): "
                     + ", ".join(above) + ".")
    return "\n".join(table), warnings


def fetch_jobs():
    api = os.environ.get("GITHUB_API_URL", "https://api.github.com")
    repo, run, attempt = (os.environ[key] for key in ("GITHUB_REPOSITORY", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"))
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    jobs, page = [], 1
    while True:
        request = urllib.request.Request(
            f"{api}/repos/{repo}/actions/runs/{run}/attempts/{attempt}/jobs?per_page=100&page={page}",
            headers={"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28",
                     **({"Authorization": f"Bearer {token}"} if token else {})})
        with urllib.request.urlopen(request, timeout=30) as answer:
            body = json.load(answer)
        jobs += body["jobs"]
        if not body["jobs"] or len(jobs) >= body.get("total_count", 0):
            return jobs
        page += 1


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--workflow", default=os.environ.get("GITHUB_WORKFLOW"), help="the [section] to use")
    parser.add_argument("--event", default=os.environ.get("GITHUB_EVENT_NAME"), help="this run's event")
    parser.add_argument("--self", dest="own_name", help="this job's name, left out of the table")
    parser.add_argument("--jobs", type=Path, help="a recorded API answer instead of the API")
    parser.add_argument("--budget", type=Path, default=BUDGET)
    parser.add_argument("--summary", default=os.environ.get("GITHUB_STEP_SUMMARY"))
    args = parser.parse_args(argv)
    try:
        goal, workflows = read_budget(args.budget.read_text(encoding="utf-8"))
        jobs = json.loads(args.jobs.read_text(encoding="utf-8-sig"))["jobs"] if args.jobs else fetch_jobs()
    except (OSError, KeyError, ValueError) as error:
        # A warning, as for a slow job: this check never fails a run.
        print(f"::warning title=Job time::the job times are not checked: {error}")
        return 0
    if args.workflow not in workflows:
        print(f"::warning title=Job time::job-times.txt has no [{args.workflow}] section")
    table, warnings = report(jobs, workflows.get(args.workflow, []), goal, args.event, args.own_name)
    print(table)
    for warning in warnings:
        print(f"::warning title=Job time::{warning}")
    if args.summary:
        with open(args.summary, "a", encoding="utf-8") as summary:
            summary.write(f"## Job times\n\n{table}\n\n")
            for warning in warnings:
                summary.write(f"- {warning}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
