#!/usr/bin/env python3
"""Unit tests for zero-token room delta watcher resilience and settled delta emission."""
from __future__ import annotations

import json
import sys
import tempfile
import threading
import unittest
from pathlib import Path

import numpy as np

SCRIPTS_DIR = Path(__file__).resolve().parent.parent / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import entity_vision_room as room  # noqa: E402


def _make_frame(val: int, rect: tuple[int, int, int, int] | None = None, rect_val: int = 230) -> np.ndarray:
    img = np.full((180, 320, 3), val, dtype=np.uint8)
    if rect is not None:
        x1, y1, x2, y2 = rect
        img[y1:y2, x1:x2] = rect_val
    return img


class TestEntityVisionRoomWatch(unittest.TestCase):
    def test_watch_emits_settled_delta_and_ignores_still(self):
        with tempfile.TemporaryDirectory() as td:
            vdir = Path(td)
            base = _make_frame(40)
            changed = _make_frame(40, rect=(160, 60, 260, 140), rect_val=235)
            # Sequence: init baseline, 1 still check, then changed frame held still across settle_s
            frames = [base, base, changed, changed, changed]
            idx = {"i": 0}

            def grab() -> np.ndarray:
                fr = frames[min(idx["i"], len(frames) - 1)]
                idx["i"] += 1
                return fr

            rc = room.watch_room_delta(
                "mac",
                grab,
                interval_s=0.05,
                settle_s=0.08,
                max_checks=6,
                vision_dir=vdir,
                stop_event=threading.Event(),
            )
            self.assertEqual(rc, 0)
            self.assertTrue((vdir / "settled" / "mac.jpg").exists())
            deltas_file = vdir / "room_deltas.jsonl"
            self.assertTrue(deltas_file.exists())
            lines = [json.loads(l) for l in deltas_file.read_text(encoding="utf-8").splitlines() if l.strip()]
            self.assertEqual(len(lines), 1)
            self.assertEqual(lines[0]["camera"], "mac")
            self.assertTrue(Path(lines[0]["crop"]).exists())

    def test_watch_pauses_when_lid_closed_and_handles_camera_errors(self):
        with tempfile.TemporaryDirectory() as td:
            vdir = Path(td)
            calls = {"grab": 0, "pause": 0}

            def is_paused() -> bool:
                calls["pause"] += 1
                return calls["pause"] <= 2

            def flaky_grab() -> np.ndarray:
                calls["grab"] += 1
                if calls["grab"] == 1:
                    raise RuntimeError("Camera busy")
                return _make_frame(50)

            rc = room.watch_room_delta(
                "mac",
                flaky_grab,
                interval_s=0.02,
                settle_s=0.04,
                max_checks=4,
                vision_dir=vdir,
                is_paused=is_paused,
                pause_sleep_s=0.02,
                max_backoff_s=0.05,
                stop_event=threading.Event(),
            )
            self.assertEqual(rc, 0)
            # First 2 ticks paused (grab not called), 3rd tick errored, 4th tick recovered and initialized baseline
            self.assertEqual(calls["pause"], 4)
            self.assertEqual(calls["grab"], 2)
            self.assertTrue((vdir / "settled" / "mac.jpg").exists())


if __name__ == "__main__":
    unittest.main()
