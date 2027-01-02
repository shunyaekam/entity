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

SCENE_PROC_ADMISSIONS = {
    "title": "ADMISSIONS SIGNAL FUNNEL",
    "mode": "code",
    "_emitted_at_ms": int(time.time() * 1000),
    "beats": [
        "RAW APPLICANT POOL",
        "RESEARCH FIT & COMMITTEE FILTER",
    ],
    "draw": """
V.field("grid", {color: "cyan", cols: 12, rows: 6, alpha: 0.28});
const focus = V.spring("focus", beat === 0 ? 0.35 : 0.92, 6.5);
const admitPct = beat === 0 ? 42 : 11.4;
const snrVal = beat === 0 ? 34 : 88;

// Upper and lower funnel boundary paths
const topWall = [[0.08, 0.22], [0.36, 0.26], [0.64, V.lerp(0.32, 0.41, focus)], [0.84, V.lerp(0.36, 0.44, focus)]];
const botWall = [[0.08, 0.78], [0.36, 0.74], [0.64, V.lerp(0.68, 0.59, focus)], [0.84, V.lerp(0.64, 0.56, focus)]];
V.path(topWall, {color: "cyan", width: 2.0, alpha: 0.75, p: V.ease(Math.min(1, p * 1.4)), beads: 2});
V.path(botWall, {color: "cyan", width: 2.0, alpha: 0.75, p: V.ease(Math.min(1, p * 1.4)), beads: 2});

// Central high-signal trajectory spline
V.path([[0.10, 0.50], [0.38, 0.50], [0.65, 0.50], [0.84, 0.50]], {
  color: "sage", width: 2.4, dash: [6, 5], arrow: "end", beads: 3, beadColor: "gold", alpha: 0.82
});

// Deterministic 60fps applicant swarm flowing through the funnel
V.swarm("applicants", 72, (pt, i, t) => {
  const u = (pt.seed + t * (0.14 + pt.seed2 * 0.08)) % 1;
  const x = 0.09 + u * 0.76;
  const isStrong = pt.seed2 > 0.72;
  const spread = isStrong
    ? V.lerp(0.20, 0.035, Math.pow(u, 1.3) * focus)
    : V.lerp(0.24, 0.14, u * 0.6);
  let y = 0.50 + Math.sin(pt.phase + u * 5.0) * spread;
  if (!isStrong && u > 0.52 && beat > 0) {
    y += (pt.seed > 0.5 ? 1 : -1) * (u - 0.52) * 0.42;
    pt.color = "coral";
    pt.alpha = Math.max(0.15, 0.75 - (u - 0.52) * 1.2);
    pt.r = 2.0;
  } else {
    pt.color = isStrong ? "sage" : "cyan";
    pt.alpha = isStrong ? 0.95 : 0.62;
    pt.r = isStrong ? 3.1 : 2.2;
  }
  pt.x = x;
  pt.y = V.clamp(y, 0.16, 0.84);
}, {trail: 7, size: 2.6});

// Stage gate instruments
V.box(0.42, 0.50, 0.13, 0.14, {color: "gold", label: "FIT GATE", metric: beat === 0 ? "OPEN" : "TOP 12%", p: 1});
V.ring(0.86, 0.50, 0.075, {color: "sage", metric: beat === 0 ? "42%" : "11.4%", label: "OFFER COHORT", p: 1});

// Live animated meters + collision-free labels
V.meter(0.27, 0.88, 0.30, admitPct, 100, {id: "admit", label: "Selectivity Pass Rate", unit: "%", color: beat === 0 ? "cyan" : "sage", target: 12});
V.meter(0.68, 0.88, 0.30, snrVal, 100, {id: "snr", label: "Research Signal Density", unit: "%", color: "gold", target: 80});
V.label(0.15, 0.11, "RAW POOL (N=1,200)", {color: "cyan", mono: true, dot: true});
V.label(0.50, 0.11, beat === 0 ? "BROAD SCREENING" : "MECHANISTIC RESEARCH FIT", {color: "gold", mono: true, dot: true});
V.pill(0.84, 0.11, beat === 0 ? "STAGE 1 · INTAKE" : "STAGE 2 · CONVERGED", {color: "sage"});
""",
}

