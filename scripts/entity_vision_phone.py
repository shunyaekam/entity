#!/usr/bin/env python3
"""
entity_vision_phone.py — Zero-app-install iPhone Vision Scanner web server for Entity.

Accessible from iPhone Safari over Tailscale HTTPS (e.g. https://book.taild5e967.ts.net:8791)
or LAN HTTP (with automatic native camera/file-input fallback).

Modes:
  - SCAN:    Live auto-capture every ~0.8s while panning -> real-time sharpness & novelty
             gating -> packs crisp 4x4 contact sheet (~/.entity/vision/latest_sheet.jpg).
  - SNAP:    Instant high-res single shot -> updates latest.jpg + latest_sheet.jpg + state.json.
  - MEASURE: Sub-mm reference measure (credit card 85.60x53.98mm or Canadian quarter 23.88mm)
             -> homography rectification + metric grid overlay + exact mm JSON.
  - UPLOAD:  Native iOS camera/photo/video upload fallback (works over HTTP too).
"""
from __future__ import annotations

import base64
import email.parser
import json
import os
import socket
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Optional
from urllib.parse import parse_qs, urlparse

from entity_vision_measure import measure_image
from entity_vision_pack import (
    LATEST_JPG,
    LATEST_SHEET_JPG,
    STATE_JSON,
    VISION_DIR,
    LiveKeyframeFilter,
    decode_jpeg_bytes,
    extract_frames_from_video,
    save_scan_bundle,
    select_best_keyframes,
)
from entity_vision_room import ROOM_MAP_JSON, ROOM_SHEET_JPG, ingest_room, load_room_map

DEFAULT_PHONE_PORT = 8791

