#!/usr/bin/env python3
"""Stage an unpacked native Battlefront Eternal desktop + server tree and index it.

Produces the unpacked directory layout consumed by the native installer builders
(build/native/package-linux.py, build/native/package-windows.py) and by the
content-addressed update payload packer (build/native/update-payload.py):

  <out-dir>/
    bfe-client[.exe]
    bfeserver[.exe]              (when --server-bin is provided)
    resources/host-runtime/      (Linux, with bfeserver: what servers set up before it update through)
    battlefront-eternal          (Linux symlink -> bfe-client)
    resources/
      bfe-tree.json
      bfe-release.json           (when build/bfe-release.json is present)
      whats-new.txt              (the release's headlines, build/native/whats-new.txt)
      tools/
        *.py
        content-version.json
      toolchain/
        python/...
        ffmpeg/...
      legal/
        LICENSE
        THIRD-PARTY-NOTICES.md
        licenses/...
      fonts/
        noto-sans-cjk.ttc        (mapped when a text first needs Chinese, Japanese or Korean)
      assets/
        icon.png
        icon-512.png
        icon-256.png
        icon.svg
        steam/...
        icons/hicolor/...
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import struct

REPO_ROOT = Path(__file__).resolve().parents[2]

PLATFORM_ALIASES = {
    'linux-x64': 'linux-x64',
    'linux-amd64': 'linux-x64',
    'linux-arm64': 'linux-arm64',
    'win32-x64': 'win32-x64',
    'windows-x64': 'win32-x64',
    'win-x64': 'win32-x64',
    'darwin-arm64': 'darwin-arm64',
    'macos-arm64': 'darwin-arm64',
    'mac-arm64': 'darwin-arm64',
    'darwin-x64': 'darwin-x64',
    'macos-x64': 'darwin-x64',
    'mac-x64': 'darwin-x64',
}

TOOLCHAIN_DIR_NAMES = {
    'linux-x64': 'linux-x64',
    'linux-arm64': 'linux-arm64',
    'win32-x64': 'win-x64',
    'darwin-arm64': 'mac-arm64',
    'darwin-x64': 'mac-x64',
}


def normalize_platform(platform: str) -> str:
    if platform not in PLATFORM_ALIASES:
        raise ValueError(f'Unsupported platform {platform!r}; expected one of {sorted(PLATFORM_ALIASES)}')
    return PLATFORM_ALIASES[platform]


def default_toolchain_dir(platform: str, repo_root: Path = REPO_ROOT) -> Path:
    platform = normalize_platform(platform)
    tc_key = TOOLCHAIN_DIR_NAMES[platform]
    primary = repo_root / 'toolchain' / tc_key
    if primary.is_dir():
        return primary
    alt = repo_root / 'build' / 'toolchain' / platform
    if alt.is_dir():
        return alt
    return primary


def python_exclusions(directory: Path, names: list[str]) -> set[str]:
    """Build-only files relative to the target Python. Never match a wheel's include/ or libs/."""
    if directory == Path('.'):
        return {'include', 'libs', 'tcl'}
    if directory == Path('DLLs'):
        # Only _tkinter links the pinned Windows Tcl/Tk DLLs. The stdlib test suite is absent.
        return {'_tkinter.pyd', 'tcl86t.dll', 'tk86t.dll', '_ctypes_test.pyd'} | {
            name for name in names if name.startswith('_test') and name.endswith('.pyd')}
    if directory == Path('lib'):
        # The pinned Unix builds ship Tcl 9 and its Tk, Itcl and Thread extensions.
        return {name for name in names if re.fullmatch(
            r'(?:tcl|tk|itcl|thread)\d+(?:\.\d+)*|libtcl9(?:tk9)?\.\d+\.(?:so|dylib)', name)}
    if re.fullmatch(r'lib/python3\.\d+/lib-dynload', directory.as_posix()):
        return {name for name in names if name.startswith('_tkinter.') and name.endswith('.so')}
    if directory == Path('bin'):
        return {name for name in names if re.fullmatch(r'pip|(?:pip|idle)3(?:\.\d+)?', name)}
    if re.fullmatch(r'(?:Lib|lib/python3\.\d+)/site-packages', directory.as_posix()):
        # fetch-toolchain runs pip from .host, never from the shipped Python.
        return {'pip'} | {name for name in names if name.startswith('pip-') and name.endswith('.dist-info')}
    return set()


