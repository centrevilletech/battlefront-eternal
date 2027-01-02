import contextlib
from datetime import datetime, timezone
import io
import json
from pathlib import Path
import tempfile
import unittest

import job_times

# Answers of the API for three runs of 1 January 2027, cut down to the fields job_times.py reads. The
# lint job of then is in them twice, under the names of the two jobs it became, and so is each
# native test job, under the names of its two parts.
FIXTURES = Path(__file__).resolve().parent / "fixtures" / "job-times"


def recorded(name):
    return json.loads((FIXTURES / name).read_text(encoding="utf-8"))["jobs"]


def run(argv):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = job_times.main(argv)
    return code, out.getvalue()


BUDGET = """goal 10
[CI]
12 any Linux Native (x86_64, units 1/2)
12 any Linux Native (x86_64, programs)
14 any Linux lint and clippy budget (x86_64)
10 any Native OpenGL and wgpu Renderer Smoke
12 pull_request Linux Native (arm64)
10 push Linux Native (arm64, units)
10 push Linux Native (arm64, programs)
"""


class JobTimesTest(unittest.TestCase):
    def test_the_budget_file_reads_and_names_every_recorded_job(self):
        goal, workflows = job_times.read_budget(job_times.BUDGET.read_text(encoding="utf-8"))
        self.assertEqual(goal, 10)
        for workflow, event, fixture in (("CI", "pull_request", "ci-pull-request.json"),
                                         ("Release", "push", "release-push.json"),
                                         ("CI", "push", "ci-push-running.json")):
            with self.subTest(fixture=fixture):
                # The running run was recorded before its last job was made.
                own = "CI passed" if "running" in fixture else None
                _, warnings = job_times.report(recorded(fixture), workflows[workflow], goal, event, own_name=own)
                self.assertFalse([w for w in warnings if "no time budget" in w or "did not run" in w], warnings)

    def test_over_budget_names_the_slowest_step_and_queue_is_not_counted(self):
        goal, workflows = job_times.read_budget(BUDGET)
        table, warnings = job_times.report(recorded("ci-pull-request.json"), workflows["CI"], goal, "pull_request")
        over = [w for w in warnings if "over its budget" in w]
        # The Linux x86_64 parts took 23m17s (budget 12); the lint job 14m40s after 4m39s in the queue
        # (budget 14); the renderer smoke 7m15s is within 10.
        self.assertEqual(len(over), 3, warnings)
        for part in ("units 1/2", "programs"):
            self.assertIn(f"Linux Native (x86_64, {part}) took 23m17s, over its budget of 12 min; slowest step: "
                          "Run Linux native tests (22m10s)", over)
        self.assertTrue(any(w.startswith("Linux lint and clippy budget (x86_64) took 14m40s") for w in over))
        self.assertIn("| Linux lint and clippy budget (x86_64) | success, over budget | 4m39s | 14m40s |",
                      table)
        self.assertIn("| Native OpenGL and wgpu Renderer Smoke | success | 0m03s | 7m15s | 10 min |", table)

    def test_a_new_job_and_a_missing_job_warn_and_skipped_jobs_do_not(self):
        goal, workflows = job_times.read_budget(BUDGET + "10 any A job that was removed\n")
        table, warnings = job_times.report(recorded("ci-pull-request.json"), workflows["CI"], goal, "pull_request")
        self.assertIn("A job that was removed did not run in this run: remove or rename it in "
                      "build/ci/job-times.txt", warnings)
        self.assertIn("Windows App (x86_64 MSVC) has no time budget: add it to build/ci/job-times.txt "
                      "(took 24m04s)", warnings)
        # Skipped jobs are listed, never warned about; a row for another event is not expected.
        self.assertIn("| macOS Native (arm64) | skipped |", table)
        self.assertFalse([w for w in warnings if "macOS" in w or "arm64, units" in w], warnings)

    def test_running_jobs_count_until_now_and_the_own_job_is_left_out(self):
        jobs = recorded("ci-push-running.json")
        goal, workflows = job_times.read_budget(job_times.BUDGET.read_text(encoding="utf-8"))
        queued = [job["name"] for job in jobs if job["status"] == "queued"]
        now = datetime(2027, 1, 1, 18, 0, tzinfo=timezone.utc)
        table, warnings = job_times.report(jobs, workflows["CI"], goal, "push",
                                           own_name="Linux Native (arm64, units)", now=now)
        self.assertNotIn("| Linux Native (arm64, units) |", table)
        self.assertIn("| Windows App (x86_64 MSVC) | running, over budget |", table)
        for name in queued:
            self.assertIn(f"| {name} | queued |", table)

    def test_the_command_writes_the_summary_and_warns_without_failing(self):
        with tempfile.TemporaryDirectory() as tmp:
            budget, summary = Path(tmp) / "budget.txt", Path(tmp) / "summary.md"
            budget.write_text(BUDGET, encoding="utf-8")
            code, out = run(["--workflow", "CI", "--event", "pull_request", "--budget", str(budget), "--summary",
                             str(summary), "--jobs", str(FIXTURES / "ci-pull-request.json")])
            self.assertEqual(code, 0)
            self.assertIn("::warning title=Job time::Linux Native (x86_64, units 1/2) took 23m17s", out)
            self.assertIn("## Job times", summary.read_text(encoding="utf-8"))
            # An unreadable answer or budget is a warning too, never a failure.
            budget.write_text("[CI]\nnot a row\n", encoding="utf-8")
            code, out = run(["--workflow", "CI", "--budget", str(budget), "--jobs", str(FIXTURES / "ci-pull-request.json")])
            self.assertEqual(code, 0)
            self.assertIn("::warning title=Job time::the job times are not checked", out)
            code, out = run(["--workflow", "CI", "--jobs", str(Path(tmp) / "absent.json")])
            self.assertEqual(code, 0)
            self.assertIn("::warning title=Job time::the job times are not checked", out)


if __name__ == "__main__":
    unittest.main()
