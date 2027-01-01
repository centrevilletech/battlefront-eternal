"""Compare two clients on the same ARM64 runner after the normal release smoke."""
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile


CLIENT = Path("rust/target/release/bfe-client")
OUTPUT = Path("platform-smoke-linux-arm64/outliner-trial")


def smoke(client, directory):
    # Mesa records the interval between frames. Hide the HUD so it cannot
    # cover the pixels checked by the existing software-renderer smoke.
    samples = directory / "intervals"
    samples.mkdir(parents=True)
    env = dict(os.environ, GALLIUM_HUD="frametime", GALLIUM_HUD_VISIBLE="false",
               GALLIUM_HUD_PERIOD="0", GALLIUM_HUD_DUMP_DIR=str(samples.resolve()))
    subprocess.run([sys.executable, "tools/platform-smoke-native.py", "--client-bin",
                    client, "--output-dir", directory], env=env, check=True)
    report = json.loads((directory / "summary.json").read_text())
    workload = {k: report[k] for k in ("arch", "os", "backend", "renderer", "admitted", "draws")}
    workload["frames"] = [(f["stage"], f["size"]) for f in report["frames"]]
    values = [float(line) for path in samples.glob("frametime*")
              for line in path.read_text().splitlines() if line.strip()]
    if len(values) < 2 or any(not math.isfinite(v) or v <= 0 for v in values):
        raise RuntimeError(f"Missing or invalid Mesa frame intervals in {samples}")
    return workload, values


def compare(clients):
    expected = None
    results = {}
    for name, path in clients.items():
        # This measures the executable. Installers include the content tools too.
        results[name] = {"client_bytes": path.stat().st_size, "runs": []}
    # Reverse the order for the second pair to reduce warm-up bias.
    for index, name in enumerate(("baseline", "candidate", "candidate", "baseline")):
        workload, values = smoke(clients[name], OUTPUT / f"{index}-{name}")
        if expected is not None and expected != workload:
            raise RuntimeError(f"Different smoke workloads: {expected} and {workload}")
        expected = workload
        results[name]["runs"].append({"frames": len(values), "median_ms": statistics.median(values)})
    return {"workload": expected, "results": results}


def main():
    # Only the final executable gets the option. RUSTFLAGS would invalidate
    # every dependency and change the comparison.
    with tempfile.TemporaryDirectory() as tmp:
        baseline = Path(tmp) / "bfe-client"
        shutil.copy2(CLIENT, baseline)
        subprocess.run([
            "/usr/bin/time", "-f", "Candidate build peak %M KiB, elapsed %e seconds",
            "cargo", "rustc", "--manifest-path", "rust/Cargo.toml", "--locked", "--release",
            "-p", "bfe-client", "--bin", "bfe-client", "--", "-Cllvm-args=-enable-machine-outliner=never",
        ], check=True)
        result = compare({"baseline": baseline, "candidate": CLIENT})
    data = json.dumps(result, indent=2)
    (OUTPUT / "comparison.json").write_text(data + "\n")
    print(data)


if __name__ == "__main__":
    main()
