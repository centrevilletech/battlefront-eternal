"""What gets shipped from the standalone interpreter, on fresh and cached builds."""
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest import mock


def load(name):
    path = Path(__file__).parents[1] / 'build/native' / f'{name}.py'
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fetch = load('fetch-toolchain')
stage = load('stage')
check = load('check-packages')


class PythonToolchainTests(unittest.TestCase):
    def test_only_the_host_runs_pip(self):
        with mock.patch.object(fetch, 'download'), mock.patch.object(fetch, 'run') as run, \
                mock.patch.object(fetch, 'ensure_host_python', return_value=Path('host/python')), \
                mock.patch.object(fetch, 'prune_python'):
            for target in fetch.TARGETS.values():
                fetch.fetch_python(target, Path('target'))
                command, args = run.call_args.args
                self.assertEqual(command, str(Path('host/python')))
                self.assertEqual(args[:3], ['-m', 'pip', 'install'])
                self.assertTrue(Path(args[args.index('--target') + 1]).is_relative_to('target/python'))

    def test_an_nsis_that_is_not_the_pinned_file_is_never_unpacked(self):
        with tempfile.TemporaryDirectory() as temporary, mock.patch.object(fetch, 'ROOT', Path(temporary)), \
                mock.patch.object(fetch, 'CACHE', Path(temporary) / 'cache'), \
                mock.patch.object(fetch, 'unpack') as unpack, \
                mock.patch.object(fetch.urllib.request, 'urlopen', return_value=io.BytesIO(b'something else')):
            with self.assertRaises(fetch.DigestMismatch):
                fetch.fetch_nsis()
            unpack.assert_not_called()
            self.assertEqual(list((Path(temporary) / 'cache').iterdir()), [])

    def test_pruning_and_staging_preserve_runtime_files(self):
        for windows in (True, False):
            site = 'Lib/site-packages' if windows else 'lib/python3.13/site-packages'
            drop = ['include/Python.h', f'{site}/pip/__init__.py', f'{site}/pip-26.2.dist-info/METADATA']
            keep = ['LICENSE.txt', f'{site}/numpy/_core/include/numpy/arrayobject.h',
                    f'{site}/numpy.libs/blas.dll', f'{site}/scipy/libs/data', f'{site}/PIL/Image.py',
                    f'{site}/pillow-13.dist-info/METADATA', f'{site}/cffi/__init__.py',
                    f'{site}/soundfile.py', f'{site}/soxr/__init__.py', f'{site}/pipelines.py']
            if windows:
                drop += ['tcl/tk8.6/tk.tcl', 'libs/python313.lib', 'DLLs/tcl86t.dll', 'DLLs/tk86t.dll',
                         'DLLs/_testcapi.pyd', 'DLLs/_ctypes_test.pyd', 'DLLs/_tkinter.pyd']
                keep += ['python.exe', 'python313.dll', 'DLLs/sqlite3.dll', 'DLLs/_sqlite3.pyd',
                         'DLLs/_ssl.pyd', 'DLLs/libssl-3-x64.dll', 'DLLs/libcrypto-3-x64.dll',
                         'DLLs/libffi-8.dll', 'DLLs/_ctypes.pyd', 'DLLs/_multiprocessing.pyd']
            else:
                dynload = 'lib/python3.13/lib-dynload'
                drop += ['bin/pip3.13', 'bin/idle3', 'bin/idle3.13', 'lib/tcl8.6/init.tcl', 'lib/tk8.6/tk.tcl',
                         'lib/tcl9/pkgIndex.tcl', 'lib/tcl9.0/init.tcl', 'lib/tk9.0/tk.tcl',
                         'lib/itcl4.3.8/pkgIndex.tcl', 'lib/thread3.0.6/pkgIndex.tcl',
                         'lib/libtcl9.0.so', 'lib/libtcl9tk9.0.so', 'lib/libtcl9.0.dylib', 'lib/libtcl9tk9.0.dylib',
                         f'{dynload}/_tkinter.cpython-313-darwin.so', f'{dynload}/_tkinter.cpython-313-x86_64-linux-gnu.so']
                keep += ['bin/python3', 'bin/pydoc3', 'lib/libpython3.13.dylib', 'lib/libpython3.13.so.1.0',
                         'lib/python3.13/threading.py', f'{dynload}/_ssl.so', f'{dynload}/_multiprocessing.so',
                         f'{site}/threadpoolctl.py', f'{site}/PIL/_tkinter_finder.py']
            with self.subTest(windows=windows), tempfile.TemporaryDirectory() as temporary:
                source, dest = Path(temporary) / 'source', Path(temporary) / 'stage'
                for name in keep + drop:
                    path = source / 'python' / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.touch()
                stage.copy_toolchain(source, dest)
                self.assertTrue(all((source / 'python' / name).is_file() for name in drop))
                fetch.prune_python(source / 'python')
                for root in (source, dest):
                    files = {p.relative_to(root / 'python').as_posix()
                             for p in root.rglob('*') if p.is_file()}
                    self.assertEqual(files, set(keep))

    def test_smoke_rejects_missing_runtime_dependency(self):
        with tempfile.TemporaryDirectory() as temporary, mock.patch.object(check.subprocess, 'run') as run:
            root = Path(temporary)
            for name in ('resources/toolchain/python/python.exe', 'resources/tools/prepare.py'):
                path = root / name
                path.parent.mkdir(parents=True)
                path.touch()
            run.return_value = mock.Mock(returncode=1, stderr='No module named soxr')
            with self.assertRaisesRegex(RuntimeError, 'No module named soxr'):
                check.smoke_python(root, 'win32-x64')
            args = run.call_args.args[0]
            self.assertIn('-I', args)
            self.assertIn('-B', args)
            for module in ('numpy', 'scipy.signal', 'soundfile', 'soxr', 'cffi', 'PIL', '_webp'):
                self.assertIn(module, args[args.index('-c') + 1])
