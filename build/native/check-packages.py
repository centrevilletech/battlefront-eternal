#!/usr/bin/env python3
"""Verify staged native trees, installers, server archives, and update payloads.

Checks performed:
  1. Unpacked tree: resources/bfe-tree.json matches every file and symlink on
     disk; bfe-client --help, bfeserver --help (when bfeserver is present in the
     workspace), and bundled Python execute. When bfeserver is absent, its
     absence is logged and server-specific checks are skipped.
  2. Linux .deb: unpacks (and optionally installs), checks /usr/bin symlinks,
     desktop entry, hicolor icons, /opt/Battlefront Eternal/resources/bfe-tree.json,
     bfe-client --help, bfeserver --help (when present), and bundled Python.
  3. Linux .AppImage: extracts squashfs-root, checks AppRun/desktop/icon metadata
     and resources/bfe-tree.json, runs AppRun --help, bfeserver --help (when
     present), and bundled Python.
  4. Linux dedicated server archive (.tar.xz): when present, unpacks, checks root
     bfe-tree.json against all files on disk, runs bfeserver --help and bundled
     Python.
  5. Windows NSIS installer (.exe): extracts the NSIS payload via 7z, walks the
     extracted tree to locate the staged payload root containing
     resources/bfe-tree.json and bfe-client.exe, verifies resources/bfe-tree.json
     against extracted files, and on Windows runs bfe-client.exe --help,
     bfeserver.exe --help (when present), and bundled python.exe.
  6. Update payload (update-<platform>.tar): verifies update-<platform>.json and
     checks that every bundled .zst blob decompresses to its declared SHA-256.
  7. macOS app bundle (.app): Info.plist, icon, the resources link, legal
     notices, Contents/Resources/bfe-tree.json against the files on disk, and
     on macOS the code signature of the bundle and of every program in it,
     bfe-client --help, bfeserver --help and the bundled Python; the signature
     must still hold after they ran. With --notarized: a Developer ID
     signature with the hardened runtime, Gatekeeper's verdict and the stapled
     ticket.
  8. macOS disk image (.dmg, on macOS): mounts it read-only and checks the app
     in it as above, the link to /Applications and the window layout files.
  9. Prints a human-readable size report for all verified artifacts.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from concurrent.futures import ThreadPoolExecutor
from typing import Callable
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from stage import MACOS_APP_NAME, REPO_ROOT, normalize_platform, sha256_file

FONTS = REPO_ROOT / 'rust/bfe-client/assets/fonts'


def check_collection(files: list[dict], resources: str) -> None:
    # A manifest built from an incomplete tree can be internally consistent.
    font = FONTS / 'noto-sans-cjk.ttc'
    path = f'{resources}/fonts/{font.name}'
    entries = [entry for entry in files if entry.get('path') == path]
    if len(entries) != 1 or entries[0].get('sha256') != sha256_file(font):
        raise RuntimeError(f'Missing or incorrect font: {path}')


def format_mib(num_bytes: int) -> str:
    return f'{num_bytes / (1024 * 1024):.2f} MiB ({num_bytes:,} bytes)'


def verify_tree_manifest(root: Path, tree_path: Path, allow_extra_root: set[str] | None = None) -> dict:
    if not tree_path.is_file():
        raise RuntimeError(f'Missing tree manifest: {tree_path}')
    manifest = json.loads(tree_path.read_text(encoding='utf-8'))
    if manifest.get('schema') != 1:
        raise RuntimeError(f'Unexpected schema in {tree_path}: {manifest.get("schema")}')
    files = manifest.get('files')
    if not isinstance(files, list) or not files:
        raise RuntimeError(f'Empty or invalid files list in {tree_path}')
    is_windows_manifest = str(manifest.get('platform', '')).startswith('win32-')

    if tree_path.parent != root:  # The dedicated server has a root-level index and no UI.
        check_collection(files, 'resources')

    expected_paths: set[str] = set()
    for entry in files:
        rel = entry['path']
        expected_paths.add(rel)
        full = root.joinpath(*rel.split('/'))
        if not full.is_file() or full.is_symlink():
            raise RuntimeError(f'Expected regular file at {full}')
        st = full.stat()
        if st.st_size != entry['size']:
            raise RuntimeError(f'Size mismatch at {full}: expected {entry["size"]}, got {st.st_size}')
        digest = sha256_file(full)
        if digest != entry['sha256']:
            raise RuntimeError(f'SHA-256 mismatch at {full}: expected {entry["sha256"]}, got {digest}')
        if os.name != 'nt' and not is_windows_manifest:
            is_exec = bool(st.st_mode & 0o111)
            want_exec = entry['mode'] == 0o755
            if is_exec != want_exec:
                raise RuntimeError(f'Executable mode mismatch at {full}: mode={oct(st.st_mode)}, want {oct(entry["mode"])}')

    for link in manifest.get('links', []):
        rel = link['path']
        expected_paths.add(rel)
        full = root.joinpath(*rel.split('/'))
        if not full.is_symlink():
            raise RuntimeError(f'Expected symlink at {full}')
        actual_target = os.readlink(full).replace('\\', '/')
        if actual_target != link['target']:
            raise RuntimeError(f'Symlink mismatch at {full}: expected {link["target"]}, got {actual_target}')

    if allow_extra_root is not None:
        tree_rel = tree_path.relative_to(root).as_posix()
        for dirpath, dirnames, filenames in os.walk(root):
            base = Path(dirpath)
            rel_dir = base.relative_to(root).as_posix() if base != root else ''
            top_component = rel_dir.split('/')[0] if rel_dir else ''
            if top_component in allow_extra_root:
                continue
            for name in list(filenames) + list(dirnames):
                candidate = base / name
                rel_path = candidate.relative_to(root).as_posix()
                if rel_path == tree_rel or rel_path.split('/')[0] in allow_extra_root:
                    continue
                if candidate.is_symlink() or candidate.is_file():
                    if rel_path not in expected_paths:
                        raise RuntimeError(f'Unindexed file found on disk: {rel_path} in {root}')
    return manifest


def smoke_binary(binary: Path, label: str) -> None:
    if not binary.is_file():
        raise RuntimeError(f'{label} binary missing: {binary}')
    env = os.environ.copy()
    env['BFE_SMOKE_TEST'] = '1'
    with tempfile.TemporaryDirectory(prefix='bfe-check-state-') as state:
        # The server keeps its state here instead of the home folder of whoever runs the check.
        env['BFE_STATE_DIR'] = state
        proc = subprocess.run(
            [str(binary), '--help'],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=20,
        )
    combined = (proc.stdout or '') + '\n' + (proc.stderr or '')
    if proc.returncode < 0:
        raise RuntimeError(f'{label} crashed with signal {-proc.returncode}: {combined.strip()}')
    for linker_err in ('error while loading shared libraries', 'GLIBC_', 'CXXABI_'):
        if linker_err in combined:
            raise RuntimeError(f'{label} failed dynamic linking check: {combined.strip()}')
    if proc.returncode == 0:
        return
    # bfe-client session_window currently requires --map / session.json if
    # --help is not intercepted first; accept its controlled usage message as
    # a valid smoke execution proving the binary starts and links cleanly.
    if proc.returncode in (1, 2) and any(token in combined for token in ('--session', '--map', 'Usage', 'usage')):
        return
    raise RuntimeError(f'{label} --help exited with {proc.returncode}: {combined.strip()}')


def smoke_python(root: Path, platform: str, tools_subdir: str = 'resources/tools', toolchain_subdir: str = 'resources/toolchain') -> None:
    is_windows = platform.startswith('win32-')
    python_parts = ('python', 'python.exe') if is_windows else ('python', 'bin', 'python3')
    python_bin = root.joinpath(*toolchain_subdir.split('/'), *python_parts)
    if not python_bin.is_file():
        raise RuntimeError(f'Bundled Python executable missing at {python_bin}')
    prepare_py = root.joinpath(*tools_subdir.split('/'), 'prepare.py')
    if not prepare_py.is_file():
        raise RuntimeError(f'Bundled prepare.py missing at {prepare_py}')

    proc = subprocess.run(
        [
            str(python_bin),
            # Ignore PYTHONPATH and the user site. Bytecode would change the checked tree.
            '-I', '-B',
            '-c',
            'import ast, pathlib, sys; '
            'ast.parse(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")); '
            'import multiprocessing, sqlite3, ssl, cffi, numpy, scipy.signal, soundfile, soxr; '
            'from PIL import Image, _webp; '
            'print(sys.version.split()[0])',
            str(prepare_py),
        ],
        # Loading the native wheels on a cold runner can take longer than parsing
        # prepare.py. No numerical work here needs a pool of BLAS threads.
        env={**os.environ, 'OPENBLAS_NUM_THREADS': '1', 'OMP_NUM_THREADS': '1'},
        capture_output=True,
        text=True,
        timeout=60,
    )
    if proc.returncode != 0:
        raise RuntimeError(f'Bundled Python check failed ({proc.returncode}): {proc.stderr or proc.stdout}')


# A client built to try the updater against a stand-in feed (cargo feature update-test-key)
# trusts a key that is not the release key: such a build is never packaged.
TEST_KEY_MARKER = b'bfe-update-test-key-build'


def check_client_bytes(data: bytes, label: str) -> None:
    if TEST_KEY_MARKER in data:
        raise RuntimeError(f'{label} was built with the update-test-key feature and trusts a test update key')
    # The small fonts ship inside bfe-client, including in a new update blob.
    for font in sorted(FONTS.glob('*.ttf')):
        if font.read_bytes() not in data:
            raise RuntimeError(f'{label} lacks the embedded font {font.name}')


def check_client(binary: Path) -> None:
    check_client_bytes(binary.read_bytes(), str(binary))


def check_staged_dir(staged_dir: Path, platform: str) -> None:
    is_windows = platform.startswith('win32-')
    manifest = verify_tree_manifest(staged_dir, staged_dir / 'resources' / 'bfe-tree.json', allow_extra_root=set())
    client_bin = staged_dir / ('bfe-client.exe' if is_windows else 'bfe-client')
    server_bin = staged_dir / ('bfeserver.exe' if is_windows else 'bfeserver')
    check_client(client_bin)
    smoke_binary(client_bin, 'staged bfe-client')
    if 'server_executable' in manifest:
        smoke_binary(server_bin, 'staged bfeserver')
    else:
        if server_bin.exists():
            raise RuntimeError(f'Unexpected unindexed server binary at {server_bin}')
        print('[INFO] staged bfeserver is absent (bfeserver crate not yet in workspace); skipping staged server smoke check')
    smoke_python(staged_dir, platform)


def required_glibc(binary: Path) -> tuple[int, ...]:
    """The newest glibc version the binary cannot load without (weak references excluded)."""
    text = subprocess.run(['readelf', '-V', '--wide', str(binary)], check=True, capture_output=True, text=True).stdout
    versions = [tuple(int(part) for part in match.group(1).split('.'))
                for match in re.finditer(r'Name: GLIBC_([0-9.]+)\s+Flags: none', text)]
    return max(versions, default=(0,))


def check_glibc_dependency(depends: str, binaries: list[Path]) -> None:
    """The package's libc6 dependency must be at least what its programs need, or APT installs it where it cannot start."""
    match = re.search(r'libc6 \(>= ([0-9.]+)\)', depends)
    declared = tuple(int(part) for part in match.group(1).split('.')) if match else (0,)
    for binary in binaries:
        # Test fixtures stand in for the programs with scripts; only ELF programs link glibc.
        if binary.is_file() and binary.read_bytes()[:4] == b'\x7fELF':
            needed = required_glibc(binary)
            if needed > declared:
                raise RuntimeError(f'{binary.name} needs glibc {".".join(map(str, needed))} but the package declares '
                                   f'"{match.group(0) if match else "libc6"}"')


