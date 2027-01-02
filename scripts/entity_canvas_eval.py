#!/usr/bin/env python3
"""
Autonomous 3Blue1Brown Multi-Beat Visual Eval Harness (v0.8).

Tests a real 3-beat physics explanation (Phase Cancellation / Acoustic Echo)
synced directly to 24kHz PCM audio_sync.chunk_idx, plus barge-in freeze,
and captures PNGs for direct visual inspection.
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

OUT_DIR = Path("/tmp/entity_canvas_eval")
OUT_DIR.mkdir(parents=True, exist_ok=True)
URL = "http://127.0.0.1:8793"

SCENE_3B1B = {
    "title": "ACOUSTIC PHASE CANCELLATION",
    "_emitted_at_ms": int(time.time() * 1000),
    "beats": [
        {
            "title": "SPEAKER ECHO",
            "ops": [
                {"op": "axes", "id": "ax", "x": 0.50, "y": 0.54, "w": 0.72, "h": 0.62, "xlabel": "t (ms)", "ylabel": "P(t)"},
                {"op": "curve", "id": "echo", "fn": "sin", "amp": 0.75, "freq": 2.0, "phase": 0.0, "color": "coral", "fill": True, "label": "Speaker Echo"},
                {"op": "eq", "id": "eq1", "x": 0.50, "y": 0.14, "text": "y₁(t) = A sin(ωt)", "color": "coral"},
            ],
        },
        {
            "title": "INVERTED REFERENCE",
            "ops": [
                {"op": "curve", "id": "inv", "fn": "sin", "amp": 0.75, "freq": 2.0, "phase": 3.14159, "color": "cyan", "fill": True, "label": "AEC3 Inverted (−y₁)"},
                {"op": "vector", "id": "v_cancel", "x1": 0.36, "y1": 0.36, "x2": 0.36, "y2": 0.72, "color": "gold", "label": "Δφ = π"},
                {"op": "eq", "id": "eq1", "x": 0.50, "y": 0.14, "text": "y₁(t) + y₂(t) = A sin(ωt) − A sin(ωt) = 0", "color": "gold"},
            ],
        },
        {
            "title": "CLEAN VOICE ISOLATED",
            "ops": [
                {"op": "curve", "id": "echo", "fn": "sin", "amp": 0.08, "freq": 2.0, "phase": 0.0, "color": "dim", "fill": False, "label": ""},
                {"op": "curve", "id": "inv", "fn": "sin", "amp": 0.08, "freq": 2.0, "phase": 3.14159, "color": "dim", "fill": False, "label": ""},
                {"op": "curve", "id": "voice", "fn": "damped", "amp": 0.82, "freq": 1.6, "phase": 0.0, "color": "sage", "fill": True, "label": "Clean Voice (−35 dB Echo)"},
                {"op": "eq", "id": "eq1", "x": 0.50, "y": 0.14, "text": "Clean Signal = Mic(t) − AEC3(t)", "color": "sage"},
            ],
        },
    ],
}

CHUNKS = [
    "Every word from your speaker bounces straight back into the MacBook microphone as a pressure wave.",
    "WebRTC echo cancellation adds an exact phase-inverted copy shifted by pi radians so the two waves cancel to zero.",
    "What survives is your razor-clean voice alone, letting you barge in cleanly in under a hundred milliseconds.",
]


def ab(*args: str) -> str:
    res = subprocess.run(["agent-browser", *args], capture_output=True, text=True, check=True)
    return res.stdout.strip()


def eval_js(expr: str) -> dict:
    raw = ab("eval", f"JSON.stringify({expr})")
    parsed = json.loads(raw)
    if isinstance(parsed, str):
        parsed = json.loads(parsed)
    return parsed


def main() -> int:
    failures: list[str] = []
    ab("open", URL)
    ab("set", "viewport", "1440", "900")
    time.sleep(0.7)

    for beat_idx, fname in [(0, "v08_beat0.png"), (1, "v08_beat1.png"), (2, "v08_beat2.png")]:
        now_ms = int(time.time() * 1000)
        state = {
            "voice_state": "speaking",
            "tts_sync": {"stt_ms": 58, "tts_ms": 18, "tts_seq": 100 + beat_idx},
            "audio_sync": {
                "turn_id": 44,
                "chunk_idx": beat_idx,
                "total_chunks": 3,
                "chunk_text": CHUNKS[beat_idx],
                "all_chunks": CHUNKS,
                "started_at_ms": now_ms - 1800,
                "audio_duration_ms": 3600,
                "played_ms": 1800,
                "finalized": True,
                "sample_rate": 24000,
                "state": "speaking",
                "updated_at_ms": now_ms,
            },
            "live_transcript": [{"ts": "16:59:00", "who": "you", "text": "Explain how acoustic phase cancellation works visually."}],
            "turns": [],
            "threads": [{"id": "t1", "project": "Entity", "title": "3Blue1Brown Live Visual Engine", "status": "running", "pending_reqs": 0, "updated_at": "2027-01-01T21:59:00Z"}],
            "traces": [{"id": "1", "src": "COS", "tool": "scene_dsl", "detail": "3-beat phase cancellation", "status": "completed", "dur_ms": 4, "ts": time.time()}],
            "scene": SCENE_3B1B,
        }
        r = eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(state)}, 0)")
        time.sleep(0.85)  # let Manim Create() stroke draw-in complete cleanly
        ab("screenshot", str(OUT_DIR / fname))
        tag = eval_js("({phase: document.getElementById('phase-tag').textContent, badge: document.getElementById('sync-badge').textContent})")
        print(f"Beat {beat_idx}:", tag)
        if f"BEAT {beat_idx + 1}/3" not in tag["phase"]:
            failures.append(f"Beat {beat_idx} missing BEAT {beat_idx + 1}/3 in phase tag: {tag}")

    # Barge-in freeze check on Beat 1
    now_ms = int(time.time() * 1000)
    int_state = {
        "voice_state": "listening",
        "tts_sync": {"stt_ms": 58, "tts_ms": 18, "tts_seq": 103},
        "audio_sync": {
            "turn_id": 44,
            "chunk_idx": 1,
            "total_chunks": 3,
            "chunk_text": CHUNKS[1],
            "all_chunks": CHUNKS,
            "started_at_ms": now_ms - 1600,
            "audio_duration_ms": 3600,
            "played_ms": 1600,
            "finalized": True,
            "sample_rate": 24000,
            "state": "interrupted",
            "updated_at_ms": now_ms,
        },
        "live_transcript": [{"ts": "16:59:00", "who": "you", "text": "Explain how acoustic phase cancellation works visually."}],
        "turns": [],
        "threads": [{"id": "t1", "project": "Entity", "title": "3Blue1Brown Live Visual Engine", "status": "running", "pending_reqs": 0, "updated_at": "2027-01-01T21:59:00Z"}],
        "traces": [],
        "scene": SCENE_3B1B,
    }
    eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(int_state)}, 0)")
    time.sleep(0.3)
    ab("screenshot", str(OUT_DIR / "v08_interrupted.png"))
    tag_int = eval_js("({badge: document.getElementById('sync-badge').textContent, active: document.querySelector('.word-active')?.textContent || ''})")
    print("Interrupted:", tag_int)
    if "INTERRUPTED" not in tag_int["badge"]:
        failures.append(f"Expected INTERRUPTED badge: {tag_int}")

    errs = ab("errors")
    ab("close")
    if errs:
        failures.append(f"Console/page errors: {errs}")
    if failures:
        print("FAILURES:", failures)
        return 1
    print("ALL v0.8 3B1B MULTI-BEAT ASSERTIONS PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
