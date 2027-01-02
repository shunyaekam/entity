#!/usr/bin/env python3
"""
Autonomous 3Blue1Brown Multi-Beat Visual & Sync Eval Harness (v1.1).

Verifies against the live Entity Visual Companion (default http://127.0.0.1:8793):
1. 3-beat physics explanation (Phase Cancellation) with zero bounding-box overlaps.
2. Barge-in freeze (FROZEN badge + frozen word highlight).
3. Normalized-radius node + flow + box + callout layout with zero overlaps.
4. Continuous 60fps bouncing-word progression with ZERO mid-utterance stall
   (proving removal of the 140ms localDelta freeze cap).
5. Zero browser console/page errors.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

OUT_DIR = Path("/tmp/entity_canvas_eval")
OUT_DIR.mkdir(parents=True, exist_ok=True)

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

SCENE_NODES = {
    "title": "SIGNAL PIPELINE TOPOLOGY",
    "_emitted_at_ms": int(time.time() * 1000),
    "beats": [
        {
            "title": "LIVE FLOW",
            "ops": [
                {"op": "node", "id": "mic", "x": 0.22, "y": 0.50, "r": 0.08, "shape": "ring", "label": "MIC ARRAY", "metric": "48 kHz", "color": "coral"},
                {"op": "node", "id": "aec", "x": 0.50, "y": 0.50, "r": 0.08, "shape": "box", "label": "AEC3 FILTER", "metric": "-35 dB", "color": "gold"},
                {"op": "node", "id": "vad", "x": 0.78, "y": 0.50, "r": 0.09, "shape": "ring", "label": "BARGE-IN VAD", "metric": "18 ms", "color": "cyan"},
                {"op": "flow", "from": "mic", "to": "aec", "color": "coral", "packets": 3, "label": "PCM"},
                {"op": "flow", "from": "aec", "to": "vad", "color": "cyan", "packets": 3, "label": "CLEAN"},
                {"op": "callout", "x": 0.50, "y": 0.86, "text": "ZERO-OVERLAP NORMALIZED RADIUS & BEZIER FLOWS", "color": "sage"},
            ],
        }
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
    parser = argparse.ArgumentParser()
    parser.add_argument("--url", default="http://127.0.0.1:8793")
    args = parser.parse_args()

    failures: list[str] = []
    ab("open", args.url)
    ab("set", "viewport", "1440", "900")
    time.sleep(0.6)

    # 1. Multi-beat 3B1B phase cancellation + zero-overlap bounds check
    for beat_idx, fname in [(0, "v11_beat0.png"), (1, "v11_beat1.png"), (2, "v11_beat2.png")]:
        now_ms = int(time.time() * 1000)
        state = {
            "sync": {
                "turn_id": 44,
                "chunk_idx": beat_idx,
                "total_chunks": 3,
                "chunk_text": CHUNKS[beat_idx],
                "all_chunks": CHUNKS,
                "started_at_ms": now_ms - 1400,
                "audio_duration_ms": 3600,
                "played_ms": 1400,
                "finalized": True,
                "sample_rate": 24000,
                "state": "speaking",
                "updated_at_ms": now_ms,
            },
            "user_heard": {"text": "Explain how acoustic phase cancellation works visually.", "ts_ms": now_ms - 4000},
            "scene": SCENE_3B1B,
        }
        eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(state)})")
        time.sleep(0.75)
        ab("screenshot", str(OUT_DIR / fname))
        tag = eval_js("({title: document.getElementById('phase-title').textContent, pill: document.getElementById('state-pill').textContent, dbg: window.__ENTITY_DEBUG__(), bounds: window.__ENTITY_EVAL__.bounds()})")
        print(f"Beat {beat_idx}: title={tag['title']!r} pill={tag['pill']!r} overlaps={len(tag['bounds']['overlaps'])}")
        if tag["dbg"]["beatIdx"] != beat_idx:
            failures.append(f"Beat {beat_idx}: expected beatIdx={beat_idx}, got {tag['dbg']['beatIdx']}")
        if tag["bounds"]["overlaps"]:
            failures.append(f"Beat {beat_idx}: overlapping bounds detected: {tag['bounds']['overlaps']}")

    # 2. Barge-in freeze check on Beat 1
    now_ms = int(time.time() * 1000)
    int_state = {
        "sync": {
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
        "scene": SCENE_3B1B,
    }
    eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(int_state)})")
    time.sleep(0.25)
    ab("screenshot", str(OUT_DIR / "v11_interrupted.png"))
    tag_int = eval_js("({pill: document.getElementById('state-pill').textContent, frozen: document.querySelector('.w.frozen')?.textContent || ''})")
    print("Interrupted:", tag_int)
    if tag_int["pill"] != "FROZEN" or not tag_int["frozen"]:
        failures.append(f"Expected FROZEN badge and .w.frozen word: {tag_int}")

    # 3. Normalized-radius node + flow + box + callout layout & zero-overlap check
    now_ms = int(time.time() * 1000)
    node_words = ["Smooth", "signal", "flow", "through", "every", "stage", "without", "any", "freeze", "or", "overlap."]
    word_timings = [[w, i * 250, (i + 1) * 250] for i, w in enumerate(node_words)]
    node_state = {
        "sync": {
            "turn_id": 45,
            "chunk_idx": 0,
            "total_chunks": 1,
            "chunk_text": " ".join(node_words),
            "all_chunks": [" ".join(node_words)],
            "word_timings": word_timings,
            "started_at_ms": now_ms - 100,
            "audio_duration_ms": 2800,
            "played_ms": 100,
            "finalized": True,
            "sample_rate": 24000,
            "state": "speaking",
            "updated_at_ms": now_ms,
        },
        "scene": SCENE_NODES,
    }
    eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(node_state)})")
    time.sleep(0.15)
    w_start = eval_js("window.__ENTITY_DEBUG__()")["wordIdx"]
    time.sleep(1.1)  # NO new SSE updates — must keep advancing smoothly past old 140ms stall!
    ab("screenshot", str(OUT_DIR / "v11_nodes.png"))
    after = eval_js("({dbg: window.__ENTITY_DEBUG__(), bounds: window.__ENTITY_EVAL__.bounds()})")
    w_end = after["dbg"]["wordIdx"]
    print(f"Nodes & Continuous Word Sync: wordIdx {w_start} -> {w_end}, overlaps={len(after['bounds']['overlaps'])}")
    if w_end <= w_start + 2:
        failures.append(f"Bouncing word stalled mid-utterance! wordIdx only moved {w_start} -> {w_end} over 1.1s")
    if after["bounds"]["overlaps"]:
        failures.append(f"Node scene overlapping bounds detected: {after['bounds']['overlaps']}")

    errs = ab("errors")
    ab("close")
    if errs:
        failures.append(f"Console/page errors: {errs}")
    if failures:
        print("FAILURES:", failures)
        return 1
    print("ALL v1.1 3B1B CANVAS & SYNC ASSERTIONS PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