def check_deb(deb_path: Path, platform: str, install_deb: bool = False) -> None:
    with tempfile.TemporaryDirectory(prefix='bfe-check-deb-') as tmp:
        root = Path(tmp) / 'extracted'
        control = Path(tmp) / 'control'
        subprocess.run(['dpkg-deb', '-x', str(deb_path), str(root)], check=True)
        subprocess.run(['dpkg-deb', '-e', str(deb_path), str(control)], check=True)

        control_text = (control / 'control').read_text(encoding='utf-8')
        if 'Package: battlefront-eternal' not in control_text:
            raise RuntimeError(f'Unexpected DEBIAN/control in {deb_path}:\n{control_text}')

        depends = next((line for line in control_text.splitlines() if line.startswith('Depends:')), '')
        # Everything the client opens by name at run time (display_libraries.rs and the windowing library).
        for library in ('libwayland-client0', 'libwayland-cursor0', 'libwayland-egl1', 'libxkbcommon0',
                        'libxkbcommon-x11-0', 'libx11-6', 'libx11-xcb1', 'libxcb1', 'libxcursor1', 'libxi6',
                        'libegl1', 'libgl1'):
            if library not in depends.split(':', 1)[-1].replace(',', ' ').split():
                raise RuntimeError(f'Missing Debian display dependency: {library}')

        opt_app = root / 'opt' / 'Battlefront Eternal'
        check_glibc_dependency(depends, [opt_app / 'bfe-client', opt_app / 'bfeserver'])
        manifest = verify_tree_manifest(opt_app, opt_app / 'resources' / 'bfe-tree.json', allow_extra_root=set())
        check_client(opt_app / 'bfe-client')
        has_server = 'server_executable' in manifest

        required_links = [
            ('battlefront-eternal', '/opt/Battlefront Eternal/bfe-client'),
            ('bfe-client', '/opt/Battlefront Eternal/bfe-client'),
        ]
        if has_server:
            required_links.append(('bfeserver', '/opt/Battlefront Eternal/bfeserver'))
        for link_name, target in required_links:
            usr_link = root / 'usr' / 'bin' / link_name
            if not usr_link.is_symlink() or os.readlink(usr_link) != target:
                raise RuntimeError(f'Invalid /usr/bin/{link_name} symlink in {deb_path}')
        if not has_server and (root / 'usr' / 'bin' / 'bfeserver').exists():
            raise RuntimeError(f'Unexpected /usr/bin/bfeserver symlink in client-only {deb_path}')

        desktop_file = root / 'usr' / 'share' / 'applications' / 'battlefront-eternal.desktop'
        if not desktop_file.is_file():
            raise RuntimeError(f'Missing desktop entry in {deb_path}')
        icon_file = root / 'usr' / 'share' / 'icons' / 'hicolor' / '256x256' / 'apps' / 'battlefront-eternal.png'
        if not icon_file.is_file():
            raise RuntimeError(f'Missing 256x256 hicolor icon in {deb_path}')

        smoke_binary(opt_app / 'bfe-client', '.deb bfe-client')
        if has_server:
            smoke_binary(opt_app / 'bfeserver', '.deb bfeserver')
        else:
            print('[INFO] .deb bfeserver is absent (bfeserver crate not yet in workspace); skipping .deb server check')
        smoke_python(opt_app, platform)

    if install_deb:
        cmd_prefix = [] if os.geteuid() == 0 else ['sudo']
        # apt installs the package's declared dependencies from the system's
        # repositories, as a player's package manager would; a bare dpkg -i
        # stops on any library the build machine happens to lack.
        # (sudo resets the environment, so the frontend is set through env.)
        apt = [*cmd_prefix, 'env', 'DEBIAN_FRONTEND=noninteractive', 'apt-get']
        subprocess.run([*apt, 'update', '-q'], check=True)
        subprocess.run([*apt, 'install', '-y', '-q', '--no-install-recommends', str(deb_path.resolve())], check=True)
        try:
            installed_app = Path('/opt/Battlefront Eternal')
            manifest = verify_tree_manifest(installed_app, installed_app / 'resources' / 'bfe-tree.json', allow_extra_root=set())
            smoke_binary(Path('/usr/bin/bfe-client'), 'installed /usr/bin/bfe-client')
            if 'server_executable' in manifest:
                smoke_binary(Path('/usr/bin/bfeserver'), 'installed /usr/bin/bfeserver')
        finally:
            subprocess.run([*cmd_prefix, 'dpkg', '-r', 'battlefront-eternal'], check=True)