PHONE_HTML = r"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover" />
<meta name="apple-mobile-web-app-capable" content="yes" />
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />
<title>Entity Vision Scanner</title>
<style>
  :root {
    --bg: #08090c;
    --glass: rgba(14, 17, 24, 0.76);
    --border: rgba(255, 255, 255, 0.14);
    --text: #f3f6fb;
    --muted: #9aa4b2;
    --accent: #38bdf8;
    --green: #4ade80;
    --amber: #fbbf24;
    --red: #f87171;
  }
  * { box-sizing: border-box; -webkit-tap-highlight-color: transparent; }
  html, body {
    margin: 0; padding: 0; width: 100%; height: 100%;
    background: var(--bg); color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", system-ui, sans-serif;
    overflow: hidden;
  }
  #stage {
    position: fixed; inset: 0; background: #000;
    display: flex; align-items: center; justify-content: center;
  }
  video {
    width: 100%; height: 100%; object-fit: cover;
  }
  #reticle {
    position: fixed; inset: 0; pointer-events: none;
    display: none; align-items: center; justify-content: center;
  }
  #reticle.show { display: flex; }
  .reticle-box {
    width: 78vw; max-width: 420px; aspect-ratio: 1.586 / 1;
    border: 1.5px dashed rgba(56, 189, 248, 0.85);
    border-radius: 10px;
    box-shadow: 0 0 0 9999px rgba(0, 0, 0, 0.28);
    position: relative;
  }
  .reticle-hint {
    position: absolute; bottom: -30px; left: 0; right: 0; text-align: center;
    font-size: 12px; color: #e2e8f0; text-shadow: 0 1px 4px #000;
  }

  .top-bar {
    position: fixed; top: 0; left: 0; right: 0;
    padding: calc(env(safe-area-inset-top, 12px) + 8px) 14px 10px;
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
    background: linear-gradient(180deg, rgba(8,9,12,0.85) 0%, rgba(8,9,12,0) 100%);
    z-index: 10;
  }
  .pill {
    background: var(--glass); border: 1px solid var(--border);
    backdrop-filter: blur(14px); -webkit-backdrop-filter: blur(14px);
    border-radius: 999px; padding: 6px 12px; font-size: 12px; font-weight: 600;
    display: inline-flex; align-items: center; gap: 6px; color: var(--text);
  }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--green); }
  .dot.busy { background: var(--red); animation: pulse 1s infinite; }
  @keyframes pulse { 0%,100%{opacity:1} 50%{opacity:0.35} }

  .hud-chips {
    position: fixed; top: calc(env(safe-area-inset-top, 12px) + 52px);
    left: 14px; right: 14px; z-index: 10;
    display: flex; gap: 6px; overflow-x: auto; scrollbar-width: none;
  }
  .hud-chips::-webkit-scrollbar { display: none; }
  .chip {
    background: var(--glass); border: 1px solid var(--border); color: var(--muted);
    border-radius: 999px; padding: 5px 11px; font-size: 12px; white-space: nowrap;
    cursor: pointer; backdrop-filter: blur(12px);
  }
  .chip.active { background: rgba(56,189,248,0.22); border-color: var(--accent); color: #fff; }

  .bottom-dock {
    position: fixed; left: 0; right: 0; bottom: 0; z-index: 10;
    padding: 12px 14px calc(env(safe-area-inset-bottom, 14px) + 12px);
    background: linear-gradient(0deg, rgba(8,9,12,0.92) 30%, rgba(8,9,12,0) 100%);
    display: flex; flex-direction: column; gap: 10px;
  }
  .mode-tabs {
    display: flex; justify-content: center; gap: 6px;
  }
  .mode-btn {
    background: var(--glass); border: 1px solid var(--border); color: var(--muted);
    border-radius: 999px; padding: 7px 14px; font-size: 12px; font-weight: 600;
    letter-spacing: 0.03em; cursor: pointer;
  }
  .mode-btn.active { background: #fff; color: #090b10; border-color: #fff; }

  .ref-row {
    display: none; justify-content: center; gap: 6px;
  }
  .ref-row.show { display: flex; }
  .room-row {
    display: none; justify-content: center; align-items: center; gap: 8px;
  }
  .room-row.show { display: flex; }
  .room-input {
    width: 112px; background: var(--glass); border: 1px solid var(--border);
    color: var(--text); border-radius: 999px; padding: 6px 10px; font-size: 12px;
    text-align: center; outline: none;
  }

  .controls {
    display: flex; align-items: center; justify-content: space-between;
    max-width: 420px; width: 100%; margin: 0 auto;
  }
  .icon-btn {
    width: 48px; height: 48px; border-radius: 50%;
    background: var(--glass); border: 1px solid var(--border); color: var(--text);
    display: flex; align-items: center; justify-content: center;
    font-size: 12px; font-weight: 600; cursor: pointer;
  }
  .shutter {
    width: 74px; height: 74px; border-radius: 50%;
    border: 4px solid #fff; background: transparent;
    display: flex; align-items: center; justify-content: center;
    cursor: pointer; padding: 4px;
  }
  .shutter-inner {
    width: 100%; height: 100%; border-radius: 50%;
    background: #fff; transition: all 0.16s ease;
  }
  .shutter.recording .shutter-inner {
    background: var(--red); border-radius: 14px; transform: scale(0.56);
  }
  .shutter.measure .shutter-inner { background: var(--accent); }

  #statusLine {
    text-align: center; font-size: 12px; color: #d8e1ec;
    min-height: 16px; text-shadow: 0 1px 4px #000;
  }

  #fallbackBox {
    display: none; position: fixed; inset: 0; z-index: 5;
    background: #0b0d12; padding: 90px 20px 160px;
    flex-direction: column; align-items: center; justify-content: center; text-align: center; gap: 14px;
  }
  #fallbackBox.show { display: flex; }
  .btn-primary {
    background: var(--accent); color: #061018; border: none;
    border-radius: 12px; padding: 13px 20px; font-size: 15px; font-weight: 700; cursor: pointer;
  }

  #resultModal {
    display: none; position: fixed; inset: 0; z-index: 30;
    background: rgba(6, 8, 12, 0.94); backdrop-filter: blur(16px);
    padding: calc(env(safe-area-inset-top, 12px) + 12px) 14px calc(env(safe-area-inset-bottom, 14px) + 14px);
    flex-direction: column; gap: 10px;
  }
  #resultModal.show { display: flex; }
  #resultImg {
    width: 100%; flex: 1; object-fit: contain; border-radius: 10px;
    background: #0e1015; border: 1px solid var(--border);
  }
  #resultMeta {
    font-size: 12px; color: #cbd5e1; background: var(--glass);
    border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px;
    max-height: 140px; overflow-y: auto; white-space: pre-wrap;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  }
  .modal-actions { display: flex; gap: 8px; }
  .modal-actions button { flex: 1; padding: 12px; border-radius: 10px; font-weight: 700; border: 1px solid var(--border); }
</style>
</head>
<body>

