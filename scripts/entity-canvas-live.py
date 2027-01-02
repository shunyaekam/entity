#!/usr/bin/env python3
"""
Entity Live Visual Companion (v1.0 — First-Principles Single State Machine)

Pure read-only local HTTP/SSE server (default 127.0.0.1:8793):
- ONE speech/clock source of truth: ~/.entity/cos/tts_sync.json
- ONE visual scene source: ~/.entity/cos/canvas_scene.json
- ONE user speech ribbon source: `face: heard "..."` lines in ~/.entity/cos/cos.log
- ZERO SQLite polling, ZERO /status scraping, ZERO filler-ack overwrites, ZERO idle flicker.
"""
from __future__ import annotations

import argparse
import json
import os
import queue
import re
import subprocess
import threading
import time
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

BUILD_ID = str(int(time.time() * 1000))
HEARD_RE = re.compile(r'face:\s+heard\s+"(.*?)"')
FILLER_ACKS = frozenset({
    "one sec, pulling that up",
    "still working on that",
    "on it, checking now",
    "checking on that now",
    "one sec",
})


def _norm_ack(text: str) -> str:
    return re.sub(r"\s+", " ", (text or "").strip().lower()).rstrip(".!?… ")


def is_filler_ack(sync: dict[str, Any] | None) -> bool:
    if not isinstance(sync, dict):
        return False
    chunk = _norm_ack(str(sync.get("chunk_text") or ""))
    if chunk in FILLER_ACKS:
        return True
    chunks = sync.get("all_chunks")
    if isinstance(chunks, list) and chunks:
        return all(_norm_ack(str(c)) in FILLER_ACKS for c in chunks)
    return False


def _read_json(path: Path) -> dict[str, Any] | None:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


class StateHub:
    """Single deterministic read-only observer pushing SSE diffs ONLY on real changes."""

    def __init__(self, cos_dir: Path) -> None:
        self.cos_dir = cos_dir
        self.tts_path = cos_dir / "tts_sync.json"
        self.scene_path = cos_dir / "canvas_scene.json"
        self.partial_path = cos_dir / "user_partial.json"
        self.log_path = cos_dir / "cos.log"

        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._subs: set[queue.Queue[str]] = set()

        self._tts_sig: tuple[int, int] | None = None
        self._scene_sig: tuple[int, int] | None = None
        self._partial_sig: tuple[int, int] | None = None
        self._log_inode: int | None = None
        self._log_pos: int = 0

        self._sync: dict[str, Any] | None = None
        self._scene: dict[str, Any] | None = None
        self._scene_mtime_ms: int = 0
        self._user_partial: dict[str, Any] | None = None
        self._user_heard: dict[str, Any] | None = None
        self._active_turn_id: int | None = None
        self._last_json: str = ""

        self._seed_log_tail()
        self._poll_once(initial=True)

    def _seed_log_tail(self) -> None:
        try:
            st = self.log_path.stat()
            self._log_inode = st.st_ino
            size = st.st_size
            read_from = max(0, size - 16384)
            with self.log_path.open("rb") as f:
                f.seek(read_from)
                tail = f.read().decode("utf-8", errors="ignore")
                self._log_pos = f.tell()
            for line in reversed(tail.splitlines()):
                m = HEARD_RE.search(line)
                if m and m.group(1).strip():
                    self._user_heard = {
                        "text": m.group(1).strip(),
                        "ts_ms": int(st.st_mtime * 1000),
                    }
                    break
        except OSError:
            pass

    def _poll_log(self) -> bool:
        try:
            st = self.log_path.stat()
        except OSError:
            return False
        if self._log_inode != st.st_ino or st.st_size < self._log_pos:
            self._log_inode = st.st_ino
            self._log_pos = 0
        if st.st_size == self._log_pos:
            return False
        changed = False
        try:
            with self.log_path.open("rb") as f:
                f.seek(self._log_pos)
                raw = f.read().decode("utf-8", errors="ignore")
                self._log_pos = f.tell()
            for line in raw.splitlines():
                m = HEARD_RE.search(line)
                if m and m.group(1).strip():
                    self._user_heard = {
                        "text": m.group(1).strip(),
                        "ts_ms": int(time.time() * 1000),
                    }
                    changed = True
        except OSError:
            pass
        return changed

    def _poll_once(self, initial: bool = False) -> None:
        changed = False

        # 1. Watch canvas_scene.json
        try:
            st = self.scene_path.stat()
            sig = (st.st_mtime_ns, st.st_size)
            if sig != self._scene_sig:
                self._scene_sig = sig
                sc = _read_json(self.scene_path)
                if sc is not None:
                    self._scene = sc
                    self._scene_mtime_ms = int(sc.get("_emitted_at_ms") or (st.st_mtime * 1000))
                    changed = True
        except OSError:
            if self._scene is not None or self._scene_sig is not None:
                self._scene_sig = None
                self._scene = None
                self._scene_mtime_ms = 0
                changed = True

        # 2. Watch tts_sync.json (ONE source of truth for speech & clock)
        try:
            st = self.tts_path.stat()
            sig = (st.st_mtime_ns, st.st_size)
            if sig != self._tts_sig:
                self._tts_sig = sig
                sync = _read_json(self.tts_path)
                if sync is not None and not is_filler_ack(sync):
                    tid = sync.get("turn_id")
                    state = str(sync.get("state") or "idle").lower()
                    # Clear stale scene if a new non-ack spoken turn begins without a fresh scene
                    if (
                        tid is not None
                        and tid != self._active_turn_id
                        and state == "speaking"
                    ):
                        self._active_turn_id = tid
                        started = int(sync.get("started_at_ms") or 0)
                        if (
                            self._scene is not None
                            and started > 0
                            and self._scene_mtime_ms > 0
                            and (started - self._scene_mtime_ms) > 3500
                        ):
                            self._scene = None
                    elif tid is not None and self._active_turn_id is None:
                        self._active_turn_id = tid
                    self._sync = sync
                    changed = True
        except OSError:
            pass

        # 3. Watch user_partial.json for live streaming user speech
        try:
            st = self.partial_path.stat()
            sig = (st.st_mtime_ns, st.st_size)
            if sig != self._partial_sig:
                self._partial_sig = sig
                up = _read_json(self.partial_path)
                if up is not None:
                    self._user_partial = up
                    changed = True
        except OSError:
            if self._user_partial is not None or self._partial_sig is not None:
                self._partial_sig = None
                self._user_partial = None
                changed = True

        # 4. Watch cos.log ONLY for `face: heard "..."`
        if self._poll_log():
            changed = True

        if changed or initial:
            payload = self._serialize_snapshot()
            with self._lock:
                if payload == self._last_json:
                    return
                self._last_json = payload
                subs = list(self._subs)
            for q in subs:
                try:
                    q.put_nowait(payload)
                except queue.Full:
                    try:
                        q.get_nowait()
                        q.put_nowait(payload)
                    except queue.Empty:
                        pass

    def _serialize_snapshot(self) -> str:
        return json.dumps(
            {
                "build_id": BUILD_ID,
                "sync": self._sync,
                "scene": self._scene,
                "user_partial": self._user_partial,
                "user_heard": self._user_heard,
            },
            ensure_ascii=False,
            separators=(",", ":"),
        )

    def snapshot_json(self) -> str:
        with self._lock:
            return self._last_json

    def subscribe(self) -> queue.Queue[str]:
        q: queue.Queue[str] = queue.Queue(maxsize=32)
        with self._lock:
            self._subs.add(q)
            initial = self._last_json
        if initial:
            q.put_nowait(initial)
        return q

    def unsubscribe(self, q: queue.Queue[str]) -> None:
        with self._lock:
            self._subs.discard(q)

    def start(self) -> None:
        threading.Thread(target=self._loop, name="canvas-watch", daemon=True).start()

    def stop(self) -> None:
        self._stop.set()

    def _loop(self) -> None:
        while not self._stop.is_set():
            self._poll_once()
            self._stop.wait(0.035)