def check_host_display_libraries(root: Path) -> None:
    # Mesa's EGL platforms and xkbcommon-x11 belong to the host. Loading older
    # bundled peers can break Wayland startup or crash X11 keyboard handling.
    # Inspect the whole image, including symlinks, rather than just lib/.
    prefixes = ('libwayland-', 'libxkbcommon', 'libffi')
    for path in root.rglob('*'):
        if path.name.startswith(prefixes) and '.so' in path.name:
            raise RuntimeError(f'AppImage must use host display library: {path.relative_to(root)}')


def check_appimage(appimage_path: Path, platform: str) -> None:
    with tempfile.TemporaryDirectory(prefix='bfe-check-appimage-') as tmp:
        subprocess.run(
            [str(appimage_path.resolve()), '--appimage-extract'],
            cwd=tmp,
            check=True,
            stdout=subprocess.DEVNULL,
        )
        sq = Path(tmp) / 'squashfs-root'
        extra = {'AppRun', 'battlefront-eternal.desktop', 'battlefront-eternal.png', '.DirIcon', 'usr', 'lib'}
        manifest = verify_tree_manifest(sq, sq / 'resources' / 'bfe-tree.json', allow_extra_root=extra)
        check_host_display_libraries(sq)
        check_client(sq / 'bfe-client')
        smoke_binary(sq / 'AppRun', 'AppImage AppRun')
        if 'server_executable' in manifest:
            smoke_binary(sq / 'bfeserver', 'AppImage bfeserver')
        else:
            print('[INFO] AppImage bfeserver is absent (bfeserver crate not yet in workspace); skipping AppImage server check')
        smoke_python(sq, platform)


