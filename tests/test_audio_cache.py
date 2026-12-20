"""Concurrent battles publish shared enhancement metadata atomically."""
import hashlib
import json
import os
import struct
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import enhance_audio
from enhance_audio import cached_sample, cached_segment, write_record


class AudioCacheTest(unittest.TestCase):
    def test_a_damaged_bank_does_not_hide_other_battles_sample_requests(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("reed", "stone", "twine"):
                bank = root / name
                bank.mkdir()
                (bank / "sound.json").write_text(json.dumps({"kind": name, "samples": {"note": [2, 7, 11]}}))
            (root / "stone/sound.json").write_text("{")
            with (mock.patch.object(enhance_audio, "PUBLIC", root),
                  mock.patch.object(enhance_audio, "sample_kinds", side_effect=lambda m: ({"note": m["kind"]}, set()))):
                choices = enhance_audio.battle_sample_choices()
            self.assertEqual(set(choices["note"]), {"reed", "twine"})

    def test_each_battle_uses_its_own_treatment_in_both_jobs_and_on_repair(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            audio = root / 'audio'
            sid = '0x12345678'
            for level, label in [('yarn', 'mvt_foley'), ('spindle', 'thread_fire')]:
                bank = audio / level
                bank.mkdir(parents=True)
                (bank / 'bank.bin').write_bytes(struct.pack('<1024h', *([1000, 500, -700, -300] * 256)))
                (bank / 'sound.json').write_text(json.dumps({
                    'map': level, 'samples': {sid: [0, 1024, 24000]}, 'names': {'sound': label},
                    'objects': [{'type': 'SoundProperties', 'Name': 'sound', 'SampleList': [[sid]]}]}))
            shell = root / 'common/shell'
            shell.mkdir(parents=True)
            (shell / 'shell.json').write_text(json.dumps({'maps': [{'id': 'yarn'}, {'id': 'spindle'}]}))
            env = dict(os.environ, BFE_FAMILY='swbf1', BFE_CONTENT_DIR=str(root))
            tool = [sys.executable, enhance_audio.__file__]
            procs = [subprocess.Popen([*tool, n, '--only', 'samples', '--jobs', '1'], env=env)
                     for n in ('spindle', 'yarn')]
            self.assertEqual([p.wait() for p in procs], [0, 0])
            dest = audio / 'enhanced'
            def report(n):
                return json.loads((dest / n / 'manifest.json').read_bytes())['samples'][sid]
            self.assertEqual(report('spindle')['kind'], 'weapons')
            self.assertEqual(report('yarn')['kind'], 'foley')
            masters = sorted((dest / 'samples').glob(sid + '-*.json'))
            self.assertEqual(len(masters), 2)
            self.assertFalse((dest / 'samples' / (sid + '.flac')).exists())
            expected = {bank: report(bank) for bank in ('yarn', 'spindle')}
            for bank, item in expected.items():
                if item['file'] is not None:
                    self.assertTrue((dest / bank / item['file']).is_file())
            # Change the playback choice on disk and repair without a usable mission index.
            (audio / 'index.json').write_text('{"maps":{},"missions":{}}')
            path = dest / 'yarn/manifest.json'
            manifest = json.loads(path.read_bytes())
            manifest['samples'][sid] = expected['spindle']
            path.write_text(json.dumps(manifest))
            subprocess.run([*tool, '--repair-streams'], env=env, check=True)
            self.assertEqual({bank: report(bank) for bank in expected}, expected)
            stamps = {p: p.stat().st_mtime_ns for p in masters}
            subprocess.run([*tool, '--repair-streams'], env=env, check=True)
            self.assertTrue(all(p.stat().st_mtime_ns == t for p, t in stamps.items()))

    def test_the_service_makes_each_battle_as_a_run_of_its_own_does(self):
        import threading
        sid = '0x12345678'
        made = {}
        with tempfile.TemporaryDirectory() as directory:
            for way in ('alone', 'served'):
                root = Path(directory) / way
                audio = root / 'audio'
                for level, label in [('yarn', 'mvt_foley'), ('spindle', 'thread_fire')]:
                    bank = audio / level
                    bank.mkdir(parents=True)
                    (bank / 'bank.bin').write_bytes(struct.pack('<1024h', *([1000, 500, -700, -300] * 256)))
                    (bank / 'sound.json').write_text(json.dumps({
                        'map': level, 'samples': {sid: [0, 1024, 24000]}, 'names': {'sound': label},
                        'objects': [{'type': 'SoundProperties', 'Name': 'sound', 'SampleList': [[sid]]}]}))
                env = dict(os.environ, BFE_FAMILY='swbf1', BFE_CONTENT_DIR=str(root))
                tool = [sys.executable, enhance_audio.__file__]
                if way == 'alone':
                    for name in ('yarn', 'spindle'):
                        subprocess.run([*tool, name, '--jobs', '2'], env=env, check=True, capture_output=True, timeout=300)
                else:
                    # One battle at a time with standard input left open, as the preparation hands them
                    # over: the workers start while the service is waiting for the next.
                    service = subprocess.Popen([*tool, '--serve', '--jobs', '2'], env=env, stdin=subprocess.PIPE,
                                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
                    watchdog = threading.Timer(300, service.kill)
                    watchdog.start()
                    ends, said = [], []
                    try:
                        for name in ('yarn', 'spindle'):
                            service.stdin.write(json.dumps({'battle': name, 'session': None}) + '\n')
                            service.stdin.flush()
                            for line in service.stdout:
                                event = json.loads(line[2:]) if line.startswith('@@') else {}
                                said.append(line.strip())
                                if event.get('event') == 'battle':
                                    ends.append((event['battle'], event['ok']))
                                    break
                        service.stdin.close()
                        # A worker may answer only after the last battle is made: keep what the
                        # service says until it ends.
                        said.extend(line.strip() for line in service.stdout)
                        self.assertEqual(service.wait(60), 0)
                    finally:
                        watchdog.cancel()
                        service.kill()
                        service.stdout.close()
                        service.wait()
                    self.assertEqual(ends, [('yarn', True), ('spindle', True)])
                    # The log says the service is up, its workers too, and each battle it takes and what it cost.
                    for start in ('Enhanced sound service up: 2 workers within', 'Enhanced sound: first worker ready after', 'Enhanced sound: workers ready after',
                                  '[yarn] taken: 0 stream segments and 1 samples to make',
                                  '[yarn] Enhanced sound took 1 item runs', '[spindle] taken:'):
                        # Anywhere in a line: the workers answer on a thread of their own, whose line can
                        # run into one the service prints at the same moment.
                        self.assertTrue(any(start in line for line in said), (start, said))
                made[way] = {name: json.loads((audio / 'enhanced' / name / 'manifest.json').read_bytes())
                             for name in ('yarn', 'spindle')}
        self.assertEqual(made['served'], made['alone'])

    def test_concurrent_shared_record_writers(self):
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / 'shared.json'
            with ThreadPoolExecutor(max_workers=16) as pool:
                list(pool.map(lambda n: write_record(target, 'weapon', False, {'writer': n}), range(128)))
            record = json.loads(target.read_text())
            self.assertIn(record['report']['writer'], range(128))
            self.assertEqual(record['kind'], 'weapon')
            self.assertFalse(record['loop'])
            self.assertEqual(list(Path(directory).glob('*.part')), [])

    def test_finished_sample_is_reused(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(enhance_audio, 'OUT', Path(directory)):
            samples = Path(directory) / 'samples'
            samples.mkdir()
            flac = samples / '0x1234.flac'
            flac.write_bytes(b'fLaC')
            report = {'file': 'samples/0x1234.flac', 'rate': 48000, 'source_frames': 128}
            write_record(samples / '0x1234.json', 'weapon', False, report,
                         flacSha256=hashlib.sha256(flac.read_bytes()).hexdigest())
            for family in ('swbf1', 'swbf2'):
                with mock.patch.dict(os.environ, BFE_FAMILY=family):
                    self.assertEqual(cached_sample('0x1234', 'weapon', False), report)
                    self.assertIsNone(cached_sample('0x1234', 'weapon', True), 'other settings')
            with mock.patch.dict(os.environ, BFE_FAMILY='swbf2'):
                flac.write_bytes(b'changed')
                self.assertIsNone(cached_sample('0x1234', 'weapon', False), 'different recording')
            flac.unlink()
            self.assertIsNone(cached_sample('0x1234', 'weapon', False), 'its file is gone')

    def test_finished_segment_is_reused(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(enhance_audio, 'OUT', Path(directory)):
            base = Path(directory) / 'streams' / 'bes1'
            base.mkdir(parents=True)
            (base / '0xdd.opus').write_bytes(b'OggS')
            record = base / '0xdd.json'
            report = {'files': {'stereo': 'streams/bes1/0xdd.opus'}}
            write_record(record, 'music', True, report)
            with mock.patch.dict(os.environ, BFE_FAMILY='swbf1'):
                self.assertEqual(cached_segment('bes1', '0xdd', 'music', True), report)
            with mock.patch.dict(os.environ, BFE_FAMILY='swbf2'):
                self.assertIsNone(cached_segment('bes1', '0xdd', 'music', True), 'missing source frame count')
                report['source_frames'] = 128
                write_record(record, 'music', True, report)
                self.assertEqual(cached_segment('bes1', '0xdd', 'music', True), report)

    def test_refused_replace_of_a_current_record(self):
        # Windows refuses the rename while another battle holds the record open.
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / 'shared.json'
            write_record(target, 'weapon', False, {'writer': 'first'})
            with mock.patch.object(Path, 'replace', side_effect=PermissionError(13, 'Access is denied')), \
                    mock.patch.object(enhance_audio.time, 'sleep'):
                write_record(target, 'weapon', False, {'writer': 'second'})
                self.assertEqual(json.loads(target.read_text())['report']['writer'], 'first')
                with self.assertRaises(PermissionError, msg='a stale record must be replaced'):
                    write_record(target, 'voice', False, {'writer': 'third'})
            self.assertEqual(list(Path(directory).glob('*.part')), [])

    def test_replace_retries_a_brief_refusal(self):
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / 'shared.json'
            real = Path.replace
            # The answer Windows gives while another program holds the file: only that one is waited
            # out, on any system this test runs on.
            def refusal():
                error = PermissionError(13, 'Access is denied')
                error.winerror = 5
                return error
            refusals = iter([refusal(), refusal()])

            def flaky(self, other):
                error = next(refusals, None)
                if error:
                    raise error
                return real(self, other)
            with mock.patch.object(Path, 'replace', flaky), mock.patch.object(enhance_audio.time, 'sleep'):
                write_record(target, 'weapon', False, {'writer': 'only'})
            self.assertEqual(json.loads(target.read_text())['report']['writer'], 'only')


if __name__ == '__main__':
    unittest.main()