def copy_toolchain(source: Path, dest: Path) -> None:
    """Filter cached or externally supplied toolchains too, without changing the source."""
    def ignore(directory, names):
        path = Path(directory)
        python = source / 'python'
        return python_exclusions(path.relative_to(python), names) if path.is_relative_to(python) else set()

    shutil.copytree(source, dest, symlinks=True, ignore=ignore)
    clean_bytecode(dest)


def clean_bytecode(root: Path) -> None:
    """Remove Python bytecode caches so staged trees and bfe-tree.json are deterministic."""
    for dirpath, dirnames, filenames in os.walk(root, topdown=False):
        base = Path(dirpath)
        for name in filenames:
            if name.endswith('.pyc') or name.endswith('.pyo'):
                (base / name).unlink()
        for name in dirnames:
            if name == '__pycache__':
                shutil.rmtree(base / name)


def normalize_permissions(root: Path) -> None:
    """Ensure world-readable/executable modes regardless of the caller's umask."""
    if os.name == 'nt':
        return
    root.chmod(0o755)
    for dirpath, dirnames, filenames in os.walk(root):
        base = Path(dirpath)
        for dname in dirnames:
            full_d = base / dname
            if not full_d.is_symlink():
                full_d.chmod(0o755)
        for fname in filenames:
            full_f = base / fname
            if not full_f.is_symlink():
                mode = full_f.stat().st_mode
                full_f.chmod(0o755 if (mode & 0o111) else 0o644)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as handle:
        for chunk in iter(lambda: handle.read(65536), b''):
            digest.update(chunk)
    return digest.hexdigest()


def walk_tree(root: Path, is_windows: bool, exclude_paths: set[str] | None = None) -> tuple[list[dict], list[dict], list[str]]:
    """Walk `root` and return `(files, links, dirs)` for `bfe-tree.json`."""
    excluded = exclude_paths or set()
    files: list[dict] = []
    links: list[dict] = []
    dirs: list[str] = []

    def visit(directory: Path, prefix: str = '') -> None:
        kept = 0
        for name in sorted(os.listdir(directory)):
            if name == '__pycache__' or name.endswith('.pyc') or name.endswith('.pyo'):
                continue
            rel = f'{prefix}/{name}' if prefix else name
            if rel in excluded:
                continue
            full = directory / name
            st = os.lstat(full)
            kept += 1
            if stat.S_ISLNK(st.st_mode):
                target = os.readlink(full).replace('\\', '/')
                links.append({'path': rel, 'target': target})
            elif stat.S_ISDIR(st.st_mode):
                visit(full, rel)
            elif stat.S_ISREG(st.st_mode):
                if is_windows:
                    is_exec = rel.lower().endswith('.exe')
                else:
                    is_exec = bool(st.st_mode & 0o111)
                files.append({
                    'path': rel,
                    'size': st.st_size,
                    'sha256': sha256_file(full),
                    'mode': 0o755 if is_exec else 0o644,
                })
        if kept == 0 and prefix:
            dirs.append(prefix)

    visit(root)
    return files, links, dirs


def build_tree_index(root: Path, platform: str) -> dict:
    """Build `resources/bfe-tree.json` indexing the staged client and server executables."""
    platform = normalize_platform(platform)
    is_windows = platform.startswith('win32-')
    executable = 'bfe-client.exe' if is_windows else 'bfe-client'
    server_executable = 'bfeserver.exe' if is_windows else 'bfeserver'
    normalize_permissions(root)
    files, links, dirs = walk_tree(root, is_windows, exclude_paths={'resources/bfe-tree.json'})

    by_path = {entry['path']: entry for entry in files}
    client_entry = by_path.get(executable)
    if not client_entry or client_entry.get('mode') != 0o755 or not client_entry.get('sha256'):
        raise RuntimeError(f'Staged tree {root} is missing executable {executable} with mode 0o755')

    has_server = server_executable in by_path
    if has_server:
        server_entry = by_path[server_executable]
        if server_entry.get('mode') != 0o755 or not server_entry.get('sha256'):
            raise RuntimeError(f'Staged tree {root} has {server_executable} without mode 0o755')

    if 'resources/tools/content-version.json' not in by_path:
        raise RuntimeError(f'Staged tree {root} is missing resources/tools/content-version.json')

    manifest = {
        'schema': 1,
        'platform': platform,
        'executable': executable,
    }
    if has_server:
        manifest['server_executable'] = server_executable
    manifest['files'] = files
    manifest['links'] = links
    manifest['dirs'] = dirs

    tree_path = root / 'resources' / 'bfe-tree.json'
    tree_path.parent.mkdir(parents=True, exist_ok=True)
    tree_path.write_text(json.dumps(manifest) + '\n', encoding='utf-8')
    if os.name != 'nt':
        tree_path.chmod(0o644)
    return manifest