SCENE_PROC_PHYSICS = {
    "title": "DOUBLE-SLIT INTERFERENCE",
    "mode": "code",
    "_emitted_at_ms": int(time.time() * 1000),
    "beats": [
        {
            "title": "COHERENT WAVEFRONT",
            "draw": """
V.field("grid", {color: "cyan", cols: 14, rows: 7, alpha: 0.25});
// Coherent planar wavefronts approaching barrier
for (let k = 0; k < 6; k++) {
  const x = 0.08 + ((k / 6 + t * 0.18) % 1) * 0.28;
  V.path([[x, 0.22], [x, 0.78]], {color: "cyan", width: 2.0, alpha: 0.7, smooth: false});
}
// Double-slit barrier plates
V.box(0.40, 0.26, 0.025, 0.24, {color: "white", alpha: 0.85});
V.box(0.40, 0.50, 0.025, 0.12, {color: "white", alpha: 0.85});
V.box(0.40, 0.74, 0.025, 0.24, {color: "white", alpha: 0.85});
// Cylindrical Huygens wavelets emerging from both slits
for (let w = 0; w < 5; w++) {
  const r = 0.04 + ((w / 5 + t * 0.22) % 1) * 0.34;
  const a = Math.max(0.08, 0.82 - r * 1.9);
  V.arc(0.41, 0.41, r, -Math.PI * 0.42, Math.PI * 0.42, {color: "cyan", width: 1.8, alpha: a});
  V.arc(0.41, 0.59, r, -Math.PI * 0.42, Math.PI * 0.42, {color: "violet", width: 1.8, alpha: a});
}
V.eq(0.50, 0.10, "Δr = d sin θ = mλ", {color: "gold", p: V.ease(Math.min(1, p * 1.5))});
V.label(0.22, 0.86, "PLANAR SOURCE λ", {color: "cyan", mono: true, dot: true});
V.label(0.66, 0.86, "SUPERPOSED HUYGENS WAVELETS", {color: "violet", mono: true, dot: true});
""",
        },
        {
            "title": "FRINGE INTENSITY & PHOTON SWARM",
            "draw": """
V.field((nx, ny, tt) => {
  const d1 = Math.hypot(nx + 0.2, ny - 0.18);
  const d2 = Math.hypot(nx + 0.2, ny + 0.18);
  return Math.cos((d1 - d2) * 14 - tt * 3.0) * 0.55;
}, {mode: "scalar", color: "cyan", negColor: "violet", cols: 26, rows: 14, alpha: 0.55});

// Barrier & detector screen
V.box(0.36, 0.26, 0.022, 0.24, {color: "white", alpha: 0.8});
V.box(0.36, 0.50, 0.022, 0.12, {color: "white", alpha: 0.8});
V.box(0.36, 0.74, 0.022, 0.24, {color: "white", alpha: 0.8});

// Photon swarm streaming from slits to cos^2 interference fringes
V.swarm("photons", 84, (pt, i, t) => {
  const u = (pt.seed + t * 0.34) % 1;
  const slitY = (i % 2 === 0) ? 0.41 : 0.59;
  const fringe = Math.round((pt.seed2 - 0.5) * 4);
  const targetY = 0.50 + fringe * 0.11 + (pt.seed - 0.5) * 0.022;
  pt.x = V.lerp(0.37, 0.76, u);
  pt.y = V.lerp(slitY, targetY, u);
  pt.color = fringe === 0 ? "gold" : "cyan";
  pt.r = fringe === 0 ? 3.0 : 2.3;
  pt.alpha = 0.3 + 0.7 * Math.sin(u * Math.PI);
}, {trail: 6});

// Live cos^2 intensity profile at detector screen
const prof = [];
for (let i = 0; i <= 64; i++) {
  const u = i / 64;
  const y = 0.18 + u * 0.64;
  const theta = (u - 0.5) * Math.PI * 4.2;
  const env = Math.exp(-Math.pow((u - 0.5) * 2.3, 2));
  const inten = Math.pow(Math.cos(theta), 2) * env;
  prof.push([0.77 + inten * 0.16, y]);
}
V.path(prof, {color: "gold", width: 2.6, beads: 2, p: V.ease(Math.min(1, p * 1.4))});
V.eq(0.50, 0.10, "I(θ) = I₀ cos²(π d sin θ / λ)", {color: "gold"});
V.meter(0.56, 0.89, 0.32, 96, 100, {id: "vis", label: "Fringe Visibility V", unit: "%", color: "sage"});
V.label(0.84, 0.16, "DETECTOR I(θ)", {color: "gold", mono: true, dot: true});
""",
        },
    ],
}

