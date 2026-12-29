"""Panel imports and the signed-channel update loop use no retail game files here."""
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[1]
EGGS = ROOT / 'build/native/eggs'
SPEC = importlib.util.spec_from_file_location('generate_eggs', EGGS / 'generate.py')
generator = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(generator)


class HostedServers(unittest.TestCase):
    def test_imports_are_current(self):
        for name, contents in generator.imports().items():
            with self.subTest(name=name):
                self.assertEqual((EGGS / name).read_text(encoding='utf-8'), contents,
                                 'Run python3 build/native/eggs/generate.py')

    def test_imports_match_the_packaged_launcher(self):
        script = (EGGS / 'install.sh').read_text(encoding='utf-8')
        if sys.platform == 'linux':
            subprocess.run(['bash', '-n', str(EGGS / 'install.sh')], check=True)
        launcher = (ROOT / 'build/native/host-runtime/update/egg.js').read_text(encoding='utf-8')
        self.assertIn('bfeserver-egg:', launcher)
        self.assertIn('Ready on', launcher)
        self.assertIn('host-runtime', script)
        self.assertIn('update/egg.js', script)
        self.assertIn('gpgv --keyring', script)
        self.assertIn('sha256sum -c -', script)

        ptero = json.loads((EGGS / 'egg-pterodactyl-battlefront-eternal.json').read_text(encoding='utf-8'))
        self.assertEqual(ptero['meta']['version'], 'PTDL_v2')
        self.assertEqual(ptero['startup'], generator.START)
        self.assertEqual(json.loads(ptero['config']['startup'])['done'], generator.READY)
        self.assertEqual(ptero['scripts']['installation']['script'], script)
        variables = {v['env_variable']: v['default_value'] for v in ptero['variables']}
        self.assertEqual(variables['BFE_AUTO_UPDATE'], '1')
        self.assertEqual(variables['STEAM_USER'], '')
        self.assertIn('flock -n -F', ptero['startup'])

        pelican = (EGGS / 'egg-battlefront-eternal.yaml').read_text(encoding='utf-8')
        if importlib.util.find_spec('yaml'):
            import yaml
            parsed = yaml.safe_load(pelican)
            self.assertEqual(parsed['meta']['version'], 'PLCN_v3')
            self.assertEqual(parsed['startup_commands']['Default'], generator.START)
            self.assertEqual(parsed['config']['startup']['done'], generator.READY)
            self.assertEqual(parsed['scripts']['installation'], ptero['scripts']['installation'])
            self.assertEqual({v['env_variable']: v['default_value'] for v in parsed['variables']}, variables)

    @unittest.skipUnless(sys.platform == 'linux' and shutil.which('node'), 'requires a Linux Node.js runtime')
    def test_update_loop(self):
        if subprocess.run(['node', '-e', 'process.exit(require("node:zlib").zstdCompressSync ? 0 : 1)']).returncode:
            self.skipTest('the server updater needs Node.js with zstd')
        run = subprocess.run(['node', '--test', 'tests/server_egg.test.mjs'], cwd=ROOT, timeout=180,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.assertEqual(run.returncode, 0, run.stdout)


if __name__ == '__main__':
    unittest.main()