MACOS_APP_NAME = 'Battlefront Eternal.app'

# Installed under legal/graphics/: the licences THIRD-PARTY-NOTICES.md cites for the
# optional wgpu renderer's upscaler ports, binding headers and patched crate.
GRAPHICS_NOTICES = (
    ('bfe-fsr', 'LICENSE-sp-fidelity.txt'),
    ('bfe-fsr', 'LICENSE-sp-fidelity-wgpu.txt'),
    ('bfe-xess', 'LICENSE-Intel-headers.txt'),
    ('wgpu-stencil', 'LICENSE-wgpu-types.txt'),
)


def build_bundle_tree_index(app: Path, platform: str) -> dict:
    """Write Contents/Resources/bfe-tree.json of a macOS app bundle.

    The programs live in Contents/MacOS and reach everything else through the
    link Contents/MacOS/resources -> ../Resources, so the index names files as
    the programs see them: `bfeserver`, `resources/...`. It is written after
    the helper programs are signed and before the bundle is sealed, so every
    hash in it is final. The client itself is left out: its signature covers
    this file, and the signature's own files do not exist yet.
    """
    platform = normalize_platform(platform)
    macos_dir = app / 'Contents' / 'MacOS'
    resources = app / 'Contents' / 'Resources'
    normalize_permissions(app)
    files, links, dirs = walk_tree(resources, False, exclude_paths={'bfe-tree.json'})
    files = [{**entry, 'path': f"resources/{entry['path']}"} for entry in files]
    links = [{**entry, 'path': f"resources/{entry['path']}"} for entry in links]
    dirs = [f'resources/{entry}' for entry in dirs]
    manifest = {'schema': 1, 'platform': platform, 'executable': 'bfe-client'}
    server = macos_dir / 'bfeserver'
    if server.is_file():
        manifest['server_executable'] = 'bfeserver'
        files.insert(0, {'path': 'bfeserver', 'size': server.stat().st_size, 'sha256': sha256_file(server), 'mode': 0o755})
    if not any(entry['path'] == 'resources/tools/content-version.json' for entry in files):
        raise RuntimeError(f'{app} is missing Contents/Resources/tools/content-version.json')
    manifest['files'] = files
    manifest['links'] = links
    manifest['dirs'] = dirs
    tree_path = resources / 'bfe-tree.json'
    tree_path.write_text(json.dumps(manifest) + '\n', encoding='utf-8')
    tree_path.chmod(0o644)
    return manifest


def write_windows_ico(png_path: Path, ico_path: Path) -> None:
    """Wrap a 256x256 PNG icon into a valid Windows .ico container."""
    png_bytes = png_path.read_bytes()
    header = struct.pack('<HHH', 0, 1, 1)
    entry = struct.pack('<BBBBHHII', 0, 0, 0, 0, 1, 32, len(png_bytes), 22)
    ico_path.parent.mkdir(parents=True, exist_ok=True)
    ico_path.write_bytes(header + entry + png_bytes)


def populate_hicolor_icons(hicolor_dst: Path, repo_root: Path = REPO_ROOT) -> None:
    """Populate a standard freedesktop hicolor icon theme tree from build/native/assets."""
    native_assets = repo_root / 'build' / 'native' / 'assets'
    icon_256 = native_assets / 'icon-256.png'
    icon_512 = native_assets / 'icon-512.png'
    icon_svg = native_assets / 'icon.svg'

    for size_dir, src in (
        ('256x256', icon_256),
        ('512x512', icon_512),
    ):
        apps = hicolor_dst / size_dir / 'apps'
        apps.mkdir(parents=True, exist_ok=True)
        dst = apps / 'battlefront-eternal.png'
        shutil.copy2(src, dst)
        dst.chmod(0o644)

    scalable_apps = hicolor_dst / 'scalable' / 'apps'
    scalable_apps.mkdir(parents=True, exist_ok=True)
    svg_dst = scalable_apps / 'battlefront-eternal.svg'
    shutil.copy2(icon_svg, svg_dst)
    svg_dst.chmod(0o644)


