import json
import tempfile
import unittest
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo
from meditation import read_config, target_time

class ConfigTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.video = Path(self.tmp.name) / 'test.mp4'
        self.video.touch()
        self.cfg = {'meeting_number':'12345678901', 'meeting_passcode':'abc', 'display_name':'Test', 'recording':str(self.video), 'timezone':'America/Toronto', 'playback_time':'05:55'}
        self.path = Path(self.tmp.name) / 'config.json'
    def read(self):
        self.path.write_text(json.dumps(self.cfg))
        return read_config(self.path)
    def test_defaults(self):
        self.assertEqual(self.read()['discussion_seconds'], 300)
    def test_reject_invalid_meeting(self):
        self.cfg['meeting_number'] = 'abc'
        with self.assertRaises(ValueError): self.read()
    def test_reject_negative_discussion(self):
        self.cfg['discussion_seconds'] = -1
        with self.assertRaises(ValueError): self.read()
    def test_timezone_target_after_dst(self):
        cfg = self.read()
        now = datetime(2026, 3, 9, 5, 52, tzinfo=ZoneInfo('America/Toronto'))
        target = target_time(cfg, now)
        self.assertEqual((target.hour, target.minute, target.utcoffset().total_seconds()), (5, 55, -14400))

if __name__ == '__main__': unittest.main()