SCENE_SANDBOX_ERR = {
    "title": "SANDBOX GUARD CHECK",
    "mode": "code",
    "_emitted_at_ms": int(time.time() * 1000),
    "beats": ["BLOCKED ACCESS"],
    "draw": "const x = window.location.href; V.label(0.5, 0.5, x);",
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

    # 4. Procedural Non-Physics Multi-Beat Scene (Admissions Signal Funnel: paths + swarm + meters + labels)
    adm_chunks = [
        "Twelve hundred raw applications enter the funnel across every subfield and background.",
        "Research fit tightens the gate so only the top twelve percent converge into the offer cohort.",
    ]
    for beat_idx, fname in [(0, "v2_proc_adm_beat0.png"), (1, "v2_proc_adm_beat1.png")]:
        now_ms = int(time.time() * 1000)
        adm_state = {
            "sync": {
                "turn_id": 46,
                "chunk_idx": beat_idx,
                "total_chunks": 2,
                "chunk_text": adm_chunks[beat_idx],
                "all_chunks": adm_chunks,
                "started_at_ms": now_ms - 1200,
                "audio_duration_ms": 3400,
                "played_ms": 1200,
                "finalized": True,
                "sample_rate": 24000,
                "state": "speaking",
                "updated_at_ms": now_ms,
            },
            "user_heard": {"text": "Show how the PhD admissions funnel filters for research signal.", "ts_ms": now_ms - 3500},
            "scene": SCENE_PROC_ADMISSIONS,
        }
        eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(adm_state)})")
        time.sleep(0.65)
        ab("screenshot", str(OUT_DIR / fname))
        tag = eval_js("({dbg: window.__ENTITY_DEBUG__(), bounds: window.__ENTITY_EVAL__.bounds()})")
        print(f"Procedural Admissions Beat {beat_idx}: isProc={tag['dbg']['isProcedural']} swarms={tag['dbg']['swarmCount']} springs={tag['dbg']['springCount']} overlaps={len(tag['bounds']['overlaps'])}")
        if not tag["dbg"]["isProcedural"] or tag["dbg"]["drawError"]:
            failures.append(f"Procedural admissions beat {beat_idx} failed: {tag['dbg']}")
        if tag["bounds"]["overlaps"]:
            failures.append(f"Procedural admissions beat {beat_idx} overlaps: {tag['bounds']['overlaps']}")

    # 5. Procedural Physics Multi-Beat Scene (Double-Slit: per-beat draw + crossfade + scalar field + swarm)
    phy_chunks = [
        "Coherent planar waves strike both slits and radiate outward as overlapping Huygens wavelets.",
        "Where crests align photons pile up into bright cosine-squared fringes on the detector.",
    ]
    for beat_idx, fname in [(0, "v2_proc_phy_beat0.png"), (1, "v2_proc_phy_beat1.png")]:
        now_ms = int(time.time() * 1000)
        phy_state = {
            "sync": {
                "turn_id": 47,
                "chunk_idx": beat_idx,
                "total_chunks": 2,
                "chunk_text": phy_chunks[beat_idx],
                "all_chunks": phy_chunks,
                "started_at_ms": now_ms - 1200,
                "audio_duration_ms": 3400,
                "played_ms": 1200,
                "finalized": True,
                "sample_rate": 24000,
                "state": "speaking",
                "updated_at_ms": now_ms,
            },
            "user_heard": {"text": "Animate double-slit wave interference and photon fringes.", "ts_ms": now_ms - 3500},
            "scene": SCENE_PROC_PHYSICS,
        }
        eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(phy_state)})")
        time.sleep(0.65)
        ab("screenshot", str(OUT_DIR / fname))
        tag = eval_js("({dbg: window.__ENTITY_DEBUG__(), bounds: window.__ENTITY_EVAL__.bounds()})")
        print(f"Procedural Physics Beat {beat_idx}: isProc={tag['dbg']['isProcedural']} swarms={tag['dbg']['swarmCount']} overlaps={len(tag['bounds']['overlaps'])}")
        if not tag["dbg"]["isProcedural"] or tag["dbg"]["drawError"]:
            failures.append(f"Procedural physics beat {beat_idx} failed: {tag['dbg']}")
        if tag["bounds"]["overlaps"]:
            failures.append(f"Procedural physics beat {beat_idx} overlaps: {tag['bounds']['overlaps']}")

    # 6. Procedural FROZEN check: simTime MUST freeze on exact millisecond frame
    now_ms = int(time.time() * 1000)
    frz_state = {
        "sync": {
            "turn_id": 47,
            "chunk_idx": 1,
            "total_chunks": 2,
            "chunk_text": phy_chunks[1],
            "all_chunks": phy_chunks,
            "started_at_ms": now_ms - 1500,
            "audio_duration_ms": 3400,
            "played_ms": 1500,
            "finalized": True,
            "sample_rate": 24000,
            "state": "interrupted",
            "updated_at_ms": now_ms,
        },
        "scene": SCENE_PROC_PHYSICS,
    }
    eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(frz_state)})")
    time.sleep(0.1)
    t_frz_1 = eval_js("window.__ENTITY_DEBUG__()")["simTime"]
    time.sleep(0.35)
    t_frz_2 = eval_js("window.__ENTITY_DEBUG__()")["simTime"]
    print(f"Procedural FROZEN simTime: {t_frz_1:.4f} -> {t_frz_2:.4f}")
    if abs(t_frz_2 - t_frz_1) > 1e-6:
        failures.append(f"Procedural simTime did not freeze on FROZEN: {t_frz_1} -> {t_frz_2}")

    # 7. Sandbox guard check: shadowed `window` throws inside sandbox, caught gracefully with 0 page errors
    now_ms = int(time.time() * 1000)
    err_state = {
        "sync": {
            "turn_id": 48,
            "chunk_idx": 0,
            "total_chunks": 1,
            "chunk_text": "Testing sandbox fallback.",
            "all_chunks": ["Testing sandbox fallback."],
            "started_at_ms": now_ms - 500,
            "audio_duration_ms": 2000,
            "played_ms": 500,
            "finalized": True,
            "sample_rate": 24000,
            "state": "speaking",
            "updated_at_ms": now_ms,
        },
        "scene": SCENE_SANDBOX_ERR,
    }
    eval_js(f"window.__ENTITY_EVAL__.inject({json.dumps(err_state)})")
    time.sleep(0.2)
    err_dbg = eval_js("window.__ENTITY_DEBUG__()")
    print(f"Sandbox Guard: drawError={err_dbg['drawError']!r}")
    if not err_dbg.get("drawError"):
        failures.append("Expected sandboxed `window` access to be blocked and recorded in drawError")

    errs = ab("errors")
    ab("close")
    if errs:
        failures.append(f"Console/page errors: {errs}")
    if failures:
        print("FAILURES:", failures)
        return 1
    print("ALL v2.0 3B1B CANVAS, PROCEDURAL V-ENGINE & SYNC ASSERTIONS PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
