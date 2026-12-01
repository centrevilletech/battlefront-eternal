"""The Enhanced sound service reads its battles from standard input without ever leaving a read
waiting there, and on Windows no process it starts is given that pipe (preview 398's service
never started a worker on Windows: they stopped at their start behind its waiting read)."""

import importlib.util
import os
import subprocess
import sys
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
AUDIO = all(importlib.util.find_spec(name) is not None for name in ("numpy", "soundfile", "soxr", "scipy"))

# Reads requests as the service does and says what it got, one line each: a line, "" for none yet,
# None once the input has closed. "child" starts a process with this one's standard input and says
# how many bytes it read there (NUL gives 0 at once; the requests' pipe would hold it until closed).
SERVICE = r'''
import subprocess, sys
sys.path.insert(0, sys.argv[1])
from enhance_audio import Requests
requests = Requests()
print("ready", flush=True)
while True:
    line = requests.get(True)
    if line == "child":
        print(subprocess.run([sys.executable, "-c", "import sys; print(len(sys.stdin.buffer.read()))"],
                             capture_output=True, text=True, timeout=30).stdout.strip(), flush=True)
        print(repr(requests.get(False)), flush=True)
        continue
    print(repr(line), flush=True)
    if line is None:
        break
'''


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class ServiceInputTests(unittest.TestCase):
    def service(self):
        env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
        process = subprocess.Popen([sys.executable, "-c", SERVICE, str(TOOLS)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.addCleanup(process.kill)
        self.assertEqual(process.stdout.readline().strip(), b"ready", process.stderr.read(4000) if process.poll() else b"")
        return process

    def say(self, process, data):
        process.stdin.write(data)
        process.stdin.flush()

    def heard(self, process):
        return process.stdout.readline().decode().strip()

    def test_lines_come_whole_and_the_end_once_the_input_closes(self):
        process = self.service()
        self.say(process, b'{"battle": "a"}\n{"bat')
        self.assertEqual(self.heard(process), repr('{"battle": "a"}'))
        self.say(process, b'tle": "b"}\n\n  \n{"battle": "c"}')
        self.assertEqual(self.heard(process), repr('{"battle": "b"}'))
        process.stdin.close()
        self.assertEqual(self.heard(process), repr('{"battle": "c"}'))
        self.assertEqual(self.heard(process), "None")
        self.assertEqual(process.wait(30), 0)

    @unittest.skipUnless(os.name == "nt", "the requests' pipe is kept from children on Windows")
    def test_a_process_the_service_starts_is_not_given_the_requests(self):
        process = self.service()
        # More is waiting in the pipe while the child runs: the child must not see it (it reads NUL), and
        # the service still has it afterwards.
        self.say(process, b"child\n" + b'{"battle": "next"}\n')
        self.assertEqual(self.heard(process), "0")
        self.assertEqual(self.heard(process), repr('{"battle": "next"}'))
        process.stdin.close()
        self.assertEqual(self.heard(process), "None")
        self.assertEqual(process.wait(30), 0)


@unittest.skipUnless(AUDIO, "requires Enhanced Sound dependencies")
class LibrariesTests(unittest.TestCase):
    def test_the_service_loads_no_sound_library_until_an_item_needs_one(self):
        probe = ("import sys; sys.path.insert(0, sys.argv[1]); import enhance_audio as a; "
                 "print(sorted(m for m in ('numpy', 'scipy', 'soxr', 'soundfile') if m in sys.modules)); "
                 "a.np.zeros(1); print(a.np is sys.modules['numpy'], 'scipy' in sys.modules)")
        result = subprocess.run([sys.executable, "-c", probe, str(TOOLS)], capture_output=True, text=True, timeout=120)
        self.assertEqual(result.stdout.split("\n")[:2], ["[]", "True False"], result.stderr)


if __name__ == "__main__":
    unittest.main()