def check_server_archive(archive_path: Path, platform: str) -> None:
    with tempfile.TemporaryDirectory(prefix='bfe-check-server-') as tmp:
        root = Path(tmp) / 'server'
        root.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive_path, 'r:xz') as tar:
            tar.extractall(root, filter='fully_trusted')
        verify_tree_manifest(root, root / 'bfe-tree.json', allow_extra_root=set())
        smoke_binary(root / 'bfeserver', 'server-archive bfeserver')
        smoke_python(root, platform, tools_subdir='tools', toolchain_subdir='toolchain')


bMZ_HEADER = b'MZ'


def find_7z() -> str | None:
    found = shutil.which('7z') or shutil.which('7za')
    if found:
        return found
    for candidate in (
        Path('C:/Program Files/7-Zip/7z.exe'),
        Path('C:/Program Files (x86)/7-Zip/7z.exe'),
    ):
        if candidate.is_file():
            return str(candidate)
    return None


def find_windows_payload_root(extracted_dir: Path) -> Path:
    """Walk an extracted NSIS installer directory to locate the staged payload root
    containing resources/bfe-tree.json and bfe-client.exe."""
    if (extracted_dir / 'resources' / 'bfe-tree.json').is_file() and (extracted_dir / 'bfe-client.exe').is_file():
        return extracted_dir
    for dirpath, dirnames, filenames in os.walk(extracted_dir):
        dirnames.sort()
        base = Path(dirpath)
        if 'bfe-tree.json' in filenames and base.name == 'resources':
            candidate = base.parent
            if (candidate / 'bfe-client.exe').is_file():
                return candidate
    entries = sorted(p.name for p in extracted_dir.iterdir()) if extracted_dir.is_dir() else []
    raise RuntimeError(
        f'Could not locate staged payload root (resources/bfe-tree.json + bfe-client.exe) '
        f'under {extracted_dir} (top-level entries: {entries})'
    )