HTML_PAGE = r"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Entity · Live Visual Companion</title>
<style>
:root {
  --bg: #05070b;
  --ink: #e8f1fa;
  --muted: rgba(195, 214, 234, 0.42);
  --cyan: #58c4dd;
  --gold: #f0c451;
  --coral: #f06c64;
  --sage: #6bd490;
  --violet: #a78bfa;
}
* { box-sizing: border-box; margin: 0; padding: 0; }
html, body {
  width: 100vw; height: 100vh; overflow: hidden;
  background: var(--bg); color: var(--ink);
  font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", "Inter", system-ui, sans-serif;
  -webkit-font-smoothing: antialiased;
  user-select: none;
}
#stage { position: fixed; inset: 0; width: 100vw; height: 100vh; display: block; cursor: crosshair; }
#toast {
  position: fixed; top: 56px; right: 28px; z-index: 20; pointer-events: none;
  font-size: 11px; letter-spacing: 0.14em; text-transform: uppercase; font-weight: 600;
  padding: 6px 12px; border-radius: 999px;
  background: rgba(12, 18, 28, 0.9); border: 1px solid rgba(88, 196, 221, 0.45);
  color: var(--cyan); opacity: 0; transform: translateY(-4px);
  transition: opacity 160ms ease, transform 160ms ease;
}
#toast.show { opacity: 1; transform: translateY(0); }
#topbar {
  position: fixed; top: 0; left: 0; right: 0; height: 48px;
  display: flex; align-items: center; justify-content: space-between;
  padding: 0 28px; pointer-events: none; z-index: 10;
}
#phase {
  display: flex; align-items: center; gap: 12px;
  font-size: 11px; letter-spacing: 0.16em; text-transform: uppercase;
  color: rgba(205, 224, 244, 0.56); font-weight: 500;
}
#beats { display: flex; align-items: center; gap: 6px; }
.bdot {
  width: 6px; height: 6px; border-radius: 50%;
  background: rgba(180, 204, 228, 0.22); transition: transform 180ms ease, background 180ms ease;
}
.bdot.done { background: rgba(88, 196, 221, 0.55); }
.bdot.active { background: var(--cyan); transform: scale(1.45); box-shadow: 0 0 10px rgba(88,196,221,0.7); }
#state-pill {
  font-size: 10px; letter-spacing: 0.18em; text-transform: uppercase; font-weight: 600;
  padding: 5px 11px; border-radius: 999px;
  border: 1px solid rgba(180, 204, 228, 0.16);
  background: rgba(10, 15, 24, 0.72); color: rgba(205, 224, 244, 0.55);
}
#state-pill[data-state="SPEAKING"] { color: var(--cyan); border-color: rgba(88,196,221,0.45); }
#state-pill[data-state="LISTENING"] { color: var(--sage); border-color: rgba(107,212,144,0.45); }
#state-pill[data-state="FROZEN"] { color: var(--coral); border-color: rgba(240,108,100,0.55); background: rgba(42,14,16,0.72); }
#hud {
  position: fixed; left: 0; right: 0; bottom: 0;
  height: auto; min-height: 120px;
  display: flex; flex-direction: column; align-items: center; justify-content: flex-end;
  padding: 20px 48px 34px; pointer-events: none; z-index: 10;
  background: linear-gradient(to top, rgba(5,7,11,0.96) 62%, rgba(5,7,11,0));
}
#you-ribbon {
  min-height: 22px; line-height: 22px; max-width: min(980px, 88vw);
  font-size: 12px; letter-spacing: 0.03em; color: rgba(185, 206, 228, 0.54);
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  margin-bottom: 10px; opacity: 0; transition: opacity 220ms ease;
}
#you-ribbon.visible { opacity: 1; }
#you-ribbon b { color: var(--sage); font-weight: 600; letter-spacing: 0.12em; margin-right: 8px; font-size: 10px; }
#you-ribbon.live b::after {
  content: ""; display: inline-block; width: 6px; height: 6px; border-radius: 50%;
  background: var(--sage); margin-left: 6px; vertical-align: middle;
  box-shadow: 0 0 8px var(--sage); animation: pulseDot 0.9s ease-in-out infinite;
}
#you-ribbon.live #you-text { color: rgba(225, 242, 234, 0.88); }
@keyframes pulseDot { 0%, 100% { opacity: 1; transform: scale(1); } 50% { opacity: 0.35; transform: scale(0.8); } }
#caption {
  min-height: 36px; max-width: min(1080px, 88vw);
  display: flex; flex-wrap: wrap; align-items: baseline; justify-content: center;
  gap: 4px 7px; text-align: center; padding-bottom: 4px;
  font-size: clamp(18px, 1.45vw, 22px); line-height: 1.48; font-weight: 450;
}
.w { color: rgba(195, 214, 234, 0.30); transition: color 70ms linear, text-shadow 70ms linear; }
.w.spoken { color: rgba(232, 241, 250, 0.84); }
.w.active {
  color: #ffffff; font-weight: 600;
  text-shadow: 0 0 18px rgba(88, 196, 221, 0.85), 0 0 4px rgba(88, 196, 221, 0.9);
  border-bottom: 2px solid var(--cyan); padding-bottom: 1px;
}
.w.frozen {
  color: #ffffff; font-weight: 600;
  text-shadow: 0 0 18px rgba(240, 108, 100, 0.9);
  border-bottom: 2px solid var(--coral); padding-bottom: 1px;
}
</style>
</head>
<body>
<canvas id="stage"></canvas>
<div id="toast"></div>
<div id="topbar">
  <div id="phase"><span id="phase-title">ENTITY · LIVE CANVAS</span><div id="beats"></div></div>
  <div id="state-pill" data-state="IDLE">IDLE</div>
</div>
<div id="hud">
  <div id="you-ribbon"><b>YOU</b><span id="you-text"></span></div>
  <div id="caption"></div>
