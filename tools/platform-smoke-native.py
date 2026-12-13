#!/usr/bin/env python3
"""Run the release app's startup, menu and synthetic room on OpenGL or native wgpu."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile

from zero_hash import fnv1a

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


def check_graphics_log(wanted, stdout, stderr):
    """A presented frame can still hide Vulkan errors or the wrong UI backend."""
    lines = (stdout + b"\n" + stderr).decode(errors="replace").splitlines()
    for line in lines:
        if "VUID-" in line or "validation error" in line.lower():
            raise RuntimeError(f"GPU validation failed: {line[:400]}")
    if f"startup: active renderer {wanted}" not in lines:
        raise RuntimeError(f"missing renderer activation for {wanted}")
    pages = [line for line in lines if line.startswith("graphics: wgpu Slint pages on ")]
    if wanted == "opengl":
        if pages:
            raise RuntimeError("OpenGL selected the wgpu page renderer")
    else:
        api = "Metal" if sys.platform == "darwin" else "Vulkan"
        if f"graphics: wgpu Slint pages on {api}" not in pages:
            raise RuntimeError(f"missing native wgpu page renderer on {api}")


def seed_profile(directory, content, renderer='opengl'):
    # The player profile and interface values share one file. Unknown keys and
    # distinctive whitespace reveal normalization by a load/save cycle.
    records = {
        "player-settings.json": {
            "complete": True, "profileName": "Smoke", "privacyNoticeAccepted": True,
            "values": {"menuTheme": "eternal", "textureCompression": False}, "futureProfileKey": [3, 1],
        },
        "desktop-settings.json": {"contentDir": str(content), "futureDesktopKey": {"keep": True}},
    }
    # Use the exact preference the Video page persists. The default profile
    # predates the selector and should stay byte-identical on OpenGL.
    if renderer != "opengl":
        records["player-settings.json"]["values"]["renderer"] = renderer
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


def smoke_environment(root, profile):
    # Supply a valid empty movie index. Without one, the menu can open real
    # movies or start a Windows installation search that outlives the test.
    game = root / "game"
    movies = game / "Movies"
    movies.mkdir(parents=True)
    index = struct.pack("<4s5I", b"ucfb", 16, fnv1a("Info"), 0, fnv1a("Data"), 0)
    (movies / "shell.mvs").write_bytes(index)
    # llvmpipe can reuse incompatible machine code when a previous run
    # used a different LP_NATIVE_VECTOR_WIDTH. Keep this cache private.
    env = dict(os.environ, BFE_USER_DATA_DIR=str(profile), BFE_GAME_DIR=str(game),
               XDG_CONFIG_HOME=str(root), MESA_SHADER_CACHE_DIR=str(root),
               LIBGL_ALWAYS_SOFTWARE="1", GALLIUM_DRIVER="llvmpipe", LP_NUM_THREADS="2")
    env.pop("BFE_RENDERER", None)
    return env


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-bin", required=True)
    parser.add_argument("--output-dir", required=True)
    parser.add_argument("--renderer", choices=("opengl", "wgpu", "openxr"), default="opengl")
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
        wanted = "modern" if args.renderer == "wgpu" else args.renderer
        original_profile = seed_profile(profile, content, wanted)
        env = smoke_environment(root, profile)
        command = [str(client), "--content-dir", str(content), "--no-audio", "--skip-update-check",
                   "--width", "640", "--height", "360", "--script", "platform-smoke",
                   "--shots-dir", str(output)]
        if args.renderer == "opengl":
            command.append("--desktop-gl")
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
        check_graphics_log(wanted, stdout, stderr)
        check_profile(original_profile)
        summary = json.loads((output / "summary.json").read_text(encoding="utf-8"))
        if summary.get("backend") != wanted:
            raise RuntimeError(f"requested {args.renderer}, got {summary.get('backend')}")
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