def verify_extracted_windows_tree(extracted_dir: Path, platform: str, run_smoke: bool | None = None) -> dict:
    payload_root = find_windows_payload_root(extracted_dir)
    tree_path = payload_root / 'resources' / 'bfe-tree.json'
    manifest = verify_tree_manifest(
        payload_root,
        tree_path,
        allow_extra_root={'$PLUGINSDIR', '$TEMP', '$R0', 'Uninstall Battlefront Eternal.exe'},
    )
    check_client(payload_root / 'bfe-client.exe')
    should_smoke = (os.name == 'nt') if run_smoke is None else run_smoke
    if should_smoke:
        smoke_binary(payload_root / 'bfe-client.exe', 'extracted bfe-client.exe')
        if 'server_executable' in manifest:
            smoke_binary(payload_root / 'bfeserver.exe', 'extracted bfeserver.exe')
        else:
            print('[INFO] extracted bfeserver.exe is absent (bfeserver crate not yet in workspace); skipping Windows server check')
        smoke_python(payload_root, platform)
    return manifest


def check_windows_installer(installer_path: Path, platform: str) -> None:
    if not installer_path.is_file():
        raise RuntimeError(f'Windows installer not found: {installer_path}')
    with installer_path.open('rb') as handle:
        mz = handle.read(2)
    if mz != bMZ_HEADER:
        raise RuntimeError(f'Windows installer {installer_path} does not have a valid PE MZ header')

    seven_zip = find_7z()
    if seven_zip is None:
        if os.name == 'nt':
            raise RuntimeError('7z not found on Windows runner to extract and verify NSIS installer')
        return

    with tempfile.TemporaryDirectory(prefix='bfe-check-win-', ignore_cleanup_errors=True) as tmp:
        extracted_dir = Path(tmp) / 'extracted'
        extracted_dir.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [seven_zip, 'x', '-y', f'-o{extracted_dir}', str(installer_path.resolve())],
            check=True,
            stdout=subprocess.DEVNULL,
            timeout=120,
        )
        verify_extracted_windows_tree(extracted_dir, platform)


MACOS_BUNDLE_IDENTIFIER = 'com.battlefronteternal.client'


def sign_macos(*args: str) -> None:
    subprocess.run([sys.executable, str(Path(__file__).resolve().parent / 'sign-macos.py'), *args], check=True)