<div id="stage">
  <video id="video" autoplay playsinline muted></video>
</div>

<div id="reticle">
  <div class="reticle-box">
    <div class="reticle-hint">Shoot straight down • Keep card or quarter + part flat</div>
  </div>
</div>

<div id="fallbackBox">
  <div style="font-size:18px;font-weight:700;">Camera Stream Unavailable</div>
  <div id="fallbackReason" style="font-size:13px;color:var(--muted);max-width:320px;">
    iOS Safari requires HTTPS (use your Tailscale URL) for live video. You can still shoot or upload photos/videos directly below.
  </div>
  <button class="btn-primary" onclick="document.getElementById('fileInput').click()">Open iPhone Camera / Upload</button>
</div>

<div class="top-bar">
  <div class="pill"><span id="statusDot" class="dot"></span><span id="connLabel">Entity Vision</span></div>
  <div style="display:flex;gap:6px;">
    <button class="pill" onclick="showLatestSheet()">Last View</button>
    <button class="pill" onclick="flipCamera()">Flip</button>
  </div>
</div>

<div class="hud-chips" id="labelChips">
  <div class="chip active" data-label="">Auto</div>
  <div class="chip" data-label="room layout">Room</div>
  <div class="chip" data-label="speakers">Speakers</div>
  <div class="chip" data-label="projector">Projector</div>
  <div class="chip" data-label="physical part">Part</div>
  <div class="chip" data-label="desk">Desk</div>
</div>

<div class="bottom-dock">
  <div id="statusLine">Ready — tap shutter to scan or snap</div>

  <div class="ref-row" id="refRow">
    <div class="chip active" data-ref="auto">Ref: Auto</div>
    <div class="chip" data-ref="card">Card (85.6mm)</div>
    <div class="chip" data-ref="quarter">Quarter (23.88mm)</div>
  </div>

  <div class="room-row" id="roomRow">
    <input id="wallMeters" class="room-input" type="number" step="0.05" placeholder="Wall m (opt)" />
    <button class="pill" style="background:rgba(74,222,128,0.2);border-color:var(--green);" onclick="document.getElementById('roomFileInput').click()">Upload LiDAR / Video</button>
  </div>

  <div class="mode-tabs">
    <button class="mode-btn active" data-mode="scan">SCAN 4×4</button>
    <button class="mode-btn" data-mode="snap">SNAP</button>
    <button class="mode-btn" data-mode="measure">MEASURE</button>
    <button class="mode-btn" data-mode="room">ROOM</button>
  </div>

  <div class="controls">
    <button class="icon-btn" onclick="document.getElementById('fileInput').click()" title="Upload photo/video">UP</button>
    <button class="shutter" id="shutterBtn" onclick="onShutter()">
      <div class="shutter-inner"></div>
    </button>
    <button class="icon-btn" id="packBtn" onclick="finishScan()" style="opacity:0.4;" disabled>PACK</button>
  </div>
</div>

<input id="fileInput" type="file" accept="image/*,video/*" capture="environment" multiple style="display:none" onchange="onFilesSelected(this.files)" />
<input id="roomFileInput" type="file" accept=".usdz,.usda,.obj,.ply,video/*,model/vnd.usdz+zip" style="display:none" onchange="onRoomFileSelected(this.files)" />
<canvas id="capCanvas" style="display:none"></canvas>

<div id="resultModal">
  <div style="display:flex;justify-content:space-between;align-items:center;">
    <strong id="resultTitle">Synced to Entity CoS</strong>
    <button class="pill" onclick="closeModal()">Close</button>
  </div>
  <img id="resultImg" alt="Packed vision result" />
  <div id="resultMeta"></div>
  <div class="modal-actions">
    <button style="background:#fff;color:#08090c;" onclick="closeModal()">Back to Camera</button>
  </div>
</div>

<script>
const video = document.getElementById('video');
const canvas = document.getElementById('capCanvas');
const statusLine = document.getElementById('statusLine');
const statusDot = document.getElementById('statusDot');
const shutterBtn = document.getElementById('shutterBtn');
const packBtn = document.getElementById('packBtn');
const reticle = document.getElementById('reticle');
const refRow = document.getElementById('refRow');
const roomRow = document.getElementById('roomRow');

let stream = null;
let facingMode = 'environment';
let mode = 'scan';
let selectedLabel = '';
let selectedRef = 'auto';
let scanning = false;
let scanTimer = null;
let inFlight = false;
let keptCount = 0;