def stage_tree(
    *,
    platform: str,
    client_bin: Path,
    server_bin: Path | None = None,
    toolchain_dir: Path,
    out_dir: Path,
    repo_root: Path = REPO_ROOT,
    release_json: Path | None = None,
) -> dict:
    platform = normalize_platform(platform)
    is_windows = platform.startswith('win32-')
    is_linux = platform.startswith('linux-')
    if not client_bin.is_file():
        raise FileNotFoundError(f'Client binary not found: {client_bin}')
    if server_bin is not None and not server_bin.is_file():
        raise FileNotFoundError(f'Server binary not found: {server_bin}')
    if not toolchain_dir.is_dir():
        raise FileNotFoundError(f'Toolchain directory not found: {toolchain_dir}')

    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    client_name = 'bfe-client.exe' if is_windows else 'bfe-client'
    server_name = 'bfeserver.exe' if is_windows else 'bfeserver'

    staged_client = out_dir / client_name
    shutil.copy2(client_bin, staged_client)
    staged_client.chmod(0o755)

    if server_bin is not None:
        staged_server = out_dir / server_name
        shutil.copy2(server_bin, staged_server)
        staged_server.chmod(0o755)
    else:
        print(f'Note: no --server-bin provided for {platform}; staging client-only tree without {server_name}')

    if is_linux:
        # Preserve the battlefront-eternal entrypoint name so existing desktop
        # files and ~/.local/bin launchers continue to work across updates.
        (out_dir / 'battlefront-eternal').symlink_to('bfe-client')

    resources = out_dir / 'resources'
    tools_dst = resources / 'tools'
    tools_dst.mkdir(parents=True, exist_ok=True)
    tools_src = repo_root / 'tools'
    for py_file in sorted(tools_src.glob('*.py')):
        shutil.copy2(py_file, tools_dst / py_file.name)
        (tools_dst / py_file.name).chmod(0o644)
    for name in ('content-version.json', 'swbf2-held-missions.txt', 'swbf2-property-names.txt', 'system-files.txt'):
        shutil.copy2(tools_src / name, tools_dst / name)
    (tools_dst / 'content-version.json').chmod(0o644)

    toolchain_dst = resources / 'toolchain'
    copy_toolchain(toolchain_dir, toolchain_dst)

    legal_dst = resources / 'legal'
    legal_dst.mkdir(parents=True, exist_ok=True)
    for filename in ('LICENSE', 'THIRD-PARTY-NOTICES.md'):
        src = repo_root / filename
        if not src.is_file():
            raise FileNotFoundError(f'Required legal file missing: {src}')
        shutil.copy2(src, legal_dst / filename)
        (legal_dst / filename).chmod(0o644)
    # Notices of the source the optional wgpu renderer's upscalers and patches derive from.
    graphics_dst = legal_dst / 'graphics'
    graphics_dst.mkdir(parents=True, exist_ok=True)
    for crate, name in GRAPHICS_NOTICES:
        src = repo_root / 'rust' / crate / name
        if not src.is_file():
            raise FileNotFoundError(f'Required legal file missing: {src}')
        shutil.copy2(src, graphics_dst / name)
        (graphics_dst / name).chmod(0o644)
    licenses_dst = legal_dst / 'licenses'
    licenses_dst.mkdir(parents=True, exist_ok=True)
    for license_file in sorted((repo_root / 'licenses').glob('*.txt')):
        shutil.copy2(license_file, licenses_dst / license_file.name)
        (licenses_dst / license_file.name).chmod(0o644)

    assets_src = repo_root / 'build' / 'native' / 'assets'
    assets_dst = resources / 'assets'
    shutil.copytree(assets_src, assets_dst, symlinks=True)
    populate_hicolor_icons(assets_dst / 'icons' / 'hicolor', repo_root)

    # One file of its own: an update downloads it only when the typeface itself changes.
    fonts_dst = resources / 'fonts'
    fonts_dst.mkdir()
    shutil.copy2(repo_root / 'rust/bfe-client/assets/fonts/noto-sans-cjk.ttc', fonts_dst / 'noto-sans-cjk.ttc')
    (fonts_dst / 'noto-sans-cjk.ttc').chmod(0o644)

    # The release's headlines: the game shows them after it updates, and the version before it
    # reads them through the release's manifest to say what the update brings.
    notes_src = repo_root / 'build' / 'native' / 'whats-new.txt'
    if notes_src.is_file():
        shutil.copy2(notes_src, resources / 'whats-new.txt')
        (resources / 'whats-new.txt').chmod(0o644)

    rel_src = release_json if release_json is not None else (repo_root / 'build' / 'bfe-release.json')
    if rel_src and rel_src.is_file():
        shutil.copy2(rel_src, resources / 'bfe-release.json')
        (resources / 'bfe-release.json').chmod(0o644)

    if server_bin is not None and is_linux:
        stage_host_runtime(resources / 'host-runtime', out_dir / server_name, repo_root)

    clean_bytecode(resources)
    return build_tree_index(out_dir, platform)