</div>
<script>
(() => {
  const PALETTE = {
    bg: '#05070b', ink: '#e8f1fa',
    cyan: '#58c4dd', gold: '#f0c451', coral: '#f06c64', sage: '#6bd490', violet: '#a78bfa',
    dim: 'rgba(180,204,228,0.45)', white: '#e8f1fa'
  };
  const FILLER_ACKS = new Set([
    'one sec, pulling that up', 'still working on that',
    'on it, checking now', 'checking on that now', 'one sec'
  ]);
  const normAck = s => String(s || '').trim().toLowerCase().replace(/\s+/g, ' ').replace(/[.!?… ]+$/, '');
  const isFiller = sync => {
    if (!sync || typeof sync !== 'object') return false;
    if (FILLER_ACKS.has(normAck(sync.chunk_text))) return true;
    if (Array.isArray(sync.all_chunks) && sync.all_chunks.length) {
      return sync.all_chunks.every(c => FILLER_ACKS.has(normAck(c)));
    }
    return false;
  };
  const col = c => PALETTE[String(c || '').toLowerCase()] || (c && c.startsWith('#') ? c : PALETTE.cyan);
  const DEFAULT_SYNC_LEAD_MS = 75;
  let syncLeadMs = (() => {
    try {
      const raw = localStorage.getItem('entity_sync_lead_ms');
      if (raw !== null && raw !== '') {
        const saved = Number(raw);
        if (Number.isFinite(saved)) return Math.max(-200, Math.min(300, saved));
      }
    } catch (_) {}
    return DEFAULT_SYNC_LEAD_MS;
  })();

  // Implicit critically-damped harmonic spring (unconditionally stable, zero overshoot)
  function stepSpring(st, target, dt, omega = 9.5) {
    if (typeof target !== 'number' || !Number.isFinite(target)) return;
    if (typeof st.v !== 'number' || !Number.isFinite(st.v)) { st.v = target; st.vel = 0; return; }
    if (dt <= 0) return;
    const f = 1 + 2 * dt * omega;
    const oo = omega * omega;
    const hoo = dt * oo;
    const hhoo = dt * hoo;
    const detInv = 1 / (f + hhoo);
    const nx = (f * st.v + dt * st.vel + hhoo * target) * detInv;
    const nv = (st.vel + hoo * (target - st.v)) * detInv;
    st.v = nx; st.vel = nv;
  }

  // --- ONE Deterministic State Machine ---
  const SM = {
    state: 'IDLE',           // IDLE | LISTENING | SPEAKING | FROZEN
    buildId: null,
    turnId: null,
    chunkIdx: 0,
    chunkText: '',
    words: [],
    wordEnds: [],            // fallback normalized cumulative char weights [0..1]
    wordTimings: null,       // acoustic [[word, start_ms, end_ms], ...] from entity-face
    wordIdx: -1,
    anchorPlayedMs: 0,
    anchorDurationMs: 1,
    anchorPerfMs: 0,
    lastSyncSig: '',
    scene: null,
    sceneSig: '',
    beatIdx: 0,
    userText: '',
    userTsMs: 0,
    simTime: 0,
    beatStartSim: 0,
    speechProgress: 0,
    drawFn: null,
    drawState: {},
    drawErrLogged: false,
    manualFreeze: false,
    domWrites: 0,
  };

  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const elToast = document.getElementById('toast');
  const elTitle = document.getElementById('phase-title');
  const elBeats = document.getElementById('beats');
  const elPill = document.getElementById('state-pill');
  const elHud = document.getElementById('hud');
  const elYou = document.getElementById('you-ribbon');
  const elYouText = document.getElementById('you-text');
  const elCap = document.getElementById('caption');

  let W = 0, H = 0, DPR = 1, toastTimer = null;
  const morphCache = new Map();
  const INTERACT = { hoverX: null, hoverY: null, down: false, dragging: false, dragStartX: 0, dragStartPhase: 0, phaseOffset: 0, lastPlot: null, lastCurves: [] };

  function showToast(msg) {
    elToast.textContent = msg;
    elToast.classList.add('show');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => elToast.classList.remove('show'), 1500);
  }

  function resize() {
    DPR = Math.min(2, window.devicePixelRatio || 1);
    W = window.innerWidth; H = window.innerHeight;
    canvas.width = Math.round(W * DPR); canvas.height = Math.round(H * DPR);
    ctx.setTransform(DPR, 0, 0, DPR, 0, 0);
  }
  window.addEventListener('resize', resize);
  resize();

  function setStateBadge(next) {
    if (SM.state === next) return;
    SM.state = next;
    elPill.dataset.state = next;
    elPill.textContent = next;
    SM.domWrites++;
  }

  function rebuildCaptionDOM(text) {
    SM.chunkText = text;
    SM.words = text ? text.trim().split(/\s+/).filter(Boolean) : [];
    const weights = SM.words.map(w => Math.max(2, w.replace(/[^a-z0-9]/gi, '').length + 1.2));
    const total = weights.reduce((a, b) => a + b, 0) || 1;
    let acc = 0;
    SM.wordEnds = weights.map(w => { acc += w; return acc / total; });
    elCap.innerHTML = '';
    for (let i = 0; i < SM.words.length; i++) {
      const sp = document.createElement('span');
      sp.className = 'w';
      sp.textContent = SM.words[i];
      elCap.appendChild(sp);
    }
    SM.domWrites++;
  }

  function paintWordHighlight(idx, frozen) {
    const nodes = elCap.children;
    for (let i = 0; i < nodes.length; i++) {
      let cls = 'w';
      if (idx >= 0) {
        if (i < idx) cls = 'w spoken';
        else if (i === idx) cls = frozen ? 'w frozen' : 'w active';
      }
      if (nodes[i].className !== cls) {
        nodes[i].className = cls;
        SM.domWrites++;
      }
    }
  }

  function computeWordIdx(playedMs, durMs) {
    if (!SM.words.length) return -1;
    const wt = SM.wordTimings;
    if (Array.isArray(wt) && wt.length === SM.words.length) {
      if (playedMs < wt[0][1]) return 0;
      for (let i = 0; i < wt.length; i++) {
        const s = Number(wt[i][1]), e = Number(wt[i][2]);
        if (playedMs >= s && playedMs < e) return i;
        if (i + 1 < wt.length && playedMs >= e && playedMs < Number(wt[i + 1][1])) return i;
      }
      return wt.length - 1;
    }
    const frac = Math.max(0, Math.min(1, playedMs / Math.max(1, durMs)));
    for (let i = 0; i < SM.wordEnds.length; i++) {
      if (frac <= SM.wordEnds[i]) return i;
    }
    return SM.words.length - 1;
  }

  function updateBeatDots() {
    const beats = (SM.scene && Array.isArray(SM.scene.beats)) ? SM.scene.beats : [];
    const n = beats.length;
    const baseTitle = (SM.scene && SM.scene.title) ? String(SM.scene.title) : 'ENTITY · LIVE CANVAS';
    const curBeat = beats[SM.beatIdx];
    const beatSub = typeof curBeat === 'string' ? curBeat : (curBeat && curBeat.title ? String(curBeat.title) : '');
    const title = beatSub ? `${baseTitle}  ·  ${beatSub}` : baseTitle;
    if (elTitle.textContent !== title) { elTitle.textContent = title; SM.domWrites++; }
    if (elBeats.children.length !== n) {
      elBeats.innerHTML = '';
      for (let i = 0; i < n; i++) {
        const d = document.createElement('span');
        d.className = 'bdot';
        elBeats.appendChild(d);
      }
      SM.domWrites++;
    }
    for (let i = 0; i < n; i++) {
      const cls = i < SM.beatIdx ? 'bdot done' : (i === SM.beatIdx ? 'bdot active' : 'bdot');
      if (elBeats.children[i].className !== cls) { elBeats.children[i].className = cls; SM.domWrites++; }
    }
  }

  function compileSceneDraw(sc) {
    SM.drawFn = null;
    SM.drawState = {};
    SM.drawErrLogged = false;
    SM.beatStartSim = SM.simTime;
    if (!sc || typeof sc.draw !== 'string' || !sc.draw.trim()) return;
    try {
      SM.drawFn = new Function(
        'ctx', 'w', 'h', 't', 'beat', 'beatProgress', 'speechProgress', 'mouse', 'palette', 'state',
        sc.draw
      );
    } catch (err) {
      console.error('[entity-canvas] scene.draw compile error:', err);
      SM.drawFn = null;
    }
  }

  function applySnapshot(msg) {
    if (!msg || typeof msg !== 'object') return;
    if (msg.build_id) {
      if (SM.buildId && SM.buildId !== msg.build_id) { window.location.reload(); return; }
      SM.buildId = msg.build_id;
    }

    // 1. Live streaming user speech (user_partial.json) + final heard ribbon
    const up = msg.user_partial;
    const upSpeaking = Boolean(up && up.speaking);
    if (upSpeaking) {
      const pt = String(up.text || '').trim();
      const disp = pt || 'listening…';
      if (elYouText.textContent !== disp || !elYou.classList.contains('live')) {
        elYouText.textContent = disp;
        elYou.classList.add('visible', 'live');
        SM.userText = pt;
        SM.domWrites++;
      }
      if (SM.state === 'IDLE') setStateBadge('LISTENING');
    } else {
      if (elYou.classList.contains('live')) {
        elYou.classList.remove('live');
        SM.domWrites++;
      }
      const finalTxt = (up && typeof up.text === 'string' && up.text.trim())
        ? up.text.trim()
        : (msg.user_heard && msg.user_heard.text ? String(msg.user_heard.text) : '');
      const finalTs = Number((up && up.updated_at_ms) || (msg.user_heard && msg.user_heard.ts_ms) || 0);
      if (finalTxt && (finalTxt !== SM.userText || finalTs !== SM.userTsMs)) {
        const isFresh = SM.userTsMs > 0 && finalTs > SM.userTsMs;
        SM.userText = finalTxt; SM.userTsMs = finalTs;
        elYouText.textContent = finalTxt;
        elYou.classList.add('visible');
        SM.domWrites++;
        if (isFresh && SM.state === 'IDLE') setStateBadge('LISTENING');
      }
    }

    // 2. Scene update
    const scSig = msg.scene ? JSON.stringify(msg.scene) : '';
    if (scSig !== SM.sceneSig) {
      SM.sceneSig = scSig;
      SM.scene = msg.scene || null;
      morphCache.clear();
      INTERACT.phaseOffset = 0;
      if (!SM.scene) SM.beatIdx = 0;
      compileSceneDraw(SM.scene);
      updateBeatDots();
    }

    // 3. Speech / Audio Clock (ONE source of truth, hard filler ack guard)
    const sync = msg.sync;
    if (!sync || isFiller(sync)) return;

    const wtLen = Array.isArray(sync.word_timings) ? sync.word_timings.length : 0;
    const sig = `${sync.turn_id}|${sync.chunk_idx}|${sync.played_ms}|${sync.audio_duration_ms}|${sync.state}|${sync.chunk_text}|${wtLen}`;
    if (sig === SM.lastSyncSig) return;
    SM.lastSyncSig = sig;

    const prevState = SM.state;
    const rawState = String(sync.state || 'idle').toLowerCase();
    const tid = sync.turn_id ?? 0;
    const cidx = Number(sync.chunk_idx ?? 0);
    const ctext = String(sync.chunk_text || '');
    const playedMs = Math.max(0, Number(sync.played_ms ?? 0));
    const durMs = Math.max(1, Number(sync.audio_duration_ms ?? 1));
    const sameChunk = (tid === SM.turnId && cidx === SM.chunkIdx && ctext === SM.chunkText);
    const enteringSpeaking = (rawState === 'speaking' && prevState !== 'SPEAKING');
    const clockRestarted = (rawState === 'speaking' && playedMs + 250 < SM.anchorPlayedMs);

    if (!sameChunk || enteringSpeaking || clockRestarted) {
      SM.turnId = tid;
      SM.chunkIdx = cidx;
      SM.wordIdx = -1;
      SM.wordTimings = Array.isArray(sync.word_timings) ? sync.word_timings : null;
      SM.anchorPlayedMs = playedMs;
      SM.anchorDurationMs = durMs;
      SM.anchorPerfMs = performance.now();
      if (!sameChunk) rebuildCaptionDOM(ctext);
    } else {
      if (Array.isArray(sync.word_timings) && sync.word_timings.length) {
        SM.wordTimings = sync.word_timings;
      }
      // Strictly monotonic clock anchor within the same chunk
      if (playedMs >= SM.anchorPlayedMs) {
        SM.anchorPlayedMs = playedMs;
        SM.anchorDurationMs = durMs;
        SM.anchorPerfMs = performance.now();
      }
    }

    if (SM.scene && Array.isArray(SM.scene.beats) && SM.scene.beats.length) {
      const nextBeat = Math.max(0, Math.min(SM.scene.beats.length - 1, cidx));
      if (nextBeat !== SM.beatIdx) { SM.beatIdx = nextBeat; SM.beatStartSim = SM.simTime; updateBeatDots(); }
    }

    if (rawState === 'interrupted') {
      SM.manualFreeze = false;
      setStateBadge('FROZEN');
      const idx = Math.max(SM.wordIdx, computeWordIdx(SM.anchorPlayedMs, SM.anchorDurationMs));
      SM.wordIdx = idx;
      paintWordHighlight(idx, true);
    } else if (rawState === 'speaking') {
      SM.manualFreeze = false;
      setStateBadge('SPEAKING');
      const leadMs = Math.min(SM.anchorDurationMs, Math.max(0, SM.anchorPlayedMs + syncLeadMs));
      const idx = Math.max(SM.wordIdx, computeWordIdx(leadMs, SM.anchorDurationMs));
      SM.wordIdx = idx;
      paintWordHighlight(idx, false);
    } else {
      if (!SM.manualFreeze) {
        setStateBadge('IDLE');
        const idx = SM.words.length ? SM.words.length - 1 : -1;
        SM.wordIdx = idx;
        paintWordHighlight(idx, false);
      }
    }
  }

  // Keyboard Space = instant freeze/unfreeze; -/, and =/+/. nudge SYNC_LEAD_MS by ±15ms
  window.addEventListener('keydown', e => {
    if (e.code === 'Space') {
      e.preventDefault();
      if (SM.state === 'FROZEN') {
        SM.manualFreeze = false;
        setStateBadge('IDLE');
        paintWordHighlight(SM.wordIdx, false);
      } else {
        SM.manualFreeze = true;
        setStateBadge('FROZEN');
        paintWordHighlight(SM.wordIdx, true);
      }
    } else if (e.key === '-' || e.key === ',' || e.code === 'Minus') {
      syncLeadMs = Math.max(-200, syncLeadMs - 15);
      try { localStorage.setItem('entity_sync_lead_ms', String(syncLeadMs)); } catch (_) {}
      showToast(`SYNC LEAD ${syncLeadMs >= 0 ? '+' : ''}${syncLeadMs}MS`);
    } else if (e.key === '=' || e.key === '+' || e.key === '.' || e.code === 'Equal') {
      syncLeadMs = Math.min(300, syncLeadMs + 15);
      try { localStorage.setItem('entity_sync_lead_ms', String(syncLeadMs)); } catch (_) {}
      showToast(`SYNC LEAD ${syncLeadMs >= 0 ? '+' : ''}${syncLeadMs}MS`);
    }
  });

  // Interactive cursor inspection & horizontal phase drag on native math scenes
  canvas.addEventListener('pointermove', e => {
    const r = canvas.getBoundingClientRect();
    INTERACT.hoverX = e.clientX - r.left;
    INTERACT.hoverY = e.clientY - r.top;
    if (INTERACT.dragging && INTERACT.lastPlot) {
      const dx = (INTERACT.hoverX - INTERACT.dragStartX) / Math.max(120, INTERACT.lastPlot.w);
      INTERACT.phaseOffset = Math.max(-2.5, Math.min(2.5, INTERACT.dragStartPhase + dx * 3.0));
    }
  });
  canvas.addEventListener('pointerdown', e => {
    INTERACT.down = true;
    if (!INTERACT.lastPlot) return;
    const r = canvas.getBoundingClientRect();
    const x = e.clientX - r.left, y = e.clientY - r.top;
    const p = INTERACT.lastPlot;
    if (x >= p.left && x <= p.right && y >= p.top && y <= p.bot) {
      INTERACT.dragging = true;
      INTERACT.dragStartX = x;
      INTERACT.dragStartPhase = INTERACT.phaseOffset;
    }
  });
  window.addEventListener('pointerup', () => { INTERACT.down = false; INTERACT.dragging = false; });
  canvas.addEventListener('pointerleave', () => { INTERACT.hoverX = null; INTERACT.hoverY = null; INTERACT.down = false; INTERACT.dragging = false; });
  canvas.addEventListener('dblclick', () => {
    if (INTERACT.phaseOffset !== 0) { INTERACT.phaseOffset = 0; showToast('PHASE RESET'); }
  });

  // --- 3B1B Canvas Renderer ---
  function stageBox() {
    const left = Math.max(44, W * 0.06);
    const right = W - Math.max(44, W * 0.06);
    const top = 64;
    const hudH = elHud ? Math.ceil(elHud.getBoundingClientRect().height) : 140;
    const bot = Math.max(top + 180, H - Math.max(146, hudH + 18));
    return { left, right, top, bot, w: Math.max(200, right - left), h: Math.max(160, bot - top) };
  }

  function compileOps() {
    if (!SM.scene) return [];
    const beats = Array.isArray(SM.scene.beats) ? SM.scene.beats : [{ ops: SM.scene.ops || [] }];
    const upto = Math.min(beats.length - 1, Math.max(0, SM.beatIdx));
    const byId = new Map();
    const list = [];
    for (let b = 0; b <= upto; b++) {
      const ops = Array.isArray(beats[b] && beats[b].ops) ? beats[b].ops : [];
      for (let i = 0; i < ops.length; i++) {
        const op = ops[i];
        if (!op || typeof op !== 'object') continue;
        if (op.id) {
          if (byId.has(op.id)) {
            const idx = byId.get(op.id);
            list[idx] = Object.assign({}, list[idx], op);
          } else {
            byId.set(op.id, list.length);
            list.push(Object.assign({}, op));
          }
        } else {
          list.push(Object.assign({}, op, { _key: `${b}:${i}:${op.op}` }));
        }
      }
    }
    return list;
  }

  function morphOp(p, dt) {
    const key = p.id || p._key || `${p.op}:${p.label || p.text || p.fn || ''}`;
    let st = morphCache.get(key);
    const fields = ['x','y','x1','y1','x2','y2','r','amp','freq','phase'];
    if (!st) {
      st = { prog: { v: 0, vel: 0 } };
      for (const f of fields) st[f] = { v: p[f], vel: 0 };
      morphCache.set(key, st);
    }
    const stepDt = dt > 0 ? dt : 0;
    stepSpring(st.prog, 1, stepDt, 6.4);
    for (const f of fields) {
      if (typeof p[f] === 'number') stepSpring(st[f], p[f], stepDt, 9.5);
    }
    const out = Object.assign({}, p, { _prog: Math.max(0, Math.min(1, st.prog.v)) });
    for (const f of fields) if (typeof st[f].v === 'number') out[f] = st[f].v;
    return out;
  }

  function evalFn(fn, u, amp, freq, phase, t) {
    const a = Number(amp ?? 0.8), f = Number(freq ?? 1.5), ph = Number(phase ?? 0);
    switch (String(fn || 'sin').toLowerCase()) {
      case 'cos': return a * Math.cos(u * Math.PI * f - t * 1.8 + ph);
      case 'gaussian': return a * Math.exp(-Math.pow((u - ph * 0.45) * f * 1.55, 2)) * 1.55 - 0.55;
      case 'parabola': return a * (u * u * 1.4 - 0.65);
      case 'exp': return a * (Math.exp((u - 0.15) * f) * 0.42 - 0.52);
      case 'damped': return a * Math.exp(-Math.abs(u) * 2.1) * Math.cos(u * Math.PI * f * 2.2 - t * 2.6 + ph);
      case 'wave': return a * Math.sin(u * Math.PI * f * 2.0 - t * 3.0 + ph) * Math.cos(u * Math.PI * 0.48);
      default: return a * Math.sin(u * Math.PI * f - t * 2.0 + ph);
    }
  }

  function drawArrowHead(x, y, ang, size, color) {
    ctx.save();
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(x - size * Math.cos(ang - 0.42), y - size * Math.sin(ang - 0.42));
    ctx.lineTo(x - size * Math.cos(ang + 0.42), y - size * Math.sin(ang + 0.42));
    ctx.closePath();
    ctx.fill();
    ctx.restore();
  }

  function drawIdlePresence(box) {
    const cx = box.left + box.w * 0.5, cy = box.top + box.h * 0.5;
    const baseR = Math.min(box.w, box.h) * 0.14;
    const pulse = SM.state === 'SPEAKING' ? 1 + Math.sin(SM.simTime * 5.2) * 0.08
                : (SM.state === 'LISTENING' ? 1 + Math.sin(SM.simTime * 3.2) * 0.05 : 1);
    const r = baseR * pulse;
    const accent = SM.state === 'FROZEN' ? PALETTE.coral : (SM.state === 'LISTENING' ? PALETTE.sage : PALETTE.cyan);

    const g = ctx.createRadialGradient(cx, cy, r * 0.2, cx, cy, r * 2.2);
    g.addColorStop(0, accent + '26');
    g.addColorStop(1, 'rgba(5,7,11,0)');
    ctx.fillStyle = g;
    ctx.beginPath(); ctx.arc(cx, cy, r * 2.2, 0, Math.PI * 2); ctx.fill();

    ctx.strokeStyle = accent;
    ctx.globalAlpha = SM.state === 'IDLE' ? 0.42 : 0.85;
    ctx.lineWidth = 1.6;
    ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.stroke();

    ctx.globalAlpha = 0.20;
    ctx.lineWidth = 1;
    ctx.beginPath(); ctx.arc(cx, cy, r * 1.42, 0, Math.PI * 2); ctx.stroke();
    ctx.globalAlpha = 1;
  }

  function drawGravityLens(p, box, sx, sy) {
    const cx = sx(p.x ?? 0.56);
    const cy = sy(p.y ?? 0.50);
    const rs = Math.max(26, Math.min(82, Number(p.r ?? 46)));
    const rPhoton = rs * 1.5;
    const pr = p._prog;
    const accent = col(p.color || 'gold');
    const rayCount = Math.max(5, Math.min(15, Number(p.rays ?? 9)));
    const leftX = box.left + box.w * 0.04;
    const rightX = box.right - box.w * 0.04;
    const spanX = Math.max(200, rightX - leftX);

    ctx.save();
    // 1. Subtle curved spacetime grid warped around event horizon
    ctx.strokeStyle = 'rgba(88, 196, 221, 0.075)';
    ctx.lineWidth = 1;
    ctx.globalAlpha = pr;
    const gxN = 16, gyN = 9;
    const warpPt = (px, py) => {
      const dx = px - cx, dy = py - cy;
      const d = Math.hypot(dx, dy);
      if (d < 1) return [px, py];
      const pull = (rs * rs * 0.72) / (d + rs * 0.65);
      return [px - (dx / d) * pull, py - (dy / d) * pull];
    };
    for (let i = 0; i <= gxN; i++) {
      const x0 = box.left + (i / gxN) * box.w;
      ctx.beginPath();
      for (let j = 0; j <= 36; j++) {
        const y0 = box.top + (j / 36) * box.h;
        const [wx, wy] = warpPt(x0, y0);
        j === 0 ? ctx.moveTo(wx, wy) : ctx.lineTo(wx, wy);
      }
      ctx.stroke();
    }
    for (let j = 0; j <= gyN; j++) {
      const y0 = box.top + (j / gyN) * box.h;
      ctx.beginPath();
      for (let i = 0; i <= 48; i++) {
        const x0 = box.left + (i / 48) * box.w;
        const [wx, wy] = warpPt(x0, y0);
        i === 0 ? ctx.moveTo(wx, wy) : ctx.lineTo(wx, wy);
      }
      ctx.stroke();
    }

    // 2. Optional localized conformal stretch bubble (leaves null cones / light invariant!)
    let bub = null;
    if (p.bubble) {
      const bCfg = typeof p.bubble === 'object' ? p.bubble : {};
      bub = {
        x: sx(bCfg.x ?? 0.27),
        y: sy(bCfg.y ?? 0.50),
        r: Math.max(42, Math.min(130, Number(bCfg.r ?? 88))) * pr,
        color: col(bCfg.color || 'violet'),
      };
      const bg = ctx.createRadialGradient(bub.x, bub.y, bub.r * 0.1, bub.x, bub.y, bub.r);
      bg.addColorStop(0, bub.color + '28');
      bg.addColorStop(0.75, bub.color + '10');
      bg.addColorStop(1, 'rgba(5,7,11,0)');
      ctx.fillStyle = bg;
      ctx.beginPath(); ctx.arc(bub.x, bub.y, bub.r, 0, Math.PI * 2); ctx.fill();

      ctx.strokeStyle = bub.color + 'aa';
      ctx.lineWidth = 1.4;
      ctx.setLineDash([5, 5]);
      ctx.beginPath(); ctx.arc(bub.x, bub.y, bub.r, 0, Math.PI * 2); ctx.stroke();
      ctx.setLineDash([]);

      ctx.font = '600 10px ui-monospace, SFMono-Regular, monospace';
      ctx.fillStyle = bub.color;
      ctx.textAlign = 'center';
      ctx.fillText('CONFORMAL STRETCH Ω(x) > 1', bub.x, bub.y - bub.r - 10);
      ctx.fillStyle = 'rgba(180,210,235,0.68)';
      ctx.fillText('NULL RAYS: INVARIANT', bub.x, bub.y + bub.r + 16);
    }

    // 3. Curved null geodesics (light rays) + 60fps photon wavefront sparks
    const halfSpread = Math.min(box.h * 0.42, rs * 4.4);
    for (let k = 0; k < rayCount; k++) {
      const frac = rayCount === 1 ? 0 : (k / (rayCount - 1)) * 2 - 1;
      const b0 = frac * halfSpread;
      const absB = Math.abs(b0);
      const captured = absB < rPhoton * 0.88;
      const pts = [];
      let rx = leftX, ry = cy + b0;
      let vx = 1.0, vy = 0.0;
      const stepPx = 5.5;
      const maxSteps = Math.floor((spanX / stepPx) * 1.18 * pr);
      for (let s = 0; s <= maxSteps; s++) {
        pts.push([rx, ry]);
        const dx = cx - rx, dy = cy - ry;
        const r2 = dx * dx + dy * dy;
        const d = Math.sqrt(r2);
        if (d < rs * 1.03) break;
        if (rx > rightX + 12 || ry < box.top - 10 || ry > box.bot + 10) break;
        // Effective GR light-bending acceleration a ~ 1.5 * rs / r^2 perpendicular-dominant
        const force = (rs * rs * 1.55) / Math.max(rs * rs * 0.55, r2);
        vx += (dx / d) * force * (stepPx / rs) * 0.24;
        vy += (dy / d) * force * (stepPx / rs) * 0.36;
        const sp = Math.hypot(vx, vy) || 1;
        vx /= sp; vy /= sp;
        rx += vx * stepPx;
        ry += vy * stepPx;
      }
      if (pts.length < 2) continue;
      const rayCol = captured ? PALETTE.coral : PALETTE.cyan;
      ctx.beginPath();
      pts.forEach(([px, py], i) => i === 0 ? ctx.moveTo(px, py) : ctx.lineTo(px, py));
      ctx.strokeStyle = rayCol;
      ctx.globalAlpha = (captured ? 0.52 : 0.72) * pr;
      ctx.lineWidth = captured ? 1.5 : 1.9;
      ctx.shadowColor = rayCol;
      ctx.shadowBlur = 8;
      ctx.stroke();
      ctx.shadowBlur = 0;

      // Animated photon pulse traveling along the geodesic at 60fps
      if (pts.length > 8) {
        const u = ((SM.simTime * 0.38 + k * 0.13) % 1);
        const idx = Math.min(pts.length - 1, Math.floor(u * (pts.length - 1)));
        const [px, py] = pts[idx];
        ctx.globalAlpha = 0.95 * pr;
        ctx.fillStyle = '#ffffff';
        ctx.shadowColor = rayCol; ctx.shadowBlur = 12;
        ctx.beginPath(); ctx.arc(px, py, 2.8, 0, Math.PI * 2); ctx.fill();
        ctx.shadowBlur = 0;
      }
    }

    // 4. Optional massive timelike particle deflected by conformal stretch bubble + mass
    if (p.particle || bub) {
      const pPts = [];
      let px = leftX, py = (bub ? bub.y : cy) + 22;
      let pvx = 1.0, pvy = -0.02;
      const pSteps = Math.floor((spanX / 6.0) * pr);
      for (let s = 0; s <= pSteps; s++) {
        pPts.push([px, py]);
        if (bub) {
          const bdx = px - bub.x, bdy = py - bub.y;
          const bd = Math.hypot(bdx, bdy);
          if (bd < bub.r * 1.12) {
            // Massive particle feels conformal gradient ∇Ω (unlike null rays!)
            pvy += 0.0115 * (1 - bd / (bub.r * 1.15));
          }
        }
        const dx = cx - px, dy = cy - py;
        const d2 = dx * dx + dy * dy;
        const d = Math.sqrt(d2);
        if (d < rs * 1.05 || px > rightX || py > box.bot - 8 || py < box.top + 8) break;
        const gf = (rs * rs * 1.1) / Math.max(rs * rs, d2);
        pvx += (dx / d) * gf * 0.03;
        pvy += (dy / d) * gf * 0.05;
        const sp = Math.hypot(pvx, pvy) || 1;
        pvx /= sp; pvy /= sp;
        px += pvx * 6.0; py += pvy * 6.0;
      }
      if (pPts.length > 4) {
        ctx.beginPath();
        pPts.forEach(([x, y], i) => i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y));
        ctx.strokeStyle = PALETTE.gold;
        ctx.globalAlpha = 0.88 * pr;
        ctx.lineWidth = 2.2;
        ctx.setLineDash([7, 5]);
        ctx.stroke();
        ctx.setLineDash([]);
        const u = (SM.simTime * 0.24) % 1;
        const idx = Math.min(pPts.length - 1, Math.floor(u * (pPts.length - 1)));
        const [mx, my] = pPts[idx];
        ctx.fillStyle = PALETTE.gold;
        ctx.shadowColor = PALETTE.gold; ctx.shadowBlur = 14;
        ctx.beginPath(); ctx.arc(mx, my, 4.6, 0, Math.PI * 2); ctx.fill();
        ctx.shadowBlur = 0;
        const last = pPts[pPts.length - 1];
        ctx.font = '600 10px ui-monospace, SFMono-Regular, monospace';
        ctx.fillStyle = PALETTE.gold; ctx.textAlign = 'right';
        ctx.fillText('MASSIVE PARTICLE (DEFLECTED)', Math.min(rightX, last[0]), Math.min(box.bot - 8, last[1] + 16));
      }
    }

    // 5. Photon sphere (r = 3m), glowing accretion halo, and event horizon (r = 2m)
    const halo = ctx.createRadialGradient(cx, cy, rs * 0.85, cx, cy, rs * 2.4);
    halo.addColorStop(0, accent + '66');
    halo.addColorStop(0.35, accent + '20');
    halo.addColorStop(1, 'rgba(5,7,11,0)');
    ctx.globalAlpha = pr;
    ctx.fillStyle = halo;
    ctx.beginPath(); ctx.arc(cx, cy, rs * 2.4, 0, Math.PI * 2); ctx.fill();

    // Photon sphere ring (r = 3m)
    ctx.strokeStyle = accent + '88';
    ctx.lineWidth = 1.2;
    ctx.setLineDash([4, 5]);
    ctx.beginPath(); ctx.arc(cx, cy, rPhoton * pr, 0, Math.PI * 2); ctx.stroke();
    ctx.setLineDash([]);

    // Event horizon black core + luminous rim (r = 2m)
    ctx.fillStyle = '#020306';
    ctx.beginPath(); ctx.arc(cx, cy, rs * pr, 0, Math.PI * 2); ctx.fill();
    ctx.strokeStyle = accent;
    ctx.lineWidth = 2.4;
    ctx.shadowColor = accent; ctx.shadowBlur = 16;
    ctx.beginPath(); ctx.arc(cx, cy, rs * pr, 0, Math.PI * 2); ctx.stroke();
    ctx.shadowBlur = 0;

    // Pinned physical instruments directly on the horizon & photon sphere
    ctx.font = '600 10px ui-monospace, SFMono-Regular, monospace';
    ctx.fillStyle = accent; ctx.textAlign = 'center';
    ctx.fillText(p.label ? String(p.label) : 'HORIZON r = 2m', cx, cy + 4);
    ctx.fillStyle = 'rgba(240, 196, 81, 0.72)';
    ctx.fillText('PHOTON SPHERE r = 3m', cx, cy - rPhoton - 10);
    ctx.restore();
  }

  function renderScene(dt) {
    ctx.fillStyle = '#05070b';
    ctx.fillRect(0, 0, W, H);
    const box = stageBox();

    // Universal 60fps custom scene.draw hook (clipped strictly inside safe stageBox!)
    if (SM.drawFn) {
      INTERACT.lastPlot = null; INTERACT.lastCurves = [];
      const mx = INTERACT.hoverX !== null ? INTERACT.hoverX - box.left : box.w * 0.5;
      const my = INTERACT.hoverY !== null ? INTERACT.hoverY - box.top : box.h * 0.5;
      const active = INTERACT.hoverX !== null && INTERACT.hoverX >= box.left && INTERACT.hoverX <= box.right && INTERACT.hoverY >= box.top && INTERACT.hoverY <= box.bot;
      const mouse = {
        x: mx, y: my,
        nx: Math.max(0, Math.min(1, mx / Math.max(1, box.w))),
        ny: Math.max(0, Math.min(1, my / Math.max(1, box.h))),
        down: INTERACT.down,
        active,
      };
      const speechProg = SM.speechProgress;
      const beatProg = (SM.state === 'SPEAKING' || SM.state === 'FROZEN')
        ? Math.max(0, Math.min(1, speechProg))
        : Math.max(0, Math.min(1, (SM.simTime - SM.beatStartSim) / 0.85 || 1));
      ctx.save();
      ctx.translate(box.left, box.top);
      ctx.beginPath();
      ctx.rect(0, 0, box.w, box.h);
      ctx.clip();
      let failed = false;
      try {
        SM.drawFn(ctx, box.w, box.h, SM.simTime, SM.beatIdx, beatProg, speechProg, mouse, PALETTE, SM.drawState);
      } catch (err) {
        failed = true;
        if (!SM.drawErrLogged) {
          SM.drawErrLogged = true;
          console.error('[entity-canvas] scene.draw runtime error:', err);
        }
      }
      ctx.restore();
      if (failed) drawIdlePresence(box);
      return;
    }

    const rawOps = compileOps();
    if (!rawOps.length) { INTERACT.lastPlot = null; INTERACT.lastCurves = []; drawIdlePresence(box); return; }

    const ops = rawOps.map(o => morphOp(o, dt));
    const sx = v => box.left + (Number(v ?? 0.5)) * box.w;
    const sy = v => box.top + (Number(v ?? 0.5)) * box.h;

    // Pass 0: Gravity Lens / Black Hole, Axes (3B1B progressive draw-out from origin) & Vector Fields
    let axes = null;
    for (const p of ops) {
      if (p.op === 'black_hole' || p.op === 'gravity_lens') {
        drawGravityLens(p, box, sx, sy);
      } else if (p.op === 'axes') {
        const wN = Number(p.w ?? 0.68), hN = Number(p.h ?? 0.52);
        let cxN = Number(p.x ?? 0.5), cyN = Number(p.y ?? 0.52);
        if (cxN < 0.35 && cxN + wN <= 1.05) cxN += wN * 0.5;
        if (cyN < 0.35 && cyN + hN <= 1.05) cyN += hN * 0.5;
        const w = Math.min(wN * box.w, Math.max(260, box.w - 190));
        const h = Math.min(hN * box.h, Math.max(180, box.h - 140));
        const cx = Math.max(box.left + 44 + w * 0.5, Math.min(box.right - 150 - w * 0.5, box.left + cxN * box.w));
        const cy = Math.max(box.top + 64 + h * 0.5, Math.min(box.bot - 52 - h * 0.5, box.top + cyN * box.h));
        axes = { cx, cy, w, h, left: cx - w * 0.5, right: cx + w * 0.5, top: cy - h * 0.5, bot: cy + h * 0.5 };
        const pr = p._prog;

        ctx.save();
        ctx.globalAlpha = pr * 0.9;
        ctx.strokeStyle = 'rgba(88,196,221,0.08)';
        ctx.lineWidth = 1;
        for (let i = -4; i <= 4; i++) {
          const gx = cx + (i / 4) * (w * 0.5);
          ctx.beginPath(); ctx.moveTo(gx, axes.top); ctx.lineTo(gx, axes.bot); ctx.stroke();
        }
        for (let j = -2; j <= 2; j++) {
          const gy = cy + (j / 2) * (h * 0.5);
          ctx.beginPath(); ctx.moveTo(axes.left, gy); ctx.lineTo(axes.right, gy); ctx.stroke();
        }
        // Progressive X & Y axis sketch outward from origin
        const baseY = axes.bot - h * 0.16;
        const xSpan = (w * 0.5) * pr;
        const yUp = (baseY - axes.top) * pr;
        const yDn = (axes.bot - baseY) * pr;
        ctx.strokeStyle = 'rgba(215,232,248,0.46)';
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.moveTo(cx - xSpan, baseY); ctx.lineTo(cx + xSpan, baseY);
        ctx.moveTo(cx, baseY + yDn); ctx.lineTo(cx, baseY - yUp);
        ctx.stroke();
        // Subtle tick marks along X axis
        ctx.strokeStyle = 'rgba(215,232,248,0.28)';
        ctx.lineWidth = 1;
        for (let i = -4; i <= 4; i++) {
          if (i === 0) continue;
          const tx = cx + (i / 4) * xSpan;
          ctx.beginPath(); ctx.moveTo(tx, baseY - 3); ctx.lineTo(tx, baseY + 3); ctx.stroke();
        }
        if (pr > 0.25) {
          drawArrowHead(cx + xSpan, baseY, 0, 7, 'rgba(215,232,248,0.62)');
          drawArrowHead(cx, baseY - yUp, -Math.PI / 2, 7, 'rgba(215,232,248,0.62)');
        }
        ctx.font = '500 11px -apple-system, sans-serif';
        ctx.fillStyle = 'rgba(195,214,234,0.62)';
        if (p.xlabel) { ctx.textAlign = 'right'; ctx.fillText(String(p.xlabel), axes.right, baseY + 19); }
        if (p.ylabel) { ctx.textAlign = 'left'; ctx.fillText(String(p.ylabel), cx + 10, axes.top + 10); }
        ctx.restore();
      } else if (p.op === 'field') {
        const c = col(p.color || 'cyan');
        const cols = 13, rows = 7;
        ctx.save();
        ctx.strokeStyle = c; ctx.globalAlpha = 0.28 * p._prog; ctx.lineWidth = 1.2;
        for (let i = 0; i < cols; i++) {
          for (let j = 0; j < rows; j++) {
            const nx = (i + 0.5) / cols * 2 - 1, ny = (j + 0.5) / rows * 2 - 1;
            const px = box.left + (i + 0.5) / cols * box.w, py = box.top + (j + 0.5) / rows * box.h;
            let vx = 1, vy = 0;
            if (p.kind === 'radial') { vx = nx; vy = ny; }
            else if (p.kind === 'vortex') { vx = -ny; vy = nx; }
            else if (p.kind === 'dipole') { const r2 = nx * nx + ny * ny + 0.15; vx = (nx * nx - ny * ny) / r2; vy = (2 * nx * ny) / r2; }
            else { vx = 1; vy = 0.35 * Math.sin(nx * 3 - SM.simTime * 1.8); }
            const len = Math.hypot(vx, vy) || 1;
            const dx = (vx / len) * 14, dy = (vy / len) * 14;
            ctx.beginPath(); ctx.moveTo(px - dx * 0.5, py - dy * 0.5); ctx.lineTo(px + dx * 0.5, py + dy * 0.5); ctx.stroke();
            drawArrowHead(px + dx * 0.5, py + dy * 0.5, Math.atan2(dy, dx), 4, c);
          }
        }
        ctx.restore();
      }
    }

    // Pass 1: Curves (STRICTLY plotted & clipped inside activeAxes, with 3B1B pen-tip draw-in!)
    const plot = axes || { left: box.left + box.w * 0.14, right: box.left + box.w * 0.80, top: box.top + box.h * 0.22, bot: box.top + box.h * 0.78, w: box.w * 0.66, h: box.h * 0.56 };
    const curveBaseY = plot.bot - plot.h * 0.16;
    const curveTopY = plot.top + plot.h * 0.08;
    const curveSpanY = Math.max(40, curveBaseY - curveTopY);
    INTERACT.lastPlot = axes ? Object.assign({}, plot, { baseY: curveBaseY, topY: curveTopY, spanY: curveSpanY }) : null;
    INTERACT.lastCurves = [];
    let legendIdx = 0;
    for (const p of ops) {
      if (p.op !== 'curve') continue;
      const c = col(p.color || 'cyan');
      const effPhase = Number(p.phase ?? 0) + INTERACT.phaseOffset;
      INTERACT.lastCurves.push({ fn: p.fn, amp: p.amp, freq: p.freq, phase: effPhase, color: c, label: p.label || p.id || 'y' });
      const steps = 160;
      const maxStep = Math.max(2, Math.floor(steps * p._prog));
      ctx.save();
      ctx.beginPath();
      ctx.rect(plot.left, plot.top, plot.w, plot.bot - plot.top);
      ctx.clip();

      const pts = [];
      for (let i = 0; i <= maxStep; i++) {
        const u = (i / steps) * 2 - 1;
        const raw = evalFn(p.fn, u, p.amp, p.freq, effPhase, SM.simTime);
        const norm = (String(p.fn || '').toLowerCase() === 'gaussian')
          ? Math.max(0, Math.min(1, (raw + 0.55) / 1.55))
          : Math.max(0, Math.min(1, 0.5 + raw * 0.44));
        const px = plot.left + (i / steps) * plot.w;
        const py = curveBaseY - norm * curveSpanY;
        pts.push([px, py]);
      }

      if (p.fill && pts.length > 2) {
        ctx.beginPath();
        ctx.moveTo(pts[0][0], curveBaseY);
        for (const [px, py] of pts) ctx.lineTo(px, py);
        ctx.lineTo(pts[pts.length - 1][0], curveBaseY);
        ctx.closePath();
        const grad = ctx.createLinearGradient(0, curveTopY, 0, curveBaseY);
        grad.addColorStop(0, c + '48');
        grad.addColorStop(1, c + '04');
        ctx.fillStyle = grad;
        ctx.fill();
      }

      ctx.beginPath();
      pts.forEach(([px, py], i) => i === 0 ? ctx.moveTo(px, py) : ctx.lineTo(px, py));
      ctx.strokeStyle = c;
      ctx.lineWidth = 2.8;
      ctx.shadowColor = c;
      ctx.shadowBlur = 12;
      ctx.stroke();

      // Luminous 3B1B leading pen-tip spark while sketching in
      if (p._prog > 0.03 && p._prog < 0.985 && pts.length) {
        const tip = pts[pts.length - 1];
        ctx.shadowBlur = 18;
        ctx.fillStyle = '#ffffff';
        ctx.beginPath(); ctx.arc(tip[0], tip[1], 3.8, 0, Math.PI * 2); ctx.fill();
      }
      ctx.restore();

      if (p.label) {
        const lx = plot.right + 16;
        const ly = plot.top + 22 + legendIdx * 28;
        legendIdx++;
        ctx.save();
        ctx.globalAlpha = p._prog;
        ctx.fillStyle = c;
        ctx.beginPath(); ctx.arc(lx, ly - 4, 4, 0, Math.PI * 2); ctx.fill();
        ctx.font = '600 11px -apple-system, sans-serif';
        ctx.textAlign = 'left';
        ctx.fillText(String(p.label), lx + 10, ly);
        ctx.restore();
      }
    }

    // Pass 2: Nodes map, Flows, Vectors, Nodes, Compare
    const nodeMap = new Map();
    for (const p of ops) if (p.op === 'node' && p.id) nodeMap.set(p.id, p);

    for (const p of ops) {
      if (p.op === 'flow') {
        const a = nodeMap.get(p.from), b = nodeMap.get(p.to);
        if (!a || !b) continue;
        const x1 = sx(a.x), y1 = sy(a.y), x2 = sx(b.x), y2 = sy(b.y);
        const c = col(p.color || 'cyan');
        ctx.save();
        ctx.strokeStyle = c; ctx.globalAlpha = 0.35 * p._prog; ctx.lineWidth = 1.6;
        ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
        const pkts = Math.max(1, Number(p.packets ?? 2));
        for (let k = 0; k < pkts; k++) {
          const u = ((SM.simTime * 0.45 + k / pkts) % 1);
          const px = x1 + (x2 - x1) * u, py = y1 + (y2 - y1) * u;
          ctx.globalAlpha = 0.9 * p._prog; ctx.fillStyle = c;
          ctx.beginPath(); ctx.arc(px, py, 3.2, 0, Math.PI * 2); ctx.fill();
        }
        if (p.label) {
          ctx.globalAlpha = 0.72 * p._prog; ctx.fillStyle = c;
          ctx.font = '500 11px -apple-system, sans-serif'; ctx.textAlign = 'center';
          ctx.fillText(String(p.label), (x1 + x2) * 0.5, (y1 + y2) * 0.5 - 10);
        }
        ctx.restore();
      } else if (p.op === 'vector') {
        const x1 = sx(p.x1 ?? 0.5), y1 = sy(p.y1 ?? 0.5);
        const tx = sx(p.x2 ?? 0.7), ty = sy(p.y2 ?? 0.35);
        const x2 = x1 + (tx - x1) * p._prog, y2 = y1 + (ty - y1) * p._prog;
        const c = col(p.color || 'gold');
        ctx.save();
        ctx.strokeStyle = c; ctx.lineWidth = 2.4; ctx.shadowColor = c; ctx.shadowBlur = 8;
        ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
        drawArrowHead(x2, y2, Math.atan2(y2 - y1, x2 - x1), 9, c);
        if (p.label) {
          ctx.shadowBlur = 0; ctx.fillStyle = c;
          ctx.font = '600 12px -apple-system, sans-serif'; ctx.textAlign = 'left';
          ctx.fillText(String(p.label), x2 + 10, y2 - 6);
        }
        ctx.restore();
      }
    }

    for (const p of ops) {
      if (p.op === 'node') {
        const cx = sx(p.x), cy = sy(p.y), r = Number(p.r ?? 24) * (0.7 + 0.3 * p._prog);
        const c = col(p.color || 'cyan');
        ctx.save();
        ctx.globalAlpha = p._prog;
        ctx.fillStyle = 'rgba(10,16,26,0.86)';
        ctx.strokeStyle = c; ctx.lineWidth = 2;
        if (p.shape === 'box') {
          const bw = Math.max(88, r * 3.4), bh = Math.max(44, r * 1.7);
          ctx.beginPath(); ctx.roundRect(cx - bw * 0.5, cy - bh * 0.5, bw, bh, 10); ctx.fill(); ctx.stroke();
        } else {
          ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.fill(); ctx.stroke();
        }
        ctx.fillStyle = '#e8f1fa'; ctx.font = '600 12px -apple-system, sans-serif'; ctx.textAlign = 'center';
        if (p.label) ctx.fillText(String(p.label), cx, p.shape === 'box' ? cy - 2 : cy + r + 18);
        if (p.metric) {
          ctx.fillStyle = c; ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
          ctx.fillText(String(p.metric), cx, p.shape === 'box' ? cy + 14 : cy + 4);
        }
        ctx.restore();
      } else if (p.op === 'compare') {
        const cx = sx(p.x ?? 0.5), cy = sy(p.y ?? 0.52);
        const w = Math.min((Number(p.w ?? 0.62)) * box.w, box.w - 80);
        const lv = Number(p.left_val ?? 0), rv = Number(p.right_val ?? 0);
        const maxV = Math.max(1, Math.abs(lv), Math.abs(rv));
        const unit = p.unit ? ' ' + p.unit : '';
        ctx.save(); ctx.globalAlpha = p._prog;
        const rows = [
          { lbl: p.left_label || 'A', val: lv, c: PALETTE.cyan, y: cy - 26 },
          { lbl: p.right_label || 'B', val: rv, c: PALETTE.gold, y: cy + 26 },
        ];
        for (const row of rows) {
          const bw = (Math.abs(row.val) / maxV) * (w * 0.64) * p._prog;
          ctx.fillStyle = 'rgba(200,220,240,0.72)'; ctx.font = '600 12px -apple-system, sans-serif';
          ctx.textAlign = 'right'; ctx.fillText(String(row.lbl), cx - w * 0.18, row.y + 4);
          ctx.fillStyle = 'rgba(255,255,255,0.06)';
          ctx.beginPath(); ctx.roundRect(cx - w * 0.14, row.y - 10, w * 0.64, 20, 6); ctx.fill();
          ctx.fillStyle = row.c;
          ctx.beginPath(); ctx.roundRect(cx - w * 0.14, row.y - 10, Math.max(4, bw), 20, 6); ctx.fill();
          ctx.textAlign = 'left'; ctx.font = '600 12px ui-monospace, monospace';
          ctx.fillText(`${row.val}${unit}`, cx - w * 0.14 + bw + 10, row.y + 4);
        }
        ctx.restore();
      } else if (p.op === 'eq') {
        const cx = sx(p.x ?? 0.5);
        const cy = Math.max(box.top + 22, Math.min(box.bot - 24, sy(p.y ?? 0.10)));
        const c = col(p.color || 'cyan');
        ctx.save(); ctx.globalAlpha = p._prog;
        ctx.font = '600 18px -apple-system, BlinkMacSystemFont, sans-serif';
        ctx.textAlign = 'center'; ctx.fillStyle = c;
        ctx.shadowColor = c + '66'; ctx.shadowBlur = 12;
        ctx.fillText(String(p.text || ''), cx, cy);
        ctx.restore();
      } else if (p.op === 'callout') {
        const cx = sx(p.x ?? 0.5);
        const cy = Math.max(box.top + 24, Math.min(box.bot - 14, sy(p.y ?? 0.90)));
        const c = col(p.color || 'coral');
        const txt = String(p.text || '');
        ctx.save(); ctx.globalAlpha = p._prog;
        ctx.font = '600 11px -apple-system, sans-serif';
        const tw = ctx.measureText(txt).width + 26;
        ctx.fillStyle = 'rgba(10,15,24,0.85)';
        ctx.strokeStyle = c + '88'; ctx.lineWidth = 1.2;
        ctx.beginPath(); ctx.roundRect(cx - tw * 0.5, cy - 13, tw, 26, 13); ctx.fill(); ctx.stroke();
        ctx.fillStyle = c; ctx.textAlign = 'center';
        ctx.fillText(txt, cx, cy + 4);
        ctx.restore();
      }
    }

    // Pass 3: Interactive cursor crosshair & live curve coordinate readout
    if (INTERACT.lastPlot && INTERACT.hoverX !== null && INTERACT.hoverY !== null) {
      const lp = INTERACT.lastPlot;
      if (INTERACT.hoverX >= lp.left && INTERACT.hoverX <= lp.right && INTERACT.hoverY >= lp.top && INTERACT.hoverY <= lp.bot) {
        const u = ((INTERACT.hoverX - lp.left) / lp.w) * 2 - 1;
        ctx.save();
        ctx.strokeStyle = 'rgba(215,232,248,0.28)';
        ctx.setLineDash([4, 4]);
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.moveTo(INTERACT.hoverX, lp.top); ctx.lineTo(INTERACT.hoverX, lp.bot); ctx.stroke();
        ctx.setLineDash([]);

        const readouts = [`x = ${(u * 3).toFixed(2)}`];
        for (const cv of INTERACT.lastCurves) {
          const raw = evalFn(cv.fn, u, cv.amp, cv.freq, cv.phase, SM.simTime);
          const norm = (String(cv.fn || '').toLowerCase() === 'gaussian')
            ? Math.max(0, Math.min(1, (raw + 0.55) / 1.55))
            : Math.max(0, Math.min(1, 0.5 + raw * 0.44));
          const py = lp.baseY - norm * lp.spanY;
          ctx.fillStyle = cv.color;
          ctx.shadowColor = cv.color; ctx.shadowBlur = 10;
          ctx.beginPath(); ctx.arc(INTERACT.hoverX, py, 4.5, 0, Math.PI * 2); ctx.fill();
          ctx.shadowBlur = 0;
          readouts.push(`${cv.label}: ${norm.toFixed(2)}`);
        }
        if (INTERACT.phaseOffset !== 0) readouts.push(`Δφ = ${INTERACT.phaseOffset >= 0 ? '+' : ''}${INTERACT.phaseOffset.toFixed(2)}`);
        ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
        const boxW = Math.max(...readouts.map(r => ctx.measureText(r).width)) + 20;
        const boxH = readouts.length * 16 + 12;
        const rx = (INTERACT.hoverX + 14 + boxW < lp.right) ? INTERACT.hoverX + 14 : INTERACT.hoverX - boxW - 14;
        const ry = Math.max(lp.top + 8, Math.min(lp.bot - boxH - 8, INTERACT.hoverY - boxH * 0.5));
        ctx.fillStyle = 'rgba(8, 12, 20, 0.90)';
        ctx.strokeStyle = 'rgba(88, 196, 221, 0.35)';
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.roundRect(rx, ry, boxW, boxH, 8); ctx.fill(); ctx.stroke();
        readouts.forEach((line, idx) => {
          ctx.fillStyle = idx === 0 ? '#e8f1fa' : (INTERACT.lastCurves[idx - 1]?.color || '#f0c451');
          ctx.textAlign = 'left';
          ctx.fillText(line, rx + 10, ry + 18 + idx * 16);
        });
        ctx.restore();
      }
    }
  }

  // --- 60fps Loop ---
  let lastFrame = performance.now();
  function springsSettling() {
    for (const st of morphCache.values()) {
      if (Math.abs(1 - st.prog.v) > 0.002 || Math.abs(st.prog.vel) > 0.005) return true;
    }
    return false;
  }
  function frame(now) {
    const dt = Math.min(0.05, Math.max(0, (now - lastFrame) / 1000));
    lastFrame = now;

    if (SM.state === 'SPEAKING') {
      SM.simTime += dt;
      // Smooth 60fps local delta capped at +140ms + calibrated SYNC_LEAD_MS lookahead
      const localDelta = Math.min(140, Math.max(0, now - SM.anchorPerfMs));
      const estPlayed = Math.min(SM.anchorDurationMs, Math.max(0, SM.anchorPlayedMs + localDelta + syncLeadMs));
      SM.speechProgress = Math.max(0, Math.min(1, estPlayed / Math.max(1, SM.anchorDurationMs)));
      const nextIdx = Math.max(SM.wordIdx, computeWordIdx(estPlayed, SM.anchorDurationMs));
      if (nextIdx !== SM.wordIdx) {
        SM.wordIdx = nextIdx;
        paintWordHighlight(nextIdx, false);
      }
    } else if (SM.state === 'LISTENING' || SM.state === 'IDLE') {
      // Keep 60fps interactive canvas alive & breathing when IDLE (0 DOM writes, zero flicker!)
      SM.simTime += dt;
      if (SM.state === 'IDLE') SM.speechProgress = SM.words.length ? 1 : 0;
    }
    // ONLY freeze simTime on explicit Space or barge-in FROZEN state!
    renderScene(SM.state === 'FROZEN' ? 0 : dt);
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  // --- SSE Connection ---
  function connect() {
    const es = new EventSource('/events');
    es.onmessage = ev => { try { applySnapshot(JSON.parse(ev.data)); } catch (_) {} };
    es.onerror = () => { es.close(); setTimeout(connect, 1200); };
  }
  fetch('/api/state').then(r => r.json()).then(applySnapshot).catch(() => {});
  connect();

  window.__ENTITY_DEBUG__ = () => ({
    state: SM.state, turnId: SM.turnId, chunkIdx: SM.chunkIdx, wordIdx: SM.wordIdx,
    simTime: SM.simTime, syncLeadMs,
    hasWordTimings: Array.isArray(SM.wordTimings) && SM.wordTimings.length > 0,
    hasCustomDraw: Boolean(SM.drawFn), drawErrLogged: SM.drawErrLogged,
    userLive: elYou.classList.contains('live'),
    phaseOffset: INTERACT.phaseOffset,
    beatIdx: SM.beatIdx, captionText: SM.chunkText, userText: SM.userText,
    sceneTitle: SM.scene ? SM.scene.title : null, domWrites: SM.domWrites,
  });
})();
</script>
</body>
</html>
"""


def make_handler(hub: StateHub):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt: str, *args: Any) -> None:
            pass

        def _send(self, code: HTTPStatus, ctype: str, body: bytes) -> None:
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            path = self.path.split("?", 1)[0]
            if path in ("/", "/index.html"):
                self._send(HTTPStatus.OK, "text/html; charset=utf-8", HTML_PAGE.encode("utf-8"))
                return
            if path == "/api/state":
                self._send(HTTPStatus.OK, "application/json; charset=utf-8", hub.snapshot_json().encode("utf-8"))
                return
            if path == "/health":
                self._send(HTTPStatus.OK, "application/json", json.dumps({"ok": True, "build_id": BUILD_ID}).encode())
                return
            if path == "/events":
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "text/event-stream; charset=utf-8")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Connection", "keep-alive")
                self.send_header("X-Accel-Buffering", "no")
                self.end_headers()
                q = hub.subscribe()
                try:
                    while True:
                        try:
                            payload = q.get(timeout=20.0)
                            self.wfile.write(f"data: {payload}\n\n".encode("utf-8"))
                            self.wfile.flush()
                        except queue.Empty:
                            self.wfile.write(b": keepalive\n\n")
                            self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass
                finally:
                    hub.unsubscribe(q)
                return
            self._send(HTTPStatus.NOT_FOUND, "text/plain", b"not found")

    return Handler


def open_app_window(url: str) -> None:
    chrome = Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    if chrome.exists():
        try:
            subprocess.Popen(
                [str(chrome), f"--app={url}", "--start-maximized"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
            )
            return
        except OSError:
            pass
    webbrowser.open(url)


def main() -> None:
    parser = argparse.ArgumentParser(description="Entity Live Visual Companion")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8793)
    parser.add_argument("--cos-dir", default=str(Path.home() / ".entity" / "cos"))
    parser.add_argument("--open", action="store_true")
    args = parser.parse_args()

    hub = StateHub(Path(args.cos_dir))
    hub.start()
    server = ThreadingHTTPServer((args.host, args.port), make_handler(hub))
    server.daemon_threads = True
    url = f"http://{args.host}:{args.port}"
    print(f"[entity-canvas-live] v1.0 listening on {url}", flush=True)
    if args.open:
        threading.Timer(0.35, open_app_window, args=(url,)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        hub.stop()
        server.server_close()


if __name__ == "__main__":
    main()