document.querySelectorAll('#labelChips .chip').forEach(el => {
  el.addEventListener('click', () => {
    document.querySelectorAll('#labelChips .chip').forEach(c => c.classList.remove('active'));
    el.classList.add('active');
    selectedLabel = el.dataset.label || '';
  });
});

document.querySelectorAll('#refRow .chip').forEach(el => {
  el.addEventListener('click', () => {
    document.querySelectorAll('#refRow .chip').forEach(c => c.classList.remove('active'));
    el.classList.add('active');
    selectedRef = el.dataset.ref || 'auto';
  });
});

document.querySelectorAll('.mode-btn').forEach(btn => {
  btn.addEventListener('click', () => {
    if (scanning) return;
    document.querySelectorAll('.mode-btn').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    mode = btn.dataset.mode;
    shutterBtn.classList.toggle('measure', mode === 'measure');
    reticle.classList.toggle('show', mode === 'measure');
    refRow.classList.toggle('show', mode === 'measure');
    roomRow.classList.toggle('show', mode === 'room');
    if (mode === 'scan') statusLine.textContent = 'SCAN 4×4 — tap to start room pan, tap again to pack';
    if (mode === 'snap') statusLine.textContent = 'SNAP — hold up item & tap for instant single shot';
    if (mode === 'measure') statusLine.textContent = 'MEASURE — place card or CA quarter flat beside part';
    if (mode === 'room') statusLine.textContent = 'ROOM — tap shutter or button to upload LiDAR (.usdz/.obj/.ply) or walkthrough video';
  });
});

async function startCamera() {
  if (stream) { stream.getTracks().forEach(t => t.stop()); stream = null; }
  if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
    document.getElementById('fallbackBox').classList.add('show');
    return;
  }
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      video: {
        facingMode: { ideal: facingMode },
        width: { ideal: 1920 },
        height: { ideal: 1080 }
      },
      audio: false
    });
    video.srcObject = stream;
    document.getElementById('fallbackBox').classList.remove('show');
  } catch (err) {
    document.getElementById('fallbackReason').textContent = 'Camera error: ' + err.message + '. Use Upload button below.';
    document.getElementById('fallbackBox').classList.add('show');
  }
}

function flipCamera() {
  facingMode = (facingMode === 'environment') ? 'user' : 'environment';
  startCamera();
}

function grabJpegBlob(maxEdge = 1280, quality = 0.86) {
  return new Promise((resolve, reject) => {
    if (!video.videoWidth) return reject(new Error('Camera not ready'));
    const vw = video.videoWidth, vh = video.videoHeight;
    const scale = Math.min(1, maxEdge / Math.max(vw, vh));
    canvas.width = Math.round(vw * scale);
    canvas.height = Math.round(vh * scale);
    const ctx = canvas.getContext('2d');
    ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
    canvas.toBlob(b => b ? resolve(b) : reject(new Error('toBlob failed')), 'image/jpeg', quality);
  });
}

async function onShutter() {
  if (mode === 'room') {
    document.getElementById('roomFileInput').click();
    return;
  }
  if (!stream) {
    document.getElementById('fileInput').click();
    return;
  }
  if (mode === 'scan') {
    if (!scanning) await startScan();
    else await finishScan();
  } else if (mode === 'snap') {
    await doSnap();
  } else if (mode === 'measure') {
    await doMeasure();
  }
}

async function onRoomFileSelected(fileList) {
  if (!fileList || !fileList.length) return;
  statusDot.classList.add('busy');
  statusLine.textContent = `Ingesting room map (${fileList[0].name})…`;
  try {
    const fd = new FormData();
    fd.append('file', fileList[0], fileList[0].name);
    fd.append('label', selectedLabel || 'main_room');
    const wm = (document.getElementById('wallMeters').value || '').trim();
    if (wm) fd.append('wall_m', wm);
    const r = await fetch('/api/room/ingest', { method: 'POST', body: fd });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || 'Room ingest failed');
    const dims = j.dimensions_m || {};
    statusLine.textContent = dims.width
      ? `Room map compiled: ${dims.width}×${dims.depth}×${dims.height}m`
      : `Room map compiled (${j.source?.kind || 'ok'})`;
    const imgUrl = j.sheet_path ? ('/api/room-sheet?t=' + Date.now()) : ('/api/latest-sheet?t=' + Date.now());
    openResultModal('Room Map Compiled -> Entity', imgUrl, j);
  } catch (e) {
    statusLine.textContent = 'Room ingest error: ' + e.message;
  } finally {
    statusDot.classList.remove('busy');
    document.getElementById('roomFileInput').value = '';
  }
}