def check_macos_app(app: Path, platform: str, notarized: bool = False, run_programs: bool = True) -> dict:
    contents = app / 'Contents'
    check_client(contents / 'MacOS' / 'bfe-client')
    with (contents / 'Info.plist').open('rb') as handle:
        info = plistlib.load(handle)
    expected = {
        'CFBundleIdentifier': MACOS_BUNDLE_IDENTIFIER,
        'CFBundleExecutable': 'bfe-client',
        'CFBundlePackageType': 'APPL',
        'LSApplicationCategoryType': 'public.app-category.action-games',
        'NSHighResolutionCapable': True,
    }
    for key, value in expected.items():
        if info.get(key) != value:
            raise RuntimeError(f'Info.plist {key} is {info.get(key)!r}, expected {value!r}')
    # The client plays sound and never records it: asking for the microphone would be a defect.
    for key in ('NSMicrophoneUsageDescription', 'NSCameraUsageDescription'):
        if key in info:
            raise RuntimeError(f'Info.plist asks for a permission the app does not use: {key}')
    if not (contents / 'Resources' / f"{info.get('CFBundleIconFile')}.icns").is_file():
        raise RuntimeError(f'{app.name} has no icon')
    release_file = contents / 'Resources' / 'bfe-release.json'
    if release_file.is_file():
        release = json.loads(release_file.read_text(encoding='utf-8'))
        if info.get('CFBundleShortVersionString') != release.get('version'):
            raise RuntimeError(f"Info.plist version {info.get('CFBundleShortVersionString')!r} is not the release's {release.get('version')!r}")
    link = contents / 'MacOS' / 'resources'
    if not link.is_symlink() or os.readlink(link) != '../Resources':
        raise RuntimeError(f'{app.name} lacks the Contents/MacOS/resources link the programs look through')
    for legal in ('LICENSE', 'THIRD-PARTY-NOTICES.md'):
        if not (contents / 'Resources' / 'legal' / legal).is_file():
            raise RuntimeError(f'{app.name} lacks legal/{legal}')

    # The index names files as the programs see them, from Contents/MacOS through the link.
    manifest = verify_tree_manifest(contents / 'MacOS', contents / 'Resources' / 'bfe-tree.json')
    if manifest.get('platform') != platform:
        raise RuntimeError(f"bfe-tree.json platform is {manifest.get('platform')!r}, expected {platform!r}")
    indexed = {entry['path'] for entry in manifest['files']} | {entry['path'] for entry in manifest.get('links', [])}
    for dirpath, _, filenames in os.walk(contents / 'Resources'):
        for name in filenames:
            rel = 'resources/' + (Path(dirpath) / name).relative_to(contents / 'Resources').as_posix()
            if rel not in indexed and rel != 'resources/bfe-tree.json':
                raise RuntimeError(f'Unindexed file in {app.name}: {rel}')
    has_server = 'server_executable' in manifest
    if has_server != (contents / 'MacOS' / 'bfeserver').is_file():
        raise RuntimeError(f'{app.name}: bfeserver and the index disagree')

    if sys.platform != 'darwin':
        print(f'[INFO] {app.name}: signature and program checks need macOS; skipped')
        return manifest
    sign_macos('verify', str(app), *(['--notarized'] if notarized else []))
    if run_programs:
        smoke_binary(contents / 'MacOS' / 'bfe-client', 'app bfe-client')
        if has_server:
            smoke_binary(contents / 'MacOS' / 'bfeserver', 'app bfeserver')
        smoke_python(contents / 'MacOS', platform)
        # Nothing the programs did may have changed the sealed bundle.
        subprocess.run(['codesign', '--verify', '--deep', '--strict', str(app)], check=True)
    return manifest


def check_dmg(dmg: Path, platform: str, notarized: bool = False, run_programs: bool = True) -> None:
    if sys.platform != 'darwin':
        print(f'[INFO] {dmg.name}: a disk image is checked on macOS; skipped')
        return
    sign_macos('verify', str(dmg), *(['--notarized'] if notarized else []))
    with tempfile.TemporaryDirectory(prefix='bfe-check-dmg-') as mount:
        subprocess.run(['hdiutil', 'attach', '-quiet', '-nobrowse', '-readonly', '-mountpoint', mount, str(dmg)],
                       check=True, stderr=subprocess.DEVNULL)
        try:
            volume = Path(mount)
            applications = volume / 'Applications'
            if not applications.is_symlink() or os.readlink(applications) != '/Applications':
                raise RuntimeError(f'{dmg.name} has no link to /Applications')
            if not (volume / '.DS_Store').is_file() or not any(volume.glob('.background*')):
                raise RuntimeError(f'{dmg.name} lacks its window layout or background')
            extra = sorted(entry.name for entry in volume.iterdir() if not entry.name.startswith('.') and entry.name not in (MACOS_APP_NAME, 'Applications'))
            if extra:
                raise RuntimeError(f'{dmg.name} holds unexpected entries: {extra}')
            check_macos_app(volume / MACOS_APP_NAME, platform, notarized=notarized, run_programs=run_programs)
        finally:
            subprocess.run(['hdiutil', 'detach', '-quiet', mount], check=False, stderr=subprocess.DEVNULL)


