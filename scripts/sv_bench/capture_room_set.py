#!/usr/bin/env python3
"""
Isolated room-mic capture helper for real-world speaker verification benchmarking.
Records straight from macOS default mic via ffmpeg into ~/.cache/entity-sv-bench/room_real/
WITHOUT touching entity-face, voiceprint.json, or any production state.

Usage:
  ~/.cache/entity-sv-bench/.venv/bin/python scripts/sv_bench/capture_room_set.py
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

OUT_DIR = Path.home() / ".cache/entity-sv-bench/room_real"


def record_wav(out_path: Path, seconds: int, prompt: str) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    input(f"\n[READY] {prompt}\n  Press ENTER to record for {seconds}s...")
    print(f"  Recording {seconds}s -> {out_path.name} ...")
    subprocess.run(
        [
            "ffmpeg", "-y", "-nostdin", "-v", "error",
            "-f", "avfoundation", "-i", ":0",
            "-ac", "1", "-ar", "16000", "-t", str(seconds),
            str(out_path),
        ],
        check=True,
    )
    print(f"  Saved {out_path}")


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    print(f"Capturing isolated real room-mic benchmark clips into {OUT_DIR}")
    print("Note: Pause entity-cos mic or keep room quiet for enroll clips.")
    record_wav(OUT_DIR / "enroll_room_1.wav", 25, "ENROLL: Speak naturally at your normal desk distance for 25s.")
    record_wav(OUT_DIR / "test_pos_desk.wav", 25, "TEST POS (Desk): Say 10-15 short commands ('Hey entity', 'Yeah stop', 'Check my calendar', etc.).")
    record_wav(OUT_DIR / "test_pos_far.wav", 20, "TEST POS (Far-field): Move 2-3 meters away / turn head and speak naturally.")
    record_wav(OUT_DIR / "test_neg_media.wav", 30, "TEST NEG (YouTube/TV): Play YouTube/podcast/TV on speakers while staying silent.")
    print(f"\nDone! Run: ~/.cache/entity-sv-bench/.venv/bin/python scripts/sv_bench/run_bench.py --room-dir {OUT_DIR}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