async function startScan() {
  try {
    const r = await fetch('/api/scan/start', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ label: selectedLabel, max_frames: 16 })
    });
    if (!r.ok) throw new Error(await r.text());
    scanning = true;
    keptCount = 0;
    shutterBtn.classList.add('recording');
    statusDot.classList.add('busy');
    packBtn.disabled = false;
    packBtn.style.opacity = '1';
    statusLine.textContent = 'Scanning… pan slowly (0 / 16 kept)';
    captureScanTick();
    scanTimer = setInterval(captureScanTick, 750);
  } catch (e) {
    statusLine.textContent = 'Start failed: ' + e.message;
  }
}

async function captureScanTick() {
  if (!scanning || inFlight) return;
  inFlight = true;
  try {
    const blob = await grabJpegBlob(1280, 0.84);
    const r = await fetch('/api/scan/frame', {
      method: 'POST',
      headers: { 'Content-Type': 'image/jpeg' },
      body: blob
    });
    const j = await r.json();
    keptCount = j.kept_count || 0;
    statusLine.textContent = `Kept ${keptCount}/16 • drop blur:${j.dropped_blurry} dup:${j.dropped_duplicate} (${j.reason})`;
    if (keptCount >= 16) {
      await finishScan();
    }
  } catch (e) {
    statusLine.textContent = 'Frame err: ' + e.message;
  } finally {
    inFlight = false;
  }
}

async function finishScan() {
  if (!scanning) return;
  scanning = false;
  if (scanTimer) { clearInterval(scanTimer); scanTimer = null; }
  shutterBtn.classList.remove('recording');
  statusDot.classList.remove('busy');
  packBtn.disabled = true;
  packBtn.style.opacity = '0.4';
  statusLine.textContent = 'Packing 4×4 contact sheet…';
  try {
    const r = await fetch('/api/scan/finish', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ label: selectedLabel })
    });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || 'Pack failed');
    statusLine.textContent = `Packed ${j.frame_count} frames (${j.grid}) -> Entity ready!`;
    openResultModal('4×4 Scan Synced to Entity', '/api/latest-sheet?t=' + Date.now(), j);
  } catch (e) {
    statusLine.textContent = 'Pack error: ' + e.message;
  }
}

async function doSnap() {
  statusDot.classList.add('busy');
  statusLine.textContent = 'Capturing crisp snap…';
  try {
    const blob = await grabJpegBlob(1600, 0.90);
    const qs = new URLSearchParams({ label: selectedLabel });
    const r = await fetch('/api/snap?' + qs.toString(), {
      method: 'POST',
      headers: { 'Content-Type': 'image/jpeg' },
      body: blob
    });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || 'Snap failed');
    statusLine.textContent = 'Snap synced to Entity!';
    openResultModal('Snap Synced to Entity', '/api/latest-frame?t=' + Date.now(), j);
  } catch (e) {
    statusLine.textContent = 'Snap error: ' + e.message;
  } finally {
    statusDot.classList.remove('busy');
  }
}

async function doMeasure() {
  statusDot.classList.add('busy');
  statusLine.textContent = 'Rectifying & measuring in mm…';
  try {
    const blob = await grabJpegBlob(2048, 0.93);
    const qs = new URLSearchParams({ ref: selectedRef, label: selectedLabel });
    const r = await fetch('/api/measure?' + qs.toString(), {
      method: 'POST',
      headers: { 'Content-Type': 'image/jpeg' },
      body: blob
    });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || 'Measure failed');
    const summary = (j.parts || []).map(p => `${p.id}: ${p.length_mm} × ${p.width_mm} mm`).join(' | ') || 'Reference calibrated';
    statusLine.textContent = summary;
    openResultModal('Sub-mm Measurement Ready', '/api/latest-sheet?t=' + Date.now(), j);
  } catch (e) {
    statusLine.textContent = e.message;
  } finally {
    statusDot.classList.remove('busy');
  }
}