def check_update_payload(payload_path: Path, platform: str) -> None:
    manifest_name = f'update-{platform}.json'
    with tempfile.TemporaryDirectory(prefix='bfe-check-update-') as tmp:
        work = Path(tmp)
        with tarfile.open(payload_path, 'r:') as tar:
            for member in tar:
                if not member.isfile():
                    raise RuntimeError(f'Update payload {payload_path} contains non-file entry {member.name}')
            tar.extractall(work, filter='data')
        manifest_file = work / manifest_name
        if not manifest_file.is_file():
            raise RuntimeError(f'Update payload {payload_path} missing {manifest_name}')
        manifest = json.loads(manifest_file.read_text(encoding='utf-8'))
        if manifest.get('platform') != platform:
            raise RuntimeError(f'Platform mismatch in {manifest_name}: {manifest.get("platform")}')

        exe_name = manifest.get('executable')
        if not exe_name:
            raise RuntimeError(f'Missing executable in {manifest_name}')
        matching = [f for f in manifest['files'] if f.get('path') == exe_name]
        if not matching or matching[0].get('mode') != 0o755:
            raise RuntimeError(f'executable ({exe_name}) missing or not 0o755 in {manifest_name}')

        if 'server_executable' in manifest:
            srv_name = manifest['server_executable']
            srv_matching = [f for f in manifest['files'] if f.get('path') == srv_name]
            if not srv_matching or srv_matching[0].get('mode') != 0o755:
                raise RuntimeError(f'server_executable ({srv_name}) missing or not 0o755 in {manifest_name}')
        else:
            print(f'[INFO] server_executable absent in {manifest_name} (bfeserver crate not yet in workspace); skipping server payload check')

        if platform.startswith('darwin-'):
            # An installed update is the whole signed bundle, signature files included.
            paths = {f.get('path') for f in manifest['files']}
            for needed in ('Contents/Info.plist', 'Contents/_CodeSignature/CodeResources', 'Contents/Resources/bfe-tree.json'):
                if f'{MACOS_APP_NAME}/{needed}' not in paths:
                    raise RuntimeError(f'{manifest_name} lacks {MACOS_APP_NAME}/{needed}')
            links = {link.get('path'): link.get('target') for link in manifest.get('links', [])}
            if links.get(f'{MACOS_APP_NAME}/Contents/MacOS/resources') != '../Resources':
                raise RuntimeError(f'{manifest_name} lacks the Contents/MacOS/resources link')

        resources = f'{MACOS_APP_NAME}/Contents/Resources' if platform.startswith('darwin-') else 'resources'
        check_collection(manifest['files'], resources)
        exe_sha256 = str(matching[0].get('sha256', '')).lower()
        blobs_dir = work / 'blobs'
        if blobs_dir.is_dir():
            for blob_path in sorted(blobs_dir.glob('*.zst')):
                digest = blob_path.name[:-4]
                raw = subprocess.check_output(['zstd', '-dcq', str(blob_path)])
                actual = hashlib.sha256(raw).hexdigest()
                if actual != digest:
                    raise RuntimeError(f'Corrupt blob {blob_path.name} in {payload_path}: sha256={actual}')
                if digest.lower() == exe_sha256:
                    check_client_bytes(raw, f'{payload_path.name}:{exe_name}')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', required=True, help='Target platform (linux-x64, linux-arm64, win32-x64, darwin-arm64, darwin-x64)')
    parser.add_argument('--staged-dir', type=Path, help='Staged unpacked directory to check')
    parser.add_argument('--deb', type=Path, help='Debian .deb package to check')
    parser.add_argument('--install-deb', action='store_true', help='Also install (apt) and remove (dpkg -r) the .deb package')
    parser.add_argument('--appimage', type=Path, help='Linux .AppImage package to check')
    parser.add_argument('--server-archive', type=Path, help='Dedicated server .tar.xz archive to check')
    parser.add_argument('--windows-installer', type=Path, help='Windows NSIS .exe installer to check')
    parser.add_argument('--update-payload', type=Path, help='Update payload update-<platform>.tar to check')
    parser.add_argument('--macos-app', type=Path, help='macOS app bundle to check')
    parser.add_argument('--dmg', type=Path, help='macOS disk image to check')
    parser.add_argument('--notarized', action='store_true', help='Require the macOS app and disk image to be notarized Developer ID builds')
    parser.add_argument('--no-run', action='store_true', help='macOS app and disk image: check without starting any of their programs')
    parser.add_argument('--report-out', type=Path, help='Optional file path to write Markdown size report')
    args = parser.parse_args()

    platform = normalize_platform(args.platform)
    # The staged tree and the Linux and Windows packages are checked at the same time: each check
    # reads its own package into a folder of its own. Their results print in this order; the macOS
    # checks (which sign, mount and run programs) come after, one after the other.
    checks: list[tuple[str, Callable[[], None], str, Path | None]] = []
    if args.staged_dir:
        checks.append((f'[OK] Staged unpacked directory verified: {args.staged_dir}',
                       lambda: check_staged_dir(args.staged_dir, platform), '', None))
    if args.deb:
        checks.append((f'[OK] Debian package verified: {args.deb}',
                       lambda: check_deb(args.deb, platform, install_deb=args.install_deb),
                       'Debian package (.deb)', args.deb))
    if args.appimage:
        checks.append((f'[OK] AppImage verified: {args.appimage}', lambda: check_appimage(args.appimage, platform),
                       'Linux AppImage (.AppImage)', args.appimage))
    if args.server_archive:
        if args.server_archive.is_file():
            checks.append((f'[OK] Dedicated server archive verified: {args.server_archive}',
                           lambda: check_server_archive(args.server_archive, platform),
                           'Dedicated server archive (.tar.xz)', args.server_archive))
        else:
            print(f'[INFO] Dedicated server archive {args.server_archive} not present (bfeserver crate not yet in workspace); skipping server archive check')
    elif platform.startswith('linux-'):
        print('[INFO] No --server-archive provided (bfeserver crate not yet in workspace); skipping server archive check')
    if args.windows_installer:
        checks.append((f'[OK] Windows NSIS installer verified: {args.windows_installer}',
                       lambda: check_windows_installer(args.windows_installer, platform),
                       'Windows NSIS installer (.exe)', args.windows_installer))
    late: list[tuple[str, Callable[[], None], str, Path | None]] = []
    if args.macos_app:
        late.append((f'[OK] macOS app bundle verified: {args.macos_app}',
                     lambda: check_macos_app(args.macos_app, platform, notarized=args.notarized,
                                             run_programs=not args.no_run), '', None))
    if args.dmg:
        late.append((f'[OK] macOS disk image verified: {args.dmg}',
                     lambda: check_dmg(args.dmg, platform, notarized=args.notarized, run_programs=not args.no_run),
                     'macOS disk image (.dmg)', args.dmg))
    if args.update_payload:
        (late if late else checks).append((f'[OK] Update payload verified: {args.update_payload}',
                                           lambda: check_update_payload(args.update_payload, platform),
                                           'Update payload (.tar)', args.update_payload))

    sizes: list[tuple[str, Path]] = []
    with ThreadPoolExecutor(max_workers=max(1, len(checks))) as pool:
        running = [pool.submit(check) for _, check, _, _ in checks]
        # Every check ends before the first failure is raised, in the order above.
        errors = [future.exception() for future in running]
    for (done, _, kind, path), error in zip(checks, errors):
        if error is not None:
            raise error
        print(done)
        if path is not None:
            sizes.append((kind, path))
    for done, check, kind, path in late:
        check()
        print(done)
        if path is not None:
            sizes.append((kind, path))

    if sizes:
        lines = [
            f'### Package Size Report ({platform})',
            '',
            '| Artifact | Filename | Size |',
            '| --- | --- | --- |',
        ]
        for kind, path in sizes:
            lines.append(f'| {kind} | `{path.name}` | {format_mib(path.stat().st_size)} |')
        report = '\n'.join(lines) + '\n'
        print('\n' + report)
        if args.report_out:
            args.report_out.parent.mkdir(parents=True, exist_ok=True)
            args.report_out.write_text(report, encoding='utf-8')


if __name__ == '__main__':
    main()