def stage_host_runtime(dst: Path, server: Path, repo_root: Path = REPO_ROOT) -> None:
    """resources/host-runtime/: what dedicated servers set up before bfeserver run and update
    through (docs/server-updates.md). Their updater installs only resources/host-runtime/,
    resources/tools/ and resources/toolchain/ of a release, starts server/src/main.js, and moves
    itself to the release's update/. So the tree carries the launcher that runs bfeserver, a copy
    of bfeserver beside it, the contract and content checks the updater asks, and that updater."""
    shutil.copytree(repo_root / 'build' / 'native' / 'host-runtime', dst)
    shutil.copy2(server, dst / 'server' / 'bfeserver')
    for path in dst.rglob('*'):
        if path.is_file():
            path.chmod(0o755 if path.name == 'bfeserver' else 0o644)


def refuse_open_gate(binaries) -> None:
    """Refuses a client or server binary that contains the marker of the
    test-only crate rust/bfe-test-gate, which no shipped crate may depend on
    (build/ci/check-release-gate.sh checks the same in CI)."""
    for source, what in (('rust/bfe-test-gate/src/lib.rs', 'the test-only gate'),):
        text = (REPO_ROOT / source).read_text()
        found = [line for line in text.splitlines() if line.startswith('pub const MARKER: &str = "')]
        if len(found) != 1:
            raise SystemExit(f'error: no MARKER constant in {REPO_ROOT / source}')
        marker = found[0].split('"')[1].encode()
        for binary in binaries:
            if binary is not None and marker in binary.read_bytes():
                raise SystemExit(f'error: {binary} contains {what} ({marker.decode()})')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', required=True, help='Target platform (linux-x64, linux-arm64, win32-x64, darwin-arm64, darwin-x64)')
    parser.add_argument('--client-bin', required=True, type=Path, help='Path to compiled bfe-client binary')
    parser.add_argument('--server-bin', default=None, type=Path, help='Optional path to compiled bfeserver binary')
    parser.add_argument('--toolchain-dir', default=None, type=Path, help='Path to toolchain/<platform> directory')
    parser.add_argument('--out-dir', required=True, type=Path, help='Output directory for staged tree')
    parser.add_argument('--release-json', default=None, type=Path, help='Optional path to bfe-release.json')
    args = parser.parse_args()

    # A shipped program must use the built-in game support, never a test's substitute.
    refuse_open_gate([args.client_bin, args.server_bin])
    tc_dir = args.toolchain_dir or default_toolchain_dir(args.platform)
    manifest = stage_tree(
        platform=args.platform,
        client_bin=args.client_bin.resolve(),
        server_bin=args.server_bin.resolve() if args.server_bin else None,
        toolchain_dir=tc_dir.resolve(),
        out_dir=args.out_dir.resolve(),
        release_json=args.release_json.resolve() if args.release_json else None,
    )
    print(f"Staged {manifest['platform']} tree at {args.out_dir} ({len(manifest['files'])} files, {len(manifest['links'])} links)")


if __name__ == '__main__':
    main()