async function onFilesSelected(fileList) {
  if (!fileList || !fileList.length) return;
  statusDot.classList.add('busy');
  statusLine.textContent = `Uploading ${fileList.length} file(s)…`;
  try {
    const fd = new FormData();
    for (const f of fileList) fd.append('files', f, f.name);
    fd.append('label', selectedLabel);
    fd.append('mode', mode);
    fd.append('ref', selectedRef);
    const r = await fetch('/api/upload', { method: 'POST', body: fd });
    const j = await r.json();
    if (!r.ok) throw new Error(j.error || 'Upload failed');
    statusLine.textContent = `Synced (${j.mode}, ${j.frame_count || 1} frame(s))!`;
    openResultModal('Upload Synced to Entity', '/api/latest-sheet?t=' + Date.now(), j);
  } catch (e) {
    statusLine.textContent = 'Upload error: ' + e.message;
  } finally {
    statusDot.classList.remove('busy');
    document.getElementById('fileInput').value = '';
  }
}

async function showLatestSheet() {
  try {
    const r = await fetch('/api/status');
    const j = await r.json();
    openResultModal('Latest Entity Vision State', '/api/latest-sheet?t=' + Date.now(), j);
  } catch (e) {
    statusLine.textContent = 'No scan yet';
  }
}

function openResultModal(title, imgUrl, jsonObj) {
  document.getElementById('resultTitle').textContent = title;
  document.getElementById('resultImg').src = imgUrl;
  document.getElementById('resultMeta').textContent = JSON.stringify(jsonObj, null, 2);
  document.getElementById('resultModal').classList.add('show');
}
function closeModal() {
  document.getElementById('resultModal').classList.remove('show');
}

