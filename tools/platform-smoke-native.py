#!/usr/bin/env python3
"""Run the release app's startup, menu and synthetic room on software OpenGL."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile


def check_windows_icon(client):
    # The Start Menu and desktop shortcuts both use icon index 0 of the executable.
    # Ask the shell for that icon directly so its generic fallback cannot pass.
    import ctypes
    large, small = ctypes.c_void_p(), ctypes.c_void_p()
    ctypes.windll.shell32.ExtractIconExW(str(client), 0, ctypes.byref(large), ctypes.byref(small), 1)
    try:
        if not (large and small):
            raise RuntimeError(f"Windows could not extract both shortcut icon sizes from {client}")
    finally:
        for icon in (large, small):
            if icon:
                ctypes.windll.user32.DestroyIcon(icon)


def seed_profile(directory, content):
    # The player profile and interface values share one file. Unknown keys and
    # distinctive whitespace reveal normalization by a load/save cycle.
    records = {
        "player-settings.json": {
            "complete": True, "profileName": "Smoke", "privacyNoticeAccepted": True,
            "values": {"menuTheme": "eternal", "textureCompression": False}, "futureProfileKey": [3, 1],
        },
        "desktop-settings.json": {"contentDir": str(content), "futureDesktopKey": {"keep": True}},
    }
    expected = {}
    for name, record in records.items():
        path = directory / name
        path.write_bytes((json.dumps(record, indent=3) + "\n\n").encode())
        # Also catch a byte-identical rewrite, even on a coarse filesystem.
        os.utime(path, (1_600_000_000, 1_600_000_000))
        expected[path] = (path.read_bytes(), path.stat().st_mtime_ns)
    return expected


def check_profile(expected):
    for path, original in expected.items():
        if (path.read_bytes(), path.stat().st_mtime_ns) != original:
            raise RuntimeError(f"starting and quitting without changes rewrote {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-bin", required=True)
    parser.add_argument("--output-dir", required=True)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    spec = importlib.util.spec_from_file_location("renderer_fixture", repo / "tools/renderer-smoke-native.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    output = Path(args.output_dir).resolve()
    output.mkdir(parents=True, exist_ok=True)
    # A repeated run cannot pass using an earlier process's captures or summary.
    for name in ("startup.png", "main-menu.png", "scene.png", "slint.png", "summary.json", "stdout.log", "stderr.log"):
        (output / name).unlink(missing_ok=True)
    client = Path(args.client_bin).resolve()
    if not client.is_file():
        raise RuntimeError(f"release client missing: {client}")
    if sys.platform == "win32":
        check_windows_icon(client)
    # Keep desktop settings and fixture content isolated from the runner's profile.
    with tempfile.TemporaryDirectory(prefix="bfe-platform-smoke-") as temporary:
        root = Path(temporary)
        content = root / "content"
        fixture.write_synthetic_content(content)
        profile = root / "profile"
        profile.mkdir()
        original_profile = seed_profile(profile, content)
        env = dict(os.environ, BFE_USER_DATA_DIR=str(profile), XDG_CONFIG_HOME=str(root),
                   LIBGL_ALWAYS_SOFTWARE="1", GALLIUM_DRIVER="llvmpipe", LP_NUM_THREADS="2")
        command = [str(client), "--content-dir", str(content), "--no-audio", "--skip-update-check",
                   "--desktop-gl", "--width", "640", "--height", "360", "--script", "platform-smoke",
                   "--shots-dir", str(output)]
        if sys.platform.startswith("linux") and not env.get("DISPLAY"):
            xvfb = shutil.which("xvfb-run")
            if not xvfb:
                raise RuntimeError("xvfb-run is required for the Linux window smoke")
            command = [xvfb, "-a", "-s", "-screen 0 1280x720x24"] + command
        process = subprocess.Popen(command, cwd=repo, env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, start_new_session=os.name == "posix")
        try:
            stdout, stderr = process.communicate(timeout=150)
        except subprocess.TimeoutExpired as error:
            # Xvfb and the app belong to this diagnostic's private process group.
            if os.name == "posix":
                os.killpg(process.pid, signal.SIGKILL)
            else:
                process.kill()
            stdout, stderr = process.communicate()
            (output / "stdout.log").write_bytes(stdout)
            (output / "stderr.log").write_bytes(stderr)
            raise RuntimeError("release app did not complete the platform smoke in 150 seconds") from error
        (output / "stdout.log").write_bytes(stdout)
        (output / "stderr.log").write_bytes(stderr)
        if process.returncode:
            # xvfb-run sends the app's stderr to stdout: show the end of both.
            tail = "\n".join((stdout + stderr).decode(errors="replace").splitlines()[-15:])
            raise RuntimeError(f"release app failed ({process.returncode}):\n{tail}")
        check_profile(original_profile)
        summary = json.loads((output / "summary.json").read_text(encoding="utf-8"))
        # macOS draws with its own OpenGL (Apple's software renderer on a hosted runner); elsewhere the
        # smoke must have run on Mesa's llvmpipe.
        expected_renderer = "apple" if sys.platform == "darwin" else "llvmpipe"
        if not summary["ok"] or summary["glErrors"] != 0 or expected_renderer not in summary["renderer"].lower():
            raise RuntimeError(f"software GL smoke failed: {summary}")
        if [f["stage"] for f in summary["frames"]] != ["startup", "main-menu", "scene", "slint"]:
            raise RuntimeError(f"app did not render every required stage: {summary}")
        ui = summary["slint"]
        if (not ui["sharedContext"] or ui["uiFrames"] < 1 or ui["compositedFrames"] < 1
                or ui["imeText"] != "入力é" or ui["imeRequests"] < 1 or ui["cursor"] != "Pointer"
                or ui["cursorShapes"] != ["Text", "Pointer", "Grab", "Grabbing"]):
            raise RuntimeError(f"Slint shared-context/input smoke failed: {ui}")
        for frame in summary["frames"]:
            fixture.verify_png_file(output / (frame["stage"] + ".png"), *frame["size"])
        print(json.dumps(summary))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        print(f"platform smoke: {error}", file=sys.stderr)
        sys.exit(1)