startCamera();
</script>
</body>
</html>
"""


class ScanSessionState:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.active_filter: Optional[LiveKeyframeFilter] = None
        self.label: str = ""

    def start(self, label: str = "", max_frames: int = 16, min_sharpness: float = 30.0, novelty: float = 0.14) -> dict[str, Any]:
        with self.lock:
            self.active_filter = LiveKeyframeFilter(
                max_frames=max_frames,
                min_sharpness=min_sharpness,
                novelty_threshold=novelty,
            )
            self.label = label
            return {"ok": True, "max_frames": max_frames, "label": label}

    def add_frame(self, jpeg_bytes: bytes) -> dict[str, Any]:
        frame = decode_jpeg_bytes(jpeg_bytes)
        with self.lock:
            if self.active_filter is None:
                self.active_filter = LiveKeyframeFilter(max_frames=16, min_sharpness=30.0, novelty_threshold=0.14)
            accepted, reason, sharp, nov = self.active_filter.consider(frame)
            return {
                "accepted": accepted,
                "reason": reason,
                "sharpness": round(sharp, 1),
                "novelty": round(nov, 3),
                "kept_count": len(self.active_filter.kept),
                "total_received": self.active_filter.received,
                "dropped_blurry": self.active_filter.dropped_blurry,
                "dropped_duplicate": self.active_filter.dropped_duplicate,
            }

    def finish(self, label: Optional[str] = None) -> dict[str, Any]:
        with self.lock:
            if self.active_filter is None:
                raise RuntimeError("No active scan session")
            cands = self.active_filter.finalized_frames()
            if not cands:
                raise RuntimeError("No frames captured in this scan")
            use_label = label if label is not None and label != "" else self.label
            manifest = save_scan_bundle(
                cands,
                source="iphone-web",
                mode="phone_scan",
                label=use_label,
                dropped_blurry=self.active_filter.dropped_blurry,
                dropped_duplicate=self.active_filter.dropped_duplicate,
            )
            self.active_filter = None
            return manifest


def _parse_multipart(content_type: str, body: bytes) -> tuple[dict[str, str], list[tuple[str, str, bytes]]]:
    """Parse multipart/form-data without deprecated cgi module (Python 3.13+ safe)."""
    header = f"Content-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8")
    msg = email.parser.BytesParser().parsebytes(header + body)
    fields: dict[str, str] = {}
    files: list[tuple[str, str, bytes]] = []
    if msg.is_multipart():
        for part in msg.get_payload():
            cd = part.get("Content-Disposition", "")
            name = part.get_param("name", header="Content-Disposition")
            filename = part.get_param("filename", header="Content-Disposition")
            payload = part.get_payload(decode=True) or b""
            if filename:
                files.append((str(name or "file"), str(filename), payload))
            elif name:
                fields[str(name)] = payload.decode("utf-8", errors="replace").strip()
    return fields, files


def make_handler(session: ScanSessionState) -> type[BaseHTTPRequestHandler]:
    class VisionPhoneHandler(BaseHTTPRequestHandler):
        def log_message(self, fmt: str, *args: Any) -> None:
            ts = time.strftime("%H:%M:%S")
            print(f"[phone {ts}] {self.address_string()} - {fmt % args}", flush=True)

        def _send_json(self, obj: dict[str, Any], status: int = 200) -> None:
            data = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(data)

        def _send_file(self, path: Path, content_type: str) -> None:
            if not path.exists():
                self._send_json({"error": f"Not found: {path.name}"}, status=404)
                return
            data = path.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(data)

        def _read_body(self) -> bytes:
            length = int(self.headers.get("Content-Length", "0"))
            if length <= 0:
                return b""
            return self.rfile.read(length)

        def do_GET(self) -> None:
            parsed = urlparse(self.path)
            if parsed.path in ("/", "/index.html"):
                html_bytes = PHONE_HTML.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(html_bytes)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(html_bytes)
            elif parsed.path == "/api/status":
                if STATE_JSON.exists():
                    try:
                        data = json.loads(STATE_JSON.read_text(encoding="utf-8"))
                    except Exception:
                        data = {"status": "empty"}
                else:
                    data = {"status": "empty", "vision_dir": str(VISION_DIR)}
                self._send_json(data)
            elif parsed.path == "/api/latest-sheet":
                self._send_file(LATEST_SHEET_JPG, "image/jpeg")
            elif parsed.path == "/api/latest-frame":
                self._send_file(LATEST_JPG, "image/jpeg")
            elif parsed.path == "/api/room-map":
                rmap = load_room_map(ROOM_MAP_JSON)
                if rmap is None:
                    self._send_json({"status": "empty", "path": str(ROOM_MAP_JSON)})
                else:
                    self._send_json(rmap)
            elif parsed.path == "/api/room-sheet":
                self._send_file(ROOM_SHEET_JPG, "image/jpeg")
            else:
                self._send_json({"error": "Not found"}, status=404)

        def do_POST(self) -> None:
            parsed = urlparse(self.path)
            qs = parse_qs(parsed.query)
            try:
                body = self._read_body()
                if parsed.path == "/api/scan/start":
                    payload = json.loads(body.decode("utf-8") or "{}")
                    res = session.start(
                        label=str(payload.get("label", "")),
                        max_frames=int(payload.get("max_frames", 16)),
                        min_sharpness=float(payload.get("min_sharpness", 30.0)),
                        novelty=float(payload.get("novelty_threshold", 0.14)),
                    )
                    self._send_json(res)

                elif parsed.path == "/api/scan/frame":
                    ct = self.headers.get("Content-Type", "")
                    if "json" in ct:
                        payload = json.loads(body.decode("utf-8"))
                        raw = base64.b64decode(payload["image_b64"].split(",")[-1])
                    else:
                        raw = body
                    res = session.add_frame(raw)
                    self._send_json(res)

                elif parsed.path == "/api/scan/finish":
                    payload = json.loads(body.decode("utf-8") or "{}")
                    manifest = session.finish(label=payload.get("label"))
                    self._send_json(manifest)

                elif parsed.path == "/api/snap":
                    label = (qs.get("label") or [""])[0]
                    frame = decode_jpeg_bytes(body)
                    filt = LiveKeyframeFilter(max_frames=1, min_sharpness=0.0)
                    filt.consider(frame, ts_offset_s=0.0, force=True)
                    manifest = save_scan_bundle(
                        filt.finalized_frames(),
                        source="iphone-web",
                        mode="phone_snap",
                        label=label,
                    )
                    self._send_json(manifest)

                elif parsed.path == "/api/measure":
                    label = (qs.get("label") or [""])[0]
                    ref = (qs.get("ref") or ["auto"])[0]
                    frame = decode_jpeg_bytes(body)
                    res = measure_image(frame, ref_mode=ref, label=label, source="iphone-measure")
                    self._send_json(res)

                elif parsed.path == "/api/upload":
                    ct = self.headers.get("Content-Type", "")
                    fields, files = _parse_multipart(ct, body)
                    if not files:
                        self._send_json({"error": "No files uploaded"}, status=400)
                        return
                    label = fields.get("label", "")
                    up_mode = fields.get("mode", "scan")
                    ref = fields.get("ref", "auto")

                    if up_mode == "measure":
                        frame = decode_jpeg_bytes(files[0][2])
                        res = measure_image(frame, ref_mode=ref, label=label, source="iphone-upload-measure")
                        self._send_json(res)
                        return

                    raw_frames: list[tuple[Any, float]] = []
                    for idx, (_field, fname, data) in enumerate(files):
                        ext = Path(fname).suffix.lower()
                        if ext in (".mov", ".mp4", ".m4v", ".webm", ".avi"):
                            with tempfile.NamedTemporaryFile(suffix=ext, delete=True) as tmp:
                                tmp.write(data)
                                tmp.flush()
                                raw_frames.extend(extract_frames_from_video(Path(tmp.name), sample_fps=2.0))
                        else:
                            raw_frames.append((decode_jpeg_bytes(data), float(idx)))

                    if not raw_frames:
                        self._send_json({"error": "Could not decode any frames"}, status=400)
                        return
                    selected, drop_b, drop_d = select_best_keyframes(raw_frames, max_frames=16)
                    manifest = save_scan_bundle(
                        selected,
                        source="iphone-upload",
                        mode="phone_upload",
                        label=label,
                        dropped_blurry=drop_b,
                        dropped_duplicate=drop_d,
                    )
                    self._send_json(manifest)

                elif parsed.path == "/api/room/ingest":
                    ct = self.headers.get("Content-Type", "")
                    fields, files = _parse_multipart(ct, body)
                    if not files:
                        self._send_json({"error": "No room file uploaded"}, status=400)
                        return
                    _field, fname, data = files[0]
                    ext = Path(fname).suffix.lower() or ".usdz"
                    wall_m_raw = fields.get("wall_m", "").strip()
                    wall_m = float(wall_m_raw) if wall_m_raw else None
                    label = fields.get("label", "")
                    room_dir = VISION_DIR / "room_uploads"
                    room_dir.mkdir(parents=True, exist_ok=True)
                    safe_name = f"room_{time.strftime('%Y%m%d_%H%M%S')}{ext}"
                    saved_path = room_dir / safe_name
                    saved_path.write_bytes(data)
                    rmap = ingest_room(saved_path, wall_m=wall_m, label=label)
                    self._send_json(rmap)

                else:
                    self._send_json({"error": "Not found"}, status=404)
            except Exception as exc:
                self._send_json({"error": str(exc)}, status=400)

    return VisionPhoneHandler


def detect_tailscale_dns() -> Optional[str]:
    try:
        out = subprocess.check_output(["tailscale", "status", "--json"], text=True, timeout=3)
        data = json.loads(out)
        dns = (data.get("Self") or {}).get("DNSName", "").rstrip(".")
        return dns or None
    except Exception:
        return None


def detect_lan_ip() -> str:
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        return "127.0.0.1"


def ensure_tailscale_serve(port: int) -> Optional[str]:
    dns = detect_tailscale_dns()
    if not dns:
        return None
    try:
        subprocess.run(
            ["tailscale", "serve", "--bg", f"--https={port}", f"http://127.0.0.1:{port}"],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            timeout=5,
        )
        return f"https://{dns}:{port}"
    except Exception:
        return f"https://{dns}:{port}"


class ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def run_phone_server(
    host: str = "127.0.0.1",
    port: int = DEFAULT_PHONE_PORT,
    configure_tailscale: bool = True,
) -> int:
    VISION_DIR.mkdir(parents=True, exist_ok=True)
    session = ScanSessionState()
    server = ReusableThreadingHTTPServer((host, port), make_handler(session))

    ts_url = ensure_tailscale_serve(port) if configure_tailscale else None
    lan_ip = detect_lan_ip()

    print("Entity Vision Phone Scanner running!", flush=True)
    if ts_url:
        print(f"  iPhone HTTPS (Tailscale): {ts_url}", flush=True)
    print(f"  Local URL:                http://127.0.0.1:{port}", flush=True)
    print(f"  LAN URL (upload mode):    http://{lan_ip}:{port}", flush=True)
    print(f"  Output dir:               {VISION_DIR}", flush=True)

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n[phone] shutting down.", flush=True)
    finally:
        server.server_close()
    return 0
