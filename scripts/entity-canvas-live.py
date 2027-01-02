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
import base64
import io
import json
import math
import os
import queue
import re
import secrets
import struct
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import wave
import webbrowser
import zlib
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
        self.mic_muted_path = cos_dir / "mic_muted"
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
        self._mic_muted: bool = self.mic_muted_path.exists()
        self._artifact_tokens: dict[str, Path] = {}
        self._artifact_paths: dict[str, str] = {}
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

    def _register_artifact(self, raw_path: str) -> tuple[str | None, Path | None]:
        clean = (raw_path or "").strip()
        if not clean:
            return None, None
        try:
            p = Path(clean).expanduser().resolve(strict=False)
        except OSError:
            return None, None
        if not p.is_file() or p.suffix.lower() not in (".html", ".htm"):
            return None, None
        key = str(p)
        with self._lock:
            tok = self._artifact_paths.get(key)
            if tok is not None:
                return tok, p
            tok = secrets.token_urlsafe(24)
            if len(self._artifact_tokens) >= 64:
                oldest_tok = next(iter(self._artifact_tokens))
                oldest_p = self._artifact_tokens.pop(oldest_tok, None)
                if oldest_p is not None:
                    self._artifact_paths.pop(str(oldest_p), None)
            self._artifact_tokens[tok] = p
            self._artifact_paths[key] = tok
            return tok, p

    def resolve_artifact_token(self, token: str) -> Path | None:
        tok = (token or "").strip()
        if not tok:
            return None
        with self._lock:
            p = self._artifact_tokens.get(tok)
        if p is None or not p.is_file():
            return None
        return p

    def _prepare_scene(self, sc: dict[str, Any] | None) -> dict[str, Any] | None:
        if not isinstance(sc, dict):
            return None
        if sc.get("clear") or str(sc.get("mode") or "").lower() == "clear":
            return None
        if str(sc.get("mode") or "").lower() == "artifact":
            raw_path = str(sc.get("path") or sc.get("artifact_path") or "").strip()
            tok, resolved = self._register_artifact(raw_path)
            out = dict(sc)
            out["mode"] = "artifact"
            if tok and resolved is not None:
                out["artifact_token"] = tok
                out["artifact_url"] = f"/api/artifact?token={tok}"
                if not out.get("title"):
                    out["title"] = resolved.stem.replace("_", " ").replace("-", " ").upper()
            else:
                out["artifact_token"] = None
                out["artifact_url"] = None
                out["artifact_error"] = "artifact file not found or unsupported"
            return out
        return sc

    def mount_artifact(
        self,
        path: str | None,
        title: str | None = None,
        beats: list[Any] | None = None,
    ) -> tuple[int, dict[str, Any]]:
        if not path or not str(path).strip():
            try:
                if self.scene_path.exists():
                    self.scene_path.unlink()
            except OSError:
                pass
            self._poll_once()
            return 200, {"ok": True, "mounted": False, "scene": None}
        tok, resolved = self._register_artifact(str(path))
        if not tok or resolved is None:
            return 400, {"ok": False, "error": "artifact must be an existing .html or .htm file"}
        scene: dict[str, Any] = {
            "title": (title or resolved.stem.replace("_", " ").replace("-", " ").upper()).strip(),
            "mode": "artifact",
            "path": str(resolved),
            "_emitted_at_ms": int(time.time() * 1000),
        }
        if isinstance(beats, list) and beats:
            scene["beats"] = beats
        try:
            self.scene_path.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.scene_path.parent / f".{self.scene_path.name}.tmp"
            tmp.write_text(json.dumps(scene, ensure_ascii=False), encoding="utf-8")
            os.replace(tmp, self.scene_path)
        except OSError as e:
            return 500, {"ok": False, "error": f"failed to write scene: {e}"}
        self._poll_once()
        prepared = self._prepare_scene(scene)
        return 200, {
            "ok": True,
            "mounted": True,
            "token": tok,
            "url": f"/api/artifact?token={tok}",
            "scene": prepared,
        }

    def is_mic_muted(self) -> bool:
        return self.mic_muted_path.exists()

    def set_mic_muted(self, muted: bool) -> bool:
        target = bool(muted)
        try:
            self.mic_muted_path.parent.mkdir(parents=True, exist_ok=True)
            if target:
                tmp = self.mic_muted_path.parent / f".{self.mic_muted_path.name}.tmp"
                tmp.write_text("1\n", encoding="utf-8")
                os.replace(tmp, self.mic_muted_path)
            elif self.mic_muted_path.exists():
                self.mic_muted_path.unlink()
        except OSError:
            pass
        self._poll_once()
        return self.is_mic_muted()

    def _poll_once(self, initial: bool = False) -> None:
        changed = False

        # 1. Watch canvas_scene.json
        try:
            st = self.scene_path.stat()
            sig = (st.st_mtime_ns, st.st_size)
            if sig != self._scene_sig:
                sc = _read_json(self.scene_path)
                if sc is not None:
                    self._scene_sig = sig
                    self._scene = self._prepare_scene(sc)
                    self._scene_mtime_ms = int(sc.get("_emitted_at_ms") or (st.st_mtime * 1000))
                    changed = True
        except OSError:
            if self._scene is not None or self._scene_sig is not None:
                self._scene_sig = None
                self._scene = None
                self._scene_mtime_ms = 0
                changed = True

        # 1b. Watch ~/.entity/cos/mic_muted global room-mic flag
        cur_muted = self.mic_muted_path.exists()
        if cur_muted != self._mic_muted:
            self._mic_muted = cur_muted
            changed = True

        # 2. Watch tts_sync.json (ONE source of truth for speech & clock)
        try:
            st = self.tts_path.stat()
            sig = (st.st_mtime_ns, st.st_size)
            if sig != self._tts_sig:
                sync = _read_json(self.tts_path)
                if sync is not None:
                    self._tts_sig = sig
                    if not is_filler_ack(sync):
                        tid = sync.get("turn_id")
                        state = str(sync.get("state") or "idle").lower()
                        # Clear stale procedural/declarative scene if a new non-ack spoken turn begins without a fresh scene
                        # (keep mounted GPU artifacts pinned until explicitly replaced or cleared)
                        if (
                            tid is not None
                            and tid != self._active_turn_id
                            and state == "speaking"
                        ):
                            self._active_turn_id = tid
                            started = int(sync.get("started_at_ms") or 0)
                            if (
                                self._scene is not None
                                and str(self._scene.get("mode") or "").lower() != "artifact"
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
                up = _read_json(self.partial_path)
                if up is not None:
                    self._partial_sig = sig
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
                "mic_muted": self._mic_muted,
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
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover">
<meta name="apple-mobile-web-app-capable" content="yes">
<meta name="mobile-web-app-capable" content="yes">
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent">
<meta name="apple-mobile-web-app-title" content="Entity">
<meta name="theme-color" content="#05070b">
<link rel="manifest" href="/manifest.json">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<link rel="icon" type="image/svg+xml" href="/icon.svg">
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
  width: 100vw; height: 100vh; height: 100dvh; overflow: hidden;
  background: var(--bg); color: var(--ink);
  font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", "Inter", system-ui, sans-serif;
  -webkit-font-smoothing: antialiased;
  -webkit-tap-highlight-color: transparent;
  touch-action: manipulation;
  user-select: none;
}
#stage { position: fixed; inset: 0; width: 100vw; height: 100vh; height: 100dvh; display: block; cursor: crosshair; touch-action: none; transition: opacity 180ms ease; }
#artifact-frame {
  position: fixed; top: 0; left: 0; right: 0;
  bottom: calc(var(--artifact-dock-h, 68px) + env(safe-area-inset-bottom, 0px));
  width: 100vw;
  height: calc(100vh - var(--artifact-dock-h, 68px) - env(safe-area-inset-bottom, 0px));
  height: calc(100dvh - var(--artifact-dock-h, 68px) - env(safe-area-inset-bottom, 0px));
  border: 0; outline: 0; margin: 0; padding: 0;
  background: var(--bg);
  display: none; z-index: 2; touch-action: none;
}
#artifact-frame.active { display: block; }
body.artifact-mode #stage { opacity: 0; pointer-events: none; }
body.artifact-mode #topbar { display: none; }
body.artifact-mode #hud {
  position: fixed; left: 0; right: 0; bottom: 0;
  height: calc(var(--artifact-dock-h, 68px) + env(safe-area-inset-bottom, 0px));
  min-height: 0;
  background: #05070b;
  border-top: 1px solid rgba(180, 204, 228, 0.10);
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  padding: 6px max(116px, env(safe-area-inset-right, 0px)) calc(6px + env(safe-area-inset-bottom, 0px)) max(116px, env(safe-area-inset-left, 0px));
  pointer-events: none; z-index: 15;
}
body.artifact-mode #you-ribbon {
  min-height: 16px; line-height: 16px; max-width: 100%;
  font-size: 11px; margin-bottom: 2px;
}
body.artifact-mode #caption {
  min-height: 22px; max-width: 100%;
  font-size: clamp(13px, 1.15vw, 16px); line-height: 1.3;
  gap: 3px 6px; padding: 0;
  overflow: hidden; max-height: 40px;
}
body.artifact-mode #corner-dock {
  right: max(16px, env(safe-area-inset-right, 0px));
  bottom: calc(16px + env(safe-area-inset-bottom, 0px));
}
body.client-desktop #btn-mic { display: none; }
body.client-mobile #btn-room-mute { display: none; }
#toast {
  position: fixed; top: 56px; right: 28px; z-index: 20; pointer-events: none;
  font-size: 11px; letter-spacing: 0.14em; text-transform: uppercase; font-weight: 600;
  padding: 6px 12px; border-radius: 999px;
  background: rgba(12, 18, 28, 0.9); border: 1px solid rgba(88, 196, 221, 0.45);
  color: var(--cyan); opacity: 0; transform: translateY(-4px);
  transition: opacity 160ms ease, transform 160ms ease;
}
#toast.show { opacity: 1; transform: translateY(0); }
#debug-layer {
  position: fixed; top: 56px; left: 28px; z-index: 25; max-width: min(560px, 84vw);
  display: none; padding: 10px 14px; border-radius: 10px;
  background: rgba(8, 13, 22, 0.92); border: 1px solid rgba(88, 196, 221, 0.28);
  font: 500 11px/1.5 ui-monospace, SFMono-Regular, monospace; color: rgba(215, 232, 248, 0.84);
  pointer-events: none; backdrop-filter: blur(8px);
}
#debug-layer.open { display: block; }
#debug-layer .dbg-err {
  margin-top: 6px; padding: 5px 8px; border-radius: 6px;
  background: rgba(240, 108, 100, 0.14); border: 1px solid rgba(240, 108, 100, 0.52);
  color: #f06c64; white-space: pre-wrap; word-break: break-word;
}
#topbar {
  position: fixed; top: 0; left: 0; right: 0;
  min-height: calc(48px + env(safe-area-inset-top, 0px));
  display: flex; align-items: center; justify-content: space-between;
  padding: env(safe-area-inset-top, 0px) max(24px, env(safe-area-inset-right, 0px)) 0 max(24px, env(safe-area-inset-left, 0px));
  pointer-events: none; z-index: 10;
}
#phase {
  display: flex; align-items: center; gap: 12px; min-width: 0;
  font-size: 11px; letter-spacing: 0.16em; text-transform: uppercase;
  color: rgba(205, 224, 244, 0.56); font-weight: 500;
}
#phase-title {
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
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
  height: auto; min-height: 116px;
  display: flex; flex-direction: column; align-items: center; justify-content: flex-end;
  padding: 20px max(48px, env(safe-area-inset-right, 0px)) calc(34px + env(safe-area-inset-bottom, 0px)) max(48px, env(safe-area-inset-left, 0px));
  pointer-events: none; z-index: 10;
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
  min-height: 38px; max-width: min(1080px, 88vw);
  display: flex; flex-wrap: wrap; align-items: baseline; justify-content: center;
  gap: 5px 8px; text-align: center; padding: 4px 0 6px;
  font-size: clamp(18px, 1.45vw, 22px); line-height: 1.5; font-weight: 500;
}
.w {
  position: relative; display: inline-block;
  color: rgba(195, 214, 234, 0.30);
  transform: translate3d(0, 0, 0) scale(1);
  transition: transform 130ms cubic-bezier(0.22, 1, 0.36, 1), color 90ms ease, text-shadow 90ms ease;
  will-change: transform, color;
}
.w::after {
  content: ""; position: absolute; left: 0; right: 0; bottom: -3px; height: 2px; border-radius: 2px;
  background: transparent; transform: scaleX(0); transform-origin: center;
  transition: transform 130ms cubic-bezier(0.22, 1, 0.36, 1), background-color 90ms ease;
}
.w.spoken { color: rgba(232, 241, 250, 0.84); }
.w.active {
  color: #ffffff;
  transform: translate3d(0, -2.5px, 0) scale(1.045);
  text-shadow: 0 0 18px rgba(88, 196, 221, 0.88), 0 0 4px rgba(88, 196, 221, 0.92);
}
.w.active::after {
  background: var(--cyan);
  box-shadow: 0 0 10px rgba(88, 196, 221, 0.85);
  transform: scaleX(1);
}
.w.frozen {
  color: #ffffff;
  transform: translate3d(0, -2px, 0) scale(1.03);
  text-shadow: 0 0 18px rgba(240, 108, 100, 0.92);
}
.w.frozen::after {
  background: var(--coral);
  box-shadow: 0 0 10px rgba(240, 108, 100, 0.85);
  transform: scaleX(1);
}
/* Whisper-quiet corner dock (mic + discreet collapsed chat pill) */
#corner-dock {
  position: fixed;
  right: max(18px, env(safe-area-inset-right, 0px));
  bottom: calc(14px + env(safe-area-inset-bottom, 0px));
  z-index: 30;
  display: flex; align-items: center; gap: 8px;
  transition: opacity 180ms ease, transform 180ms ease;
}
#corner-dock.hidden {
  opacity: 0; transform: translateY(8px) scale(0.92); pointer-events: none;
}
.dock-btn {
  position: relative;
  width: 36px; height: 36px; border-radius: 999px;
  border: 1px solid rgba(180, 204, 228, 0.14);
  background: rgba(10, 15, 24, 0.56);
  color: rgba(195, 214, 234, 0.56);
  display: flex; align-items: center; justify-content: center;
  cursor: pointer; outline: none; padding: 0;
  backdrop-filter: blur(10px); -webkit-backdrop-filter: blur(10px);
  transition: border-color 160ms ease, color 160ms ease, background 160ms ease, transform 120ms ease, box-shadow 180ms ease;
}
.dock-btn:hover {
  border-color: rgba(88, 196, 221, 0.42);
  color: rgba(232, 241, 250, 0.9);
  background: rgba(12, 20, 32, 0.78);
}
.dock-btn:active { transform: scale(0.93); }
.dock-btn svg { width: 16px; height: 16px; stroke: currentColor; fill: none; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
#btn-mic.listening {
  color: var(--sage);
  border-color: rgba(107, 212, 144, 0.62);
  background: rgba(12, 30, 22, 0.78);
  box-shadow: 0 0 calc(10px + var(--mic-rms, 0) * 26px) rgba(107, 212, 144, 0.45);
}
#btn-mic.thinking {
  color: var(--gold);
  border-color: rgba(240, 196, 81, 0.58);
  background: rgba(32, 26, 12, 0.78);
  box-shadow: 0 0 14px rgba(240, 196, 81, 0.35);
}
#btn-mic.speaking {
  color: var(--cyan);
  border-color: rgba(88, 196, 221, 0.68);
  background: rgba(10, 26, 36, 0.82);
  box-shadow: 0 0 16px rgba(88, 196, 221, 0.48);
}
#btn-room-mute {
  color: rgba(107, 212, 144, 0.82);
  border-color: rgba(107, 212, 144, 0.34);
  background: rgba(10, 22, 18, 0.68);
}
#btn-room-mute:hover {
  color: var(--sage);
  border-color: rgba(107, 212, 144, 0.62);
  background: rgba(12, 30, 22, 0.82);
}
#btn-room-mute.muted {
  color: var(--coral);
  border-color: rgba(240, 108, 100, 0.68);
  background: rgba(42, 14, 16, 0.86);
  box-shadow: 0 0 14px rgba(240, 108, 100, 0.38);
}
/* Sleek 1-line translucent collapsible chat bar */
#chat-bar {
  position: fixed;
  left: 50%;
  bottom: calc(14px + env(safe-area-inset-bottom, 0px) + var(--kb-offset, 0px));
  transform: translate(-50%, 14px) scale(0.97);
  width: min(500px, calc(100vw - 24px));
  z-index: 35;
  display: flex; align-items: center; gap: 6px;
  padding: 5px 6px 5px 14px;
  border-radius: 999px;
  background: rgba(9, 14, 23, 0.88);
  border: 1px solid rgba(88, 196, 221, 0.28);
  box-shadow: 0 10px 32px rgba(0, 0, 0, 0.55);
  backdrop-filter: blur(18px); -webkit-backdrop-filter: blur(18px);
  opacity: 0; pointer-events: none;
  transition: opacity 180ms ease, transform 200ms cubic-bezier(0.22, 1, 0.36, 1), bottom 120ms ease;
}
#chat-bar.open {
  opacity: 1; transform: translate(-50%, 0) scale(1); pointer-events: auto;
}
#chat-input {
  flex: 1; min-width: 0; border: 0; outline: none; background: transparent;
  color: var(--ink); font-family: inherit; font-size: 16px; line-height: 1.35;
  padding: 6px 4px; caret-color: var(--cyan); user-select: text; -webkit-user-select: text;
}
#chat-input::placeholder { color: rgba(185, 206, 228, 0.38); }
.chat-act {
  width: 30px; height: 30px; flex: 0 0 30px; border-radius: 999px;
  border: 1px solid transparent; background: transparent;
  color: rgba(195, 214, 234, 0.62);
  display: flex; align-items: center; justify-content: center;
  cursor: pointer; padding: 0; outline: none;
  transition: background 140ms ease, color 140ms ease, border-color 140ms ease;
}
.chat-act svg { width: 15px; height: 15px; stroke: currentColor; fill: none; stroke-width: 1.9; stroke-linecap: round; stroke-linejoin: round; }
.chat-act:hover { color: var(--ink); background: rgba(255, 255, 255, 0.06); }
#chat-mute.muted { color: rgba(195, 214, 234, 0.45); }
#chat-mute.unmuted { color: var(--cyan); border-color: rgba(88, 196, 221, 0.32); background: rgba(88, 196, 221, 0.12); }
#chat-send {
  background: rgba(88, 196, 221, 0.18);
  border-color: rgba(88, 196, 221, 0.42);
  color: var(--cyan);
}
#chat-send:hover { background: rgba(88, 196, 221, 0.3); color: #ffffff; }
#chat-send:disabled { opacity: 0.35; cursor: default; }
@media (max-width: 640px) {
  #topbar {
    padding: env(safe-area-inset-top, 0px) max(16px, env(safe-area-inset-right, 0px)) 0 max(16px, env(safe-area-inset-left, 0px));
  }
  #phase { font-size: 10px; letter-spacing: 0.11em; gap: 8px; max-width: 68vw; }
  #state-pill { font-size: 9px; letter-spacing: 0.14em; padding: 4px 9px; }
  #toast { top: calc(50px + env(safe-area-inset-top, 0px)); right: 16px; font-size: 10px; }
  #hud {
    min-height: 104px;
    padding: 14px max(18px, env(safe-area-inset-right, 0px)) calc(58px + env(safe-area-inset-bottom, 0px)) max(18px, env(safe-area-inset-left, 0px));
  }
  #you-ribbon { font-size: 11px; max-width: 90vw; margin-bottom: 6px; }
  #caption { font-size: clamp(15px, 4.1vw, 19px); line-height: 1.42; gap: 3px 6px; max-width: 92vw; }
  #corner-dock {
    right: max(14px, env(safe-area-inset-right, 0px));
    bottom: calc(12px + env(safe-area-inset-bottom, 0px));
  }
  body.artifact-mode #hud {
    align-items: flex-start;
    padding: 6px max(106px, env(safe-area-inset-right, 0px)) calc(6px + env(safe-area-inset-bottom, 0px)) max(14px, env(safe-area-inset-left, 0px));
  }
  body.artifact-mode #caption {
    justify-content: flex-start; text-align: left;
    font-size: 13px; line-height: 1.28;
  }
  body.artifact-mode #corner-dock {
    right: max(12px, env(safe-area-inset-right, 0px));
    bottom: calc(16px + env(safe-area-inset-bottom, 0px));
  }
}
@media (max-height: 500px) and (orientation: landscape) {
  #hud {
    min-height: 82px;
    padding: 10px max(72px, env(safe-area-inset-right, 0px)) calc(14px + env(safe-area-inset-bottom, 0px)) max(24px, env(safe-area-inset-left, 0px));
  }
  #caption { font-size: clamp(14px, 2.4vw, 18px); line-height: 1.35; }
}
</style>
</head>
<body>
<canvas id="stage"></canvas>
<iframe id="artifact-frame" sandbox="allow-scripts allow-same-origin" allow="accelerometer; gyroscope; xr-spatial-tracking; fullscreen" title="Entity GPU Viewport"></iframe>
<div id="toast"></div>
<div id="debug-layer"></div>
<div id="topbar">
  <div id="phase"><span id="phase-title">ENTITY · LIVE CANVAS</span><div id="beats"></div></div>
  <div id="state-pill" data-state="IDLE">IDLE</div>
</div>
<div id="hud">
  <div id="you-ribbon"><b>YOU</b><span id="you-text"></span></div>
  <div id="caption"></div>
</div>
<div id="corner-dock" aria-label="Voice and discreet chat controls">
  <button id="btn-room-mute" class="dock-btn" type="button" title="Mute room mic (M)" aria-label="Toggle room mic mute" aria-pressed="false">
    <svg id="room-mute-svg" viewBox="0 0 24 24"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/></svg>
  </button>
  <button id="btn-chat" class="dock-btn" type="button" title="Message Entity" aria-label="Open discreet chat">
    <svg viewBox="0 0 24 24"><path d="M21 12a8 8 0 0 1-11.7 7.1L4 20l1.1-4.8A8 8 0 1 1 21 12z"/></svg>
  </button>
  <button id="btn-mic" class="dock-btn" type="button" title="Hands-free voice" aria-label="Toggle voice mode">
    <svg viewBox="0 0 24 24"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18v3"/></svg>
  </button>
</div>
<form id="chat-bar" autocomplete="off">
  <input id="chat-input" type="text" enterkeyhint="send" placeholder="Message Entity…" aria-label="Message Entity">
  <button id="chat-mute" class="chat-act muted" type="button" title="Silent replies (no audio)" aria-label="Toggle reply audio">
    <svg id="chat-mute-svg" viewBox="0 0 24 24"><path d="M11 5L6 9H2v6h4l5 4V5z"/><line x1="22" y1="9" x2="16" y2="15"/><line x1="16" y1="9" x2="22" y2="15"/></svg>
  </button>
  <button id="chat-send" class="chat-act" type="submit" title="Send" aria-label="Send message">
    <svg viewBox="0 0 24 24"><path d="M12 19V5"/><path d="M6 11l6-6 6 6"/></svg>
  </button>
  <button id="chat-close" class="chat-act" type="button" title="Collapse" aria-label="Collapse chat">
    <svg viewBox="0 0 24 24"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
  </button>
</form>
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
  const safeNum = (v, fb = 0) => {
    const n = Number(v);
    return Number.isFinite(n) ? n : fb;
  };
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const col = c => PALETTE[String(c || '').toLowerCase()] || (typeof c === 'string' && c.startsWith('#') ? c : PALETTE.cyan);
  function colAlpha(c, a) {
    const base = col(c);
    if (a === undefined || a === null || a >= 1) return base;
    const alpha = clamp(Number(a), 0, 1);
    if (base.startsWith('#') && base.length === 7) {
      const r = parseInt(base.slice(1, 3), 16);
      const g = parseInt(base.slice(3, 5), 16);
      const b = parseInt(base.slice(5, 7), 16);
      return `rgba(${r},${g},${b},${alpha})`;
    }
    return base;
  }
  function easeVal(t, kind = 'outCubic') {
    const u = clamp(safeNum(t, 0), 0, 1);
    switch (kind) {
      case 'linear': return u;
      case 'inOutQuad': return u < 0.5 ? 2 * u * u : 1 - Math.pow(-2 * u + 2, 2) / 2;
      case 'inOutCubic': return u < 0.5 ? 4 * u * u * u : 1 - Math.pow(-2 * u + 2, 3) / 2;
      case 'outExpo': return u === 1 ? 1 : 1 - Math.pow(2, -10 * u);
      case 'outBack': { const c1 = 1.70158, c3 = c1 + 1; return 1 + c3 * Math.pow(u - 1, 3) + c1 * Math.pow(u - 1, 2); }
      case 'smooth': return u * u * (3 - 2 * u);
      default: return 1 - Math.pow(1 - u, 3);
    }
  }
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
    beatDrawFns: [],
    prevDrawFn: null,
    prevDrawBeat: 0,
    beatTransStart: 0,
    drawState: {},
    drawSprings: new Map(),
    drawSwarms: new Map(),
    drawError: null,
    drawErrLogged: false,
    debugOpen: false,
    fps: 60,
    manualFreeze: false,
    artifactUrl: null,
    micMuted: false,
    domWrites: 0,
  };

  const canvas = document.getElementById('stage');
  const ctx = canvas.getContext('2d');
  const elArtifactFrame = document.getElementById('artifact-frame');
  const elBtnRoomMute = document.getElementById('btn-room-mute');
  const elRoomMuteSvg = document.getElementById('room-mute-svg');

  function syncClientModeClass() {
    const host = (window.location && window.location.hostname) || '';
    const isLocalHost = host === '127.0.0.1' || host === 'localhost' || host === '::1';
    const isTouchNarrow = Boolean(
      (window.matchMedia && window.matchMedia('(pointer: coarse)').matches) ||
      window.innerWidth <= 640
    );
    const isMobile = !isLocalHost || isTouchNarrow;
    document.body.classList.toggle('client-mobile', isMobile);
    document.body.classList.toggle('client-desktop', !isMobile);
  }
  syncClientModeClass();
  window.addEventListener('resize', syncClientModeClass);
  const elToast = document.getElementById('toast');
  const elDebug = document.getElementById('debug-layer');
  const elTitle = document.getElementById('phase-title');
  const elBeats = document.getElementById('beats');
  const elPill = document.getElementById('state-pill');
  const elHud = document.getElementById('hud');
  const elYou = document.getElementById('you-ribbon');
  const elYouText = document.getElementById('you-text');
  const elCap = document.getElementById('caption');

  let W = 0, H = 0, DPR = 1, toastTimer = null;
  const morphCache = new Map();
  let lastPlacedRects = [];
  const INTERACT = { hoverX: null, hoverY: null, down: false, dragging: false, dragStartX: 0, dragStartPhase: 0, phaseOffset: 0, lastPlot: null, lastCurves: [] };

  function showToast(msg) {
    elToast.textContent = msg;
    elToast.classList.add('show');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => elToast.classList.remove('show'), 1500);
  }

  function resize() {
    const nextDpr = Math.min(2, window.devicePixelRatio || 1);
    const nextW = Math.max(320, window.innerWidth || 1280);
    const nextH = Math.max(240, window.innerHeight || 720);
    if (nextDpr === DPR && nextW === W && nextH === H && canvas.width === Math.round(nextW * nextDpr)) return;
    DPR = nextDpr; W = nextW; H = nextH;
    canvas.width = Math.round(W * DPR); canvas.height = Math.round(H * DPR);
    ctx.setTransform(DPR, 0, 0, DPR, 0, 0);
  }
  window.addEventListener('resize', resize);
  resize();

  const SVG_ROOM_LIVE = '<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="22"/>';
  const SVG_ROOM_MUTED = '<line x1="2" y1="2" x2="22" y2="22"/><path d="M18.89 13.23A7.12 7.12 0 0 0 19 12v-2"/><path d="M5 10v2a7 7 0 0 0 12 5"/><path d="M15 9.34V5a3 3 0 0 0-5.68-1.33"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12"/><line x1="12" y1="19" x2="12" y2="22"/>';

  function postArtifactEvent(type, extra = {}) {
    if (!SM.artifactUrl || !elArtifactFrame || !elArtifactFrame.contentWindow) return;
    try {
      elArtifactFrame.contentWindow.postMessage(
        Object.assign({
          source: 'entity-canvas',
          type,
          state: SM.state,
          frozen: SM.state === 'FROZEN',
          beat: SM.beatIdx,
          progress: SM.speechProgress,
          micMuted: SM.micMuted,
        }, extra),
        window.location.origin
      );
    } catch (_) {}
  }

  function syncArtifactViewport(sc) {
    const isArt = Boolean(sc && String(sc.mode || '').toLowerCase() === 'artifact' && sc.artifact_url);
    const nextUrl = isArt ? String(sc.artifact_url) : null;
    if (nextUrl === SM.artifactUrl) return;
    SM.artifactUrl = nextUrl;
    if (nextUrl && elArtifactFrame) {
      elArtifactFrame.src = nextUrl;
      elArtifactFrame.classList.add('active');
      document.body.classList.add('artifact-mode');
    } else if (elArtifactFrame) {
      elArtifactFrame.classList.remove('active');
      document.body.classList.remove('artifact-mode');
      elArtifactFrame.removeAttribute('src');
    }
    SM.domWrites++;
  }

  if (elArtifactFrame) {
    elArtifactFrame.addEventListener('load', () => {
      if (!SM.artifactUrl) return;
      postArtifactEvent('entity:ready');
      try {
        const cw = elArtifactFrame.contentWindow;
        if (cw && cw.document) {
          cw.document.addEventListener('keydown', e => {
            const tag = e.target && e.target.tagName ? e.target.tagName.toUpperCase() : '';
            if (tag === 'INPUT' || tag === 'TEXTAREA' || (e.target && e.target.isContentEditable)) return;
            if ((e.key === 'm' || e.key === 'M') && !e.metaKey && !e.ctrlKey && !e.altKey) {
              e.preventDefault();
              toggleRoomMicMute();
            }
          });
        }
      } catch (_) {}
    });
  }

  function syncRoomMuteUI(muted) {
    SM.micMuted = Boolean(muted);
    if (!elBtnRoomMute) return;
    elBtnRoomMute.classList.toggle('muted', SM.micMuted);
    elBtnRoomMute.setAttribute('aria-pressed', SM.micMuted ? 'true' : 'false');
    elBtnRoomMute.title = SM.micMuted ? 'Room mic muted — click or press M to resume' : 'Mute room mic (M)';
    if (elRoomMuteSvg) elRoomMuteSvg.innerHTML = SM.micMuted ? SVG_ROOM_MUTED : SVG_ROOM_LIVE;
  }

  async function toggleRoomMicMute(explicit) {
    const nextMuted = typeof explicit === 'boolean' ? explicit : !SM.micMuted;
    syncRoomMuteUI(nextMuted);
    showToast(nextMuted ? 'ROOM MIC MUTED' : 'ROOM MIC LIVE');
    postArtifactEvent('entity:mic', { micMuted: nextMuted });
    try {
      const resp = await fetch('/api/mic/mute', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ muted: nextMuted }),
      });
      const data = await resp.json();
      if (data && typeof data.muted === 'boolean') {
        syncRoomMuteUI(data.muted);
      }
    } catch (_) {}
  }

  if (elBtnRoomMute) {
    elBtnRoomMute.addEventListener('click', () => toggleRoomMicMute());
  }

  function setStateBadge(next) {
    if (SM.state === next) return;
    const prev = SM.state;
    SM.state = next;
    elPill.dataset.state = next;
    elPill.textContent = next;
    document.body.classList.toggle('entity-active', next !== 'IDLE');
    SM.domWrites++;
    postArtifactEvent('entity:state', { prevState: prev });
    if (next === 'FROZEN' && prev !== 'FROZEN') postArtifactEvent('entity:pause');
    else if (prev === 'FROZEN' && next !== 'FROZEN') postArtifactEvent('entity:resume');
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
    if (Array.isArray(wt) && wt.length > 0) {
      let wtIdx = -1;
      const firstStart = safeNum(wt[0] && wt[0][1], 0);
      if (playedMs < firstStart) {
        wtIdx = 0;
      } else {
        for (let i = 0; i < wt.length; i++) {
          const s = safeNum(wt[i] && wt[i][1], 0);
          const e = Math.max(s, safeNum(wt[i] && wt[i][2], s + 1));
          if (playedMs >= s && playedMs < e) { wtIdx = i; break; }
          if (i + 1 < wt.length) {
            const nextS = safeNum(wt[i + 1] && wt[i + 1][1], e);
            if (playedMs >= e && playedMs < nextS) { wtIdx = i; break; }
          }
        }
        if (wtIdx < 0) wtIdx = wt.length - 1;
      }
      if (wt.length === SM.words.length) return wtIdx;
      // Graceful proportional mapping when punctuation tokenization differs by 1-2 tokens
      const mapped = Math.floor((wtIdx / Math.max(1, wt.length)) * SM.words.length);
      return clamp(mapped, 0, SM.words.length - 1);
    }
    const frac = clamp(playedMs / Math.max(1, durMs), 0, 1);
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

  const SANDBOX_SHADOWS = [
    'window', 'document', 'globalThis', 'self', 'top', 'parent', 'frames',
    'fetch', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'navigator', 'location',
    'localStorage', 'sessionStorage', 'indexedDB', 'cookieStore', 'eval', 'Function',
    'setTimeout', 'setInterval', 'alert', 'confirm', 'prompt', 'open', 'importScripts',
  ];
  const SANDBOX_UNDEFS = new Array(SANDBOX_SHADOWS.length).fill(undefined);

  function compileSandboxedDraw(code) {
    if (typeof code !== 'string' || !code.trim()) return { fn: null, err: null };
    try {
      const factory = new Function(
        ...SANDBOX_SHADOWS,
        `return function(V, t, beat, p) {\n'use strict';\n${code}\n};`
      );
      const fn = factory(...SANDBOX_UNDEFS);
      return { fn, err: null };
    } catch (err) {
      return { fn: null, err: `Compile error: ${err && err.message ? err.message : String(err)}` };
    }
  }

  function hasProceduralScene(sc) {
    if (!sc || typeof sc !== 'object') return false;
    if (sc.mode === 'code') return true;
    if (typeof sc.draw === 'string' && sc.draw.trim()) return true;
    if (Array.isArray(sc.beats) && sc.beats.some(b => b && typeof b === 'object' && typeof b.draw === 'string' && b.draw.trim())) {
      return true;
    }
    return false;
  }

  function compileSceneDraw(sc) {
    SM.drawFn = null;
    SM.beatDrawFns = [];
    SM.prevDrawFn = null;
    SM.prevDrawBeat = 0;
    SM.drawState = {};
    SM.drawSprings.clear();
    SM.drawSwarms.clear();
    SM.drawError = null;
    SM.drawErrLogged = false;
    SM.beatStartSim = SM.simTime;
    SM.beatTransStart = SM.simTime;
    if (!sc || typeof sc !== 'object') return;
    if (typeof sc.draw === 'string' && sc.draw.trim()) {
      const res = compileSandboxedDraw(sc.draw);
      SM.drawFn = res.fn;
      if (res.err) {
        SM.drawError = res.err;
        SM.drawErrLogged = true;
      }
    }
    if (Array.isArray(sc.beats)) {
      SM.beatDrawFns = sc.beats.map((b, idx) => {
        if (b && typeof b === 'object' && typeof b.draw === 'string' && b.draw.trim()) {
          const res = compileSandboxedDraw(b.draw);
          if (res.err && !SM.drawError) {
            SM.drawError = `Beat ${idx} ${res.err}`;
            SM.drawErrLogged = true;
          }
          return res.fn;
        }
        return null;
      });
    }
  }

  function refreshDebugLayer() {
    if (!elDebug || !SM.debugOpen) return;
    const mode = SM.artifactUrl ? 'artifact (GPU)' : (hasProceduralScene(SM.scene) ? 'procedural (V)' : (SM.scene ? 'declarative' : 'ambient'));
    const lines = [
      `STATE ${SM.state} · BEAT ${SM.beatIdx} · MODE ${mode} · MIC ${SM.micMuted ? 'MUTED' : 'LIVE'} · ${Math.round(SM.fps)} FPS`,
      `SIM t=${SM.simTime.toFixed(2)}s · SPRINGS=${SM.drawSprings.size} · SWARMS=${SM.drawSwarms.size} · RECTS=${lastPlacedRects.length}`,
    ];
    let html = lines.join('<br>');
    if (SM.drawError) {
      const safeErr = String(SM.drawError).replace(/[&<>]/g, ch => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[ch]));
      html += `<div class="dbg-err">SANDBOX ERROR · ${safeErr}</div>`;
    }
    elDebug.innerHTML = html;
  }

  function applySnapshot(msg) {
    if (!msg || typeof msg !== 'object') return;
    if (msg.build_id) {
      if (SM.buildId && SM.buildId !== msg.build_id) { window.location.reload(); return; }
      SM.buildId = msg.build_id;
    }

    if (typeof msg.mic_muted === 'boolean' && msg.mic_muted !== SM.micMuted) {
      syncRoomMuteUI(msg.mic_muted);
    }

    // 1. Live streaming user speech (user_partial.json) + final heard ribbon
    const up = msg.user_partial;
    const upSpeaking = Boolean(up && up.speaking) && !SM.micMuted;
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
      syncArtifactViewport(SM.scene);
      compileSceneDraw(SM.scene);
      updateBeatDots();
    }

    // 3. Speech / Audio Clock (ONE source of truth, hard filler ack guard)
    if (typeof MOBILE !== 'undefined' && (MOBILE.playing || MOBILE.thinking)) return;
    const sync = msg.sync;
    if (!sync || isFiller(sync)) return;

    const wtLen = Array.isArray(sync.word_timings) ? sync.word_timings.length : 0;
    const sig = `${sync.turn_id}|${sync.chunk_idx}|${sync.played_ms}|${sync.audio_duration_ms}|${sync.state}|${sync.chunk_text}|${wtLen}`;
    if (sig === SM.lastSyncSig) return;
    SM.lastSyncSig = sig;

    const prevState = SM.state;
    const rawState = String(sync.state || 'idle').toLowerCase();
    const tid = sync.turn_id ?? 0;
    const cidx = safeNum(sync.chunk_idx, 0);
    const ctext = String(sync.chunk_text || '');
    const rawPlayedMs = Math.max(0, safeNum(sync.played_ms, 0));
    const durMs = Math.max(1, safeNum(sync.audio_duration_ms, 1));
    // Compensate for bounded file/SSE delivery lag when speaking
    const updatedAtMs = safeNum(sync.updated_at_ms, 0);
    const deliveryLagMs = (rawState === 'speaking' && updatedAtMs > 0)
      ? clamp(Date.now() - updatedAtMs, 0, 500)
      : 0;
    const playedMs = Math.min(durMs, rawPlayedMs + deliveryLagMs);
    const sameChunk = (tid === SM.turnId && cidx === SM.chunkIdx && ctext === SM.chunkText);
    const enteringSpeaking = (rawState === 'speaking' && prevState !== 'SPEAKING');
    const clockRestarted = (rawState === 'speaking' && rawPlayedMs + 250 < SM.anchorPlayedMs);
    const nowPerf = performance.now();

    if (!sameChunk || enteringSpeaking || clockRestarted) {
      SM.turnId = tid;
      SM.chunkIdx = cidx;
      SM.wordIdx = -1;
      SM.wordTimings = Array.isArray(sync.word_timings) && sync.word_timings.length ? sync.word_timings : null;
      SM.anchorPlayedMs = playedMs;
      SM.anchorDurationMs = durMs;
      SM.anchorPerfMs = nowPerf;
      if (!sameChunk) rebuildCaptionDOM(ctext);
    } else {
      if (Array.isArray(sync.word_timings) && sync.word_timings.length) {
        SM.wordTimings = sync.word_timings;
      }
      // Always accept streaming duration growth
      if (durMs > SM.anchorDurationMs) SM.anchorDurationMs = durMs;
      // Smooth monotonic clock resync without backwards micro-stalls
      const curEst = Math.min(SM.anchorDurationMs, SM.anchorPlayedMs + Math.max(0, nowPerf - SM.anchorPerfMs));
      if (playedMs >= curEst) {
        SM.anchorPlayedMs = playedMs;
        SM.anchorDurationMs = Math.max(SM.anchorDurationMs, durMs);
        SM.anchorPerfMs = nowPerf;
      } else if (curEst - playedMs > 260 && rawState === 'speaking') {
        // Large genuine drift: softly re-anchor halfway to avoid visible jump or stall
        SM.anchorPlayedMs = playedMs + (curEst - playedMs) * 0.45;
        SM.anchorDurationMs = Math.max(SM.anchorDurationMs, durMs);
        SM.anchorPerfMs = nowPerf;
      }
    }

    if (SM.scene && Array.isArray(SM.scene.beats) && SM.scene.beats.length) {
      const nextBeat = Math.max(0, Math.min(SM.scene.beats.length - 1, cidx));
      if (nextBeat !== SM.beatIdx) {
        const outgoing = SM.beatDrawFns[SM.beatIdx] || null;
        if (outgoing) {
          SM.prevDrawFn = outgoing;
          SM.prevDrawBeat = SM.beatIdx;
          SM.beatTransStart = SM.simTime;
        }
        SM.beatIdx = nextBeat;
        SM.beatStartSim = SM.simTime;
        updateBeatDots();
        const curBeat = SM.scene.beats[nextBeat];
        const beatTitle = typeof curBeat === 'string' ? curBeat : (curBeat && curBeat.title ? String(curBeat.title) : '');
        postArtifactEvent('entity:beat', { beat: nextBeat, total: SM.scene.beats.length, title: beatTitle });
      }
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
    const tag = e.target && e.target.tagName ? e.target.tagName.toUpperCase() : '';
    if (tag === 'INPUT' || tag === 'TEXTAREA' || (e.target && e.target.isContentEditable)) {
      if (e.key === 'Escape' && typeof window.__ENTITY_CLOSE_CHAT__ === 'function') {
        window.__ENTITY_CLOSE_CHAT__();
      }
      return;
    }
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
    } else if (e.key === 'd' || e.key === 'D') {
      SM.debugOpen = !SM.debugOpen;
      if (elDebug) {
        elDebug.classList.toggle('open', SM.debugOpen);
        if (SM.debugOpen) refreshDebugLayer();
      }
    } else if ((e.key === 'm' || e.key === 'M') && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      toggleRoomMicMute();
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
    const narrow = W < 640;
    const padX = narrow ? Math.max(16, W * 0.04) : Math.max(52, W * 0.055);
    const left = padX;
    const right = W - padX;
    const topEl = document.getElementById('topbar');
    const topRect = topEl ? topEl.getBoundingClientRect() : { bottom: 48 };
    const top = Math.max(56, Math.ceil(topRect.bottom) + 12);
    const hudRect = elHud ? elHud.getBoundingClientRect() : { top: H - 140, height: 140 };
    const hudTop = (hudRect && hudRect.top > top + 120) ? Math.floor(hudRect.top) : (H - 140);
    const bot = Math.max(top + 160, Math.min(H - 110, hudTop - (narrow ? 14 : 18)));
    return { left, right, top, bot, w: Math.max(200, right - left), h: Math.max(160, bot - top) };
  }

  function compileOps() {
    if (!SM.scene) return [];
    const beats = Array.isArray(SM.scene.beats) ? SM.scene.beats : [{ ops: SM.scene.ops || [] }];
    const upto = Math.min(beats.length - 1, Math.max(0, SM.beatIdx));
    const byId = new Map();
    const bySlot = new Map();
    let list = [];
    const singletonSlot = op => {
      if (op.op === 'axes' || op.op === 'compare' || op.op === 'black_hole' || op.op === 'gravity_lens') {
        return `slot:${op.op}`;
      }
      if (op.op === 'eq') {
        const y = safeNum(op.y, 0.12);
        return `slot:eq:${y < 0.35 ? 'top' : (y > 0.65 ? 'bot' : 'mid')}`;
      }
      if (op.op === 'callout') {
        const y = safeNum(op.y, 0.88);
        return `slot:callout:${y < 0.35 ? 'top' : (y > 0.65 ? 'bot' : 'mid')}`;
      }
      return null;
    };
    for (let b = 0; b <= upto; b++) {
      const beatObj = beats[b];
      if (beatObj && (beatObj.clear || beatObj.replace)) {
        byId.clear();
        bySlot.clear();
        list = [];
      }
      const ops = Array.isArray(beatObj && beatObj.ops) ? beatObj.ops : [];
      for (let i = 0; i < ops.length; i++) {
        const op = ops[i];
        if (!op || typeof op !== 'object') continue;
        if (op.id) {
          if (byId.has(op.id)) {
            const idx = byId.get(op.id);
            list[idx] = Object.assign({}, list[idx], op, { _key: `id:${op.id}` });
          } else {
            byId.set(op.id, list.length);
            list.push(Object.assign({}, op, { _key: `id:${op.id}` }));
          }
        } else {
          const slot = singletonSlot(op);
          if (slot && bySlot.has(slot)) {
            const idx = bySlot.get(slot);
            list[idx] = Object.assign({}, op, { _key: slot });
          } else {
            const key = slot || `${b}:${i}:${op.op}`;
            if (slot) bySlot.set(slot, list.length);
            list.push(Object.assign({}, op, { _key: key }));
          }
        }
      }
    }
    return list;
  }

  function morphOp(p, dt) {
    const key = p._key || p.id || `${p.op}:${p.label || p.text || p.fn || ''}`;
    let st = morphCache.get(key);
    const fields = ['x','y','x1','y1','x2','y2','r','amp','freq','phase','left_val','right_val'];
    if (!st || st._op !== p.op) {
      st = { _op: p.op, prog: { v: 0, vel: 0 } };
      for (const f of fields) {
        const nv = (p[f] !== undefined && p[f] !== null) ? Number(p[f]) : undefined;
        st[f] = { v: Number.isFinite(nv) ? nv : undefined, vel: 0 };
      }
      morphCache.set(key, st);
    }
    const stepDt = dt > 0 ? dt : 0;
    stepSpring(st.prog, 1, stepDt, 6.8);
    for (const f of fields) {
      const nv = (p[f] !== undefined && p[f] !== null) ? Number(p[f]) : NaN;
      if (Number.isFinite(nv)) stepSpring(st[f], nv, stepDt, 9.5);
    }
    const out = Object.assign({}, p, { _key: key, _prog: clamp(st.prog.v, 0, 1) });
    for (const f of fields) if (typeof st[f].v === 'number' && Number.isFinite(st[f].v)) out[f] = st[f].v;
    return out;
  }

  function pruneMorphCache(ops) {
    const active = new Set();
    for (const o of ops) active.add(o._key);
    for (const k of morphCache.keys()) {
      if (!active.has(k)) morphCache.delete(k);
    }
  }

  function resolveRadius(rawR, box, fallbackPx = 30) {
    const n = safeNum(rawR, fallbackPx);
    if (n > 0 && n <= 0.45) {
      return clamp(n * Math.min(box.w, box.h), 26, 78);
    }
    return clamp(n, 18, 92);
  }

  function rectsOverlap(a, b, pad = 6) {
    return (
      a.x - pad < b.x + b.w &&
      a.x + a.w + pad > b.x &&
      a.y - pad < b.y + b.h &&
      a.y + a.h + pad > b.y
    );
  }

  function placeRect(x, y, w, h, box, placed, tag) {
    const rw = Math.min(w, box.w - 8);
    const rh = Math.min(h, box.h - 8);
    const baseX = clamp(x, box.left + 4, box.right - rw - 4);
    const baseY = clamp(y, box.top + 4, box.bot - rh - 4);
    let cand = { x: baseX, y: baseY, w: rw, h: rh, tag };
    const collides = r => placed.some(o => rectsOverlap(r, o, 6));
    if (collides(cand)) {
      const step = Math.max(16, Math.round(rh * 0.65));
      for (let k = 1; k <= 14; k++) {
        const dy = k * step;
        const up = { x: baseX, y: clamp(baseY - dy, box.top + 4, box.bot - rh - 4), w: rw, h: rh, tag };
        if (!collides(up)) { cand = up; break; }
        const dn = { x: baseX, y: clamp(baseY + dy, box.top + 4, box.bot - rh - 4), w: rw, h: rh, tag };
        if (!collides(dn)) { cand = dn; break; }
      }
    }
    placed.push(cand);
    return cand;
  }

  function evalFn(fn, u, amp, freq, phase, t) {
    const a = safeNum(amp, 0.8), f = safeNum(freq, 1.5), ph = safeNum(phase, 0);
    let val = 0;
    switch (String(fn || 'sin').toLowerCase()) {
      case 'cos': val = a * Math.cos(u * Math.PI * f - t * 1.8 + ph); break;
      case 'gaussian': val = a * Math.exp(-Math.pow((u - ph * 0.45) * f * 1.55, 2)) * 1.55 - 0.55; break;
      case 'parabola': val = a * (u * u * 1.4 - 0.65); break;
      case 'exp': val = a * (Math.exp((u - 0.15) * f) * 0.42 - 0.52); break;
      case 'damped': val = a * Math.exp(-Math.abs(u) * 2.1) * Math.cos(u * Math.PI * f * 2.2 - t * 2.6 + ph); break;
      case 'wave': val = a * Math.sin(u * Math.PI * f * 2.0 - t * 3.0 + ph) * Math.cos(u * Math.PI * 0.48); break;
      default: val = a * Math.sin(u * Math.PI * f - t * 2.0 + ph); break;
    }
    return Number.isFinite(val) ? val : 0;
  }

  function drawArrowHead(x, y, ang, size, color) {
    ctx.save();
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(x - size * Math.cos(ang - 0.36), y - size * Math.sin(ang - 0.36));
    ctx.lineTo(x - size * 0.72 * Math.cos(ang), y - size * 0.72 * Math.sin(ang));
    ctx.lineTo(x - size * Math.cos(ang + 0.36), y - size * Math.sin(ang + 0.36));
    ctx.closePath();
    ctx.fill();
    ctx.restore();
  }

  function drawIdlePresence(box) {
    const cx = box.left + box.w * 0.5, cy = box.top + box.h * 0.5;
    const baseR = Math.min(box.w, box.h) * 0.145;
    const t = SM.simTime;
    const isSpk = SM.state === 'SPEAKING';
    const isLst = SM.state === 'LISTENING';
    const isFrz = SM.state === 'FROZEN';
    const pulse = isSpk ? 1 + Math.sin(t * 5.2) * 0.065 + Math.sin(t * 11.4) * 0.02
                : (isLst ? 1 + Math.sin(t * 3.2) * 0.045 : 1 + Math.sin(t * 1.4) * 0.02);
    const r = baseR * pulse;
    const accent = isFrz ? PALETTE.coral : (isLst ? PALETTE.sage : PALETTE.cyan);

    ctx.save();
    // 1. Deep radial presence aura
    const g = ctx.createRadialGradient(cx, cy, r * 0.12, cx, cy, r * 2.5);
    g.addColorStop(0, accent + '2e');
    g.addColorStop(0.45, accent + '0f');
    g.addColorStop(1, 'rgba(5,7,11,0)');
    ctx.fillStyle = g;
    ctx.beginPath(); ctx.arc(cx, cy, r * 2.5, 0, Math.PI * 2); ctx.fill();

    // 2. Outer vernier degree ticks
    const tickR = r * 1.56;
    ctx.strokeStyle = accent;
    for (let i = 0; i < 36; i++) {
      const a = (i / 36) * Math.PI * 2 + t * 0.06;
      const major = i % 3 === 0;
      const len = major ? 7 : 3.5;
      ctx.globalAlpha = major ? 0.28 : 0.12;
      ctx.lineWidth = major ? 1.2 : 0.8;
      ctx.beginPath();
      ctx.moveTo(cx + Math.cos(a) * tickR, cy + Math.sin(a) * tickR);
      ctx.lineTo(cx + Math.cos(a) * (tickR + len), cy + Math.sin(a) * (tickR + len));
      ctx.stroke();
    }

    // 3. Counter-rotating orbital phase arcs
    ctx.lineWidth = 1.1;
    ctx.globalAlpha = 0.24;
    ctx.setLineDash([6, 8]);
    ctx.beginPath(); ctx.arc(cx, cy, r * 1.38, t * 0.28, t * 0.28 + Math.PI * 1.6); ctx.stroke();
    ctx.setLineDash([]);
    ctx.globalAlpha = 0.36;
    ctx.beginPath(); ctx.arc(cx, cy, r * 1.22, -t * 0.42, -t * 0.42 + Math.PI * 0.65); ctx.stroke();
    ctx.beginPath(); ctx.arc(cx, cy, r * 1.22, -t * 0.42 + Math.PI, -t * 0.42 + Math.PI * 1.65); ctx.stroke();

    // 4. Primary harmonic standing-wave ring
    const amp = isSpk ? 0.085 : (isLst ? 0.045 : 0.02);
    ctx.beginPath();
    const steps = 120;
    for (let i = 0; i <= steps; i++) {
      const a = (i / steps) * Math.PI * 2;
      const mod = 1 + amp * Math.sin(a * 5 + t * 3.4) * Math.cos(a * 3 - t * 2.1);
      const px = cx + Math.cos(a) * r * mod;
      const py = cy + Math.sin(a) * r * mod;
      i === 0 ? ctx.moveTo(px, py) : ctx.lineTo(px, py);
    }
    ctx.closePath();
    ctx.globalAlpha = isSpk ? 0.9 : (isLst ? 0.8 : 0.52);
    ctx.lineWidth = 1.8;
    ctx.shadowColor = accent;
    ctx.shadowBlur = isSpk ? 18 : 10;
    ctx.stroke();
    ctx.shadowBlur = 0;

    // 5. Inner hairline & luminous core spark
    ctx.globalAlpha = 0.22;
    ctx.lineWidth = 1;
    ctx.beginPath(); ctx.arc(cx, cy, r * 0.62, 0, Math.PI * 2); ctx.stroke();
    ctx.globalAlpha = isSpk ? 0.92 : 0.55;
    ctx.fillStyle = '#ffffff';
    ctx.shadowColor = accent; ctx.shadowBlur = 12;
    ctx.beginPath(); ctx.arc(cx, cy, isSpk ? 3.2 : 2.2, 0, Math.PI * 2); ctx.fill();
    ctx.restore();
  }

  function drawGravityLens(p, box, sx, sy) {
    const cx = sx(p.x ?? 0.56);
    const cy = sy(p.y ?? 0.50);
    const rs = resolveRadius(p.r, box, 46);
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

  // --- Unified 3B1B Visual Standard Library (V) for Sandboxed Procedural Scenes ---
  function hashSeed(str, idx) {
    let h = 2166136261 ^ (idx * 374761393);
    for (let i = 0; i < str.length; i++) {
      h ^= str.charCodeAt(i);
      h = Math.imul(h, 16777619);
    }
    h ^= h >>> 13;
    h = Math.imul(h, 1274126177);
    h ^= h >>> 16;
    return (h >>> 0) / 4294967296;
  }

  function createVisualLib(box, dt, beatIdx, beatProg, speechProg, mouse, placed, layerAlpha = 1) {
    const bw = box.w, bh = box.h, bmin = Math.min(bw, bh);
    const t = SM.simTime;
    const frozen = SM.state === 'FROZEN' || dt <= 0;
    const lA = clamp(safeNum(layerAlpha, 1), 0, 1);
    const toX = (v, isPx) => isPx ? safeNum(v, 0) : safeNum(v, 0.5) * bw;
    const toY = (v, isPx) => isPx ? safeNum(v, 0) : safeNum(v, 0.5) * bh;
    const toR = (v, fb = 0.06) => {
      const n = safeNum(v, fb);
      return n > 1 ? n : n * bmin;
    };

    const V = {
      w: bw,
      h: bh,
      t,
      dt: frozen ? 0 : dt,
      beat: beatIdx,
      p: beatProg,
      speech: speechProg,
      frozen,
      mouse,
      state: SM.drawState,
      palette: PALETTE,
      ctx,

      x: nx => safeNum(nx, 0.5) * bw,
      y: ny => safeNum(ny, 0.5) * bh,
      s: ns => safeNum(ns, 0.05) * bmin,
      col: (c, a) => colAlpha(c, a),
      clamp,
      lerp: (a, b, u) => a + (b - a) * u,
      ease: (u, kind = 'outCubic') => easeVal(u, kind),
      pulse: (freq = 1.0, phase = 0, lo = 0, hi = 1) =>
        lo + (hi - lo) * (0.5 + 0.5 * Math.sin(t * safeNum(freq, 1) * Math.PI * 2 + safeNum(phase, 0))),

      spring(key, target, omega = 9.5) {
        const k = String(key);
        let st = SM.drawSprings.get(k);
        const tgt = safeNum(target, 0);
        if (!st) {
          st = { v: tgt, vel: 0 };
          SM.drawSprings.set(k, st);
        }
        if (!frozen && dt > 0) stepSpring(st, tgt, dt, safeNum(omega, 9.5));
        return st.v;
      },

      // 1. Paths & Splines: crisp dual-pass glow, draw-in p, dash, taper, arrows, tracer beads
      path(rawPts, opts = {}) {
        if (!Array.isArray(rawPts) || rawPts.length < 2) return;
        const isPx = Boolean(opts.px);
        const pts = [];
        for (let i = 0; i < rawPts.length; i++) {
          const item = rawPts[i];
          if (Array.isArray(item) && item.length >= 2) {
            pts.push([toX(item[0], isPx), toY(item[1], isPx)]);
          } else if (item && typeof item === 'object') {
            pts.push([toX(item.x, isPx), toY(item.y, isPx)]);
          }
        }
        if (pts.length < 2) return;

        // Compute cumulative arc length for exact draw-in progress & beads
        const cum = [0];
        let totalLen = 0;
        for (let i = 1; i < pts.length; i++) {
          totalLen += Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
          cum.push(totalLen);
        }
        if (totalLen < 0.5) return;

        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.002) return;

        const sampleAt = u => {
          const targetD = clamp(u, 0, 1) * totalLen;
          let lo = 0, hi = cum.length - 1;
          while (lo < hi - 1) {
            const mid = (lo + hi) >> 1;
            if (cum[mid] <= targetD) lo = mid; else hi = mid;
          }
          const segLen = Math.max(1e-6, cum[hi] - cum[lo]);
          const f = clamp((targetD - cum[lo]) / segLen, 0, 1);
          return [
            pts[lo][0] + (pts[hi][0] - pts[lo][0]) * f,
            pts[lo][1] + (pts[hi][1] - pts[lo][1]) * f,
          ];
        };

        let drawPts = pts;
        if (prog < 0.999) {
          const cutD = prog * totalLen;
          drawPts = [pts[0]];
          for (let i = 1; i < pts.length; i++) {
            if (cum[i] <= cutD) {
              drawPts.push(pts[i]);
            } else {
              const segLen = Math.max(1e-6, cum[i] - cum[i - 1]);
              const f = clamp((cutD - cum[i - 1]) / segLen, 0, 1);
              drawPts.push([
                pts[i - 1][0] + (pts[i][0] - pts[i - 1][0]) * f,
                pts[i - 1][1] + (pts[i][1] - pts[i - 1][1]) * f,
              ]);
              break;
            }
          }
        }
        if (drawPts.length < 2) return;

        const c = col(opts.color || 'cyan');
        const lw = clamp(safeNum(opts.width, 2.2), 0.5, 18);
        const alpha = clamp(safeNum(opts.alpha, 0.95), 0, 1) * lA;
        const smooth = opts.smooth !== false && drawPts.length >= 3;
        const closed = Boolean(opts.closed) && prog >= 0.999;

        const tracePath = () => {
          ctx.beginPath();
          ctx.moveTo(drawPts[0][0], drawPts[0][1]);
          if (smooth) {
            for (let i = 1; i < drawPts.length - 1; i++) {
              const mx = (drawPts[i][0] + drawPts[i + 1][0]) * 0.5;
              const my = (drawPts[i][1] + drawPts[i + 1][1]) * 0.5;
              ctx.quadraticCurveTo(drawPts[i][0], drawPts[i][1], mx, my);
            }
            const last = drawPts[drawPts.length - 1];
            ctx.lineTo(last[0], last[1]);
          } else {
            for (let i = 1; i < drawPts.length; i++) ctx.lineTo(drawPts[i][0], drawPts[i][1]);
          }
          if (closed) ctx.closePath();
        };

        ctx.save();
        ctx.lineJoin = 'round';
        ctx.lineCap = 'round';

        if (opts.fill) {
          const baseY = opts.fillBase !== undefined ? toY(opts.fillBase, isPx) : bh * 0.88;
          let minY = bh;
          for (const pt of drawPts) if (pt[1] < minY) minY = pt[1];
          tracePath();
          if (!closed) {
            ctx.lineTo(drawPts[drawPts.length - 1][0], baseY);
            ctx.lineTo(drawPts[0][0], baseY);
            ctx.closePath();
          }
          const fc = typeof opts.fill === 'string' ? col(opts.fill) : c;
          const grad = ctx.createLinearGradient(0, minY, 0, baseY);
          grad.addColorStop(0, colAlpha(fc, clamp(safeNum(opts.fillAlpha, 0.22), 0, 1) * alpha));
          grad.addColorStop(1, colAlpha(fc, 0.01));
          ctx.fillStyle = grad;
          ctx.fill();
        }

        if (opts.dash) {
          ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [6, 5]);
        }

        if (opts.taper) {
          for (let i = 1; i < drawPts.length; i++) {
            const frac = i / (drawPts.length - 1);
            ctx.beginPath();
            ctx.moveTo(drawPts[i - 1][0], drawPts[i - 1][1]);
            ctx.lineTo(drawPts[i][0], drawPts[i][1]);
            ctx.strokeStyle = c;
            ctx.globalAlpha = (0.25 + 0.75 * frac) * alpha;
            ctx.lineWidth = lw * (0.35 + 0.85 * frac);
            ctx.stroke();
          }
        } else {
          if (opts.glow !== false) {
            tracePath();
            ctx.strokeStyle = c;
            ctx.globalAlpha = (opts.glow === 'heavy' ? 0.26 : 0.14) * alpha;
            ctx.lineWidth = lw * (opts.glow === 'heavy' ? 2.6 : 2.1);
            ctx.stroke();
          }
          tracePath();
          ctx.strokeStyle = c;
          ctx.globalAlpha = alpha;
          ctx.lineWidth = lw;
          if (opts.glow !== false) {
            ctx.shadowColor = c;
            ctx.shadowBlur = opts.glow === 'heavy' ? 12 : 6;
          }
          ctx.stroke();
          ctx.shadowBlur = 0;
        }
        ctx.setLineDash([]);

        // Arrowheads
        const arrow = opts.arrow;
        if (arrow) {
          const asz = clamp(safeNum(opts.arrowSize, 9), 5, 18);
          ctx.globalAlpha = alpha;
          if (arrow === true || arrow === 'end' || arrow === 'both') {
            const p1 = drawPts[drawPts.length - 2], p2 = drawPts[drawPts.length - 1];
            drawArrowHead(p2[0], p2[1], Math.atan2(p2[1] - p1[1], p2[0] - p1[0]), asz, c);
          }
          if (arrow === 'start' || arrow === 'both') {
            const p0 = drawPts[0], p1 = drawPts[1];
            drawArrowHead(p0[0], p0[1], Math.atan2(p0[1] - p1[1], p0[0] - p1[0]), asz, c);
          }
        }

        // 3B1B pen-tip spark while sketching in
        if (prog > 0.02 && prog < 0.985 && opts.spark !== false) {
          const tip = drawPts[drawPts.length - 1];
          ctx.globalAlpha = 0.95 * alpha;
          ctx.fillStyle = '#ffffff';
          ctx.shadowColor = c; ctx.shadowBlur = 14;
          ctx.beginPath(); ctx.arc(tip[0], tip[1], 3.4, 0, Math.PI * 2); ctx.fill();
          ctx.shadowBlur = 0;
        }

        // Animated 60fps tracer beads along the path
        const beads = clamp(Math.floor(safeNum(opts.beads, 0)), 0, 12);
        if (beads > 0 && prog > 0.15) {
          const spd = safeNum(opts.beadSpeed, 0.28);
          const bc = col(opts.beadColor || opts.color || 'cyan');
          for (let k = 0; k < beads; k++) {
            const u = ((t * spd + k / beads) % 1) * prog;
            const [bx, by] = sampleAt(u);
            ctx.fillStyle = bc;
            ctx.globalAlpha = 0.38 * alpha;
            ctx.beginPath(); ctx.arc(bx, by, 5.8, 0, Math.PI * 2); ctx.fill();
            ctx.fillStyle = '#ffffff';
            ctx.globalAlpha = 0.95 * alpha;
            ctx.shadowColor = bc; ctx.shadowBlur = 10;
            ctx.beginPath(); ctx.arc(bx, by, 2.5, 0, Math.PI * 2); ctx.fill();
            ctx.shadowBlur = 0;
          }
        }
        ctx.restore();
      },

      // 2. Deterministic Zero-Allocation Particle / Agent Swarm with Trails & Glow
      swarm(id, count, fn, opts = {}) {
        const key = String(id || 'swarm');
        const n = clamp(Math.floor(safeNum(count, 40)), 1, 800);
        const trailLen = clamp(Math.floor(safeNum(opts.trail, 0)), 0, 24);
        let entry = SM.drawSwarms.get(key);
        if (!entry || entry.n !== n || entry.trailLen !== trailLen) {
          entry = {
            n, trailLen,
            x: new Float32Array(n), y: new Float32Array(n),
            vx: new Float32Array(n), vy: new Float32Array(n),
            seed: new Float32Array(n), seed2: new Float32Array(n), phase: new Float32Array(n),
            trailX: trailLen > 0 ? new Float32Array(n * trailLen) : null,
            trailY: trailLen > 0 ? new Float32Array(n * trailLen) : null,
            trailHead: 0, trailFilled: 0, lastStepTime: -1,
            pt: { x: 0, y: 0, vx: 0, vy: 0, seed: 0, seed2: 0, phase: 0, r: 2.6, alpha: 0.9, color: '' },
          };
          for (let i = 0; i < n; i++) {
            const s1 = hashSeed(key, i * 3 + 1);
            const s2 = hashSeed(key, i * 3 + 2);
            const s3 = hashSeed(key, i * 3 + 3);
            entry.seed[i] = s1;
            entry.seed2[i] = s2;
            entry.phase[i] = s3 * Math.PI * 2;
            entry.x[i] = 0.1 + s1 * 0.8;
            entry.y[i] = 0.1 + s2 * 0.8;
          }
          SM.drawSwarms.set(key, entry);
        }

        const baseCol = col(opts.color || 'cyan');
        const baseR = clamp(safeNum(opts.size, 2.8), 1, 14);
        const baseAlpha = clamp(safeNum(opts.alpha, 0.9), 0, 1) * lA;
        const glow = opts.glow !== false;
        const isPx = Boolean(opts.px);
        const stepping = !frozen && dt > 0 && t !== entry.lastStepTime;
        if (stepping && trailLen > 0) {
          entry.trailHead = (entry.trailHead + 1) % trailLen;
          if (entry.trailFilled < trailLen) entry.trailFilled++;
        }
        if (stepping) entry.lastStepTime = t;

        const pt = entry.pt;
        const stepDt = frozen ? 0 : dt;
        ctx.save();
        for (let i = 0; i < n; i++) {
          pt.x = entry.x[i]; pt.y = entry.y[i];
          pt.vx = entry.vx[i]; pt.vy = entry.vy[i];
          pt.seed = entry.seed[i]; pt.seed2 = entry.seed2[i]; pt.phase = entry.phase[i];
          pt.r = baseR; pt.alpha = baseAlpha; pt.color = baseCol;

          if (typeof fn === 'function') {
            const res = fn(pt, i, t, stepDt, n);
            if (Array.isArray(res) && res.length >= 2) {
              pt.x = res[0]; pt.y = res[1];
            }
          }
          entry.x[i] = pt.x; entry.y[i] = pt.y;
          entry.vx[i] = pt.vx; entry.vy[i] = pt.vy;

          const px = isPx ? pt.x : pt.x * bw;
          const py = isPx ? pt.y : pt.y * bh;
          const pc = pt.color ? col(pt.color) : baseCol;
          const pa = clamp(pt.alpha, 0, 1);
          const pr = clamp(pt.r, 0.6, 18);

          if (trailLen > 0) {
            const baseOff = i * trailLen;
            if (stepping || entry.trailFilled === 0) {
              entry.trailX[baseOff + entry.trailHead] = px;
              entry.trailY[baseOff + entry.trailHead] = py;
            }
            const cnt = Math.max(1, entry.trailFilled);
            if (cnt >= 2) {
              ctx.beginPath();
              let moved = false;
              let prevX = 0, prevY = 0;
              for (let k = cnt - 1; k >= 0; k--) {
                const slot = (entry.trailHead - k + trailLen) % trailLen;
                const tx = entry.trailX[baseOff + slot];
                const ty = entry.trailY[baseOff + slot];
                // Break trail cleanly on wraparound teleports
                if (moved && Math.hypot(tx - prevX, ty - prevY) > bw * 0.25) {
                  moved = false;
                }
                if (!moved) { ctx.moveTo(tx, ty); moved = true; }
                else ctx.lineTo(tx, ty);
                prevX = tx; prevY = ty;
              }
              ctx.strokeStyle = pc;
              ctx.globalAlpha = 0.34 * pa;
              ctx.lineWidth = Math.max(1, pr * 0.72);
              ctx.stroke();
            }
          }

          if (glow) {
            ctx.fillStyle = pc;
            ctx.globalAlpha = 0.28 * pa;
            ctx.beginPath(); ctx.arc(px, py, pr * 2.1, 0, Math.PI * 2); ctx.fill();
          }
          ctx.fillStyle = glow ? '#ffffff' : pc;
          ctx.globalAlpha = pa;
          ctx.beginPath(); ctx.arc(px, py, pr, 0, Math.PI * 2); ctx.fill();
          if (glow && pr >= 2) {
            ctx.strokeStyle = pc;
            ctx.globalAlpha = 0.8 * pa;
            ctx.lineWidth = 1.1;
            ctx.beginPath(); ctx.arc(px, py, pr * 1.15, 0, Math.PI * 2); ctx.stroke();
          }
        }
        ctx.restore();
      },

      // 3. Fields & Grids: whisper-quiet by default so they never overpower the hero
      field(kindOrFn = 'grid', opts = {}) {
        const b = opts.bounds || { x: 0, y: 0, w: 1, h: 1 };
        const bx = safeNum(b.x, 0) * bw, by = safeNum(b.y, 0) * bh;
        const fw = safeNum(b.w, 1) * bw, fh = safeNum(b.h, 1) * bh;
        const c = col(opts.color || 'cyan');
        const defaultAlpha = (kindOrFn === 'grid' || kindOrFn === 'polar') ? 0.16 : 0.36;
        const alpha = clamp(safeNum(opts.alpha, defaultAlpha), 0, 1) * lA;

        ctx.save();
        if (kindOrFn === 'grid') {
          const cols = clamp(Math.floor(safeNum(opts.cols, 12)), 2, 32);
          const rows = clamp(Math.floor(safeNum(opts.rows, 6)), 2, 24);
          ctx.lineWidth = 1;
          for (let i = 0; i <= cols; i++) {
            const gx = bx + (i / cols) * fw;
            ctx.strokeStyle = colAlpha(c, (i % 2 === 0 ? 0.12 : 0.045) * alpha * 2);
            ctx.beginPath(); ctx.moveTo(gx, by); ctx.lineTo(gx, by + fh); ctx.stroke();
          }
          for (let j = 0; j <= rows; j++) {
            const gy = by + (j / rows) * fh;
            ctx.strokeStyle = colAlpha(c, (j % 2 === 0 ? 0.12 : 0.045) * alpha * 2);
            ctx.beginPath(); ctx.moveTo(bx, gy); ctx.lineTo(bx + fw, gy); ctx.stroke();
          }
          ctx.restore();
          return;
        }

        if (kindOrFn === 'polar') {
          const cx = bx + fw * 0.5, cy = by + fh * 0.5;
          const maxR = Math.min(fw, fh) * 0.46;
          const rings = clamp(Math.floor(safeNum(opts.rings, 4)), 2, 10);
          const spokes = clamp(Math.floor(safeNum(opts.spokes, 12)), 4, 36);
          ctx.lineWidth = 1;
          for (let rIdx = 1; rIdx <= rings; rIdx++) {
            ctx.strokeStyle = colAlpha(c, (rIdx === rings ? 0.22 : 0.10) * alpha * 2);
            ctx.beginPath(); ctx.arc(cx, cy, (rIdx / rings) * maxR, 0, Math.PI * 2); ctx.stroke();
          }
          for (let sIdx = 0; sIdx < spokes; sIdx++) {
            const ang = (sIdx / spokes) * Math.PI * 2;
            ctx.strokeStyle = colAlpha(c, (sIdx % 3 === 0 ? 0.14 : 0.06) * alpha * 2);
            ctx.beginPath(); ctx.moveTo(cx, cy); ctx.lineTo(cx + Math.cos(ang) * maxR, cy + Math.sin(ang) * maxR); ctx.stroke();
          }
          ctx.restore();
          return;
        }

        if (kindOrFn === 'scalar' || opts.mode === 'scalar') {
          const cols = clamp(Math.floor(safeNum(opts.cols, 24)), 6, 48);
          const rows = clamp(Math.floor(safeNum(opts.rows, 14)), 4, 32);
          const sFn = typeof kindOrFn === 'function'
            ? kindOrFn
            : ((nx, ny, tt) => Math.sin(nx * 3.2 - tt * 1.4) * Math.cos(ny * 2.4 + tt * 0.9));
          const posCol = col(opts.color || 'cyan');
          const negCol = col(opts.negColor || 'coral');
          const cellR = Math.min(fw / cols, fh / rows) * 0.65;
          for (let i = 0; i < cols; i++) {
            for (let j = 0; j < rows; j++) {
              const nx = ((i + 0.5) / cols) * 2 - 1;
              const ny = ((j + 0.5) / rows) * 2 - 1;
              const val = clamp(safeNum(sFn(nx, ny, t), 0), -1, 1);
              const mag = Math.abs(val);
              if (mag < 0.08) continue;
              const px = bx + ((i + 0.5) / cols) * fw;
              const py = by + ((j + 0.5) / rows) * fh;
              ctx.fillStyle = val >= 0 ? posCol : negCol;
              ctx.globalAlpha = mag * 0.28 * alpha;
              ctx.beginPath(); ctx.arc(px, py, cellR * (0.45 + 0.75 * mag), 0, Math.PI * 2); ctx.fill();
            }
          }
          ctx.restore();
          return;
        }

        // Vector field + animated 60fps streamline tracer sparks
        const vecFn = typeof kindOrFn === 'function'
          ? kindOrFn
          : (nx, ny, tt) => {
              if (kindOrFn === 'radial') return [nx, ny];
              if (kindOrFn === 'vortex') return [-ny, nx];
              if (kindOrFn === 'dipole') {
                const r2 = nx * nx + ny * ny + 0.14;
                return [(nx * nx - ny * ny) / r2, (2 * nx * ny) / r2];
              }
              return [1, 0.42 * Math.sin(nx * 3.1 - tt * 1.8)];
            };
        const cols = clamp(Math.floor(safeNum(opts.cols, 14)), 4, 26);
        const rows = clamp(Math.floor(safeNum(opts.rows, 8)), 3, 18);
        for (let i = 0; i < cols; i++) {
          for (let j = 0; j < rows; j++) {
            const nx = ((i + 0.5) / cols) * 2 - 1;
            const ny = ((j + 0.5) / rows) * 2 - 1;
            const px = bx + ((i + 0.5) / cols) * fw;
            const py = by + ((j + 0.5) / rows) * fh;
            const out = vecFn(nx, ny, t);
            const vx = safeNum(out && out[0], 1), vy = safeNum(out && out[1], 0);
            const mag = Math.hypot(vx, vy) || 1;
            const visLen = clamp(9 + Math.min(1.4, mag) * 7, 9, 18);
            const dx = (vx / mag) * visLen, dy = (vy / mag) * visLen;
            ctx.strokeStyle = c;
            ctx.globalAlpha = clamp(0.18 + Math.min(1, mag) * 0.28, 0.15, 0.52) * alpha * 1.6;
            ctx.lineWidth = 1.2;
            ctx.beginPath(); ctx.moveTo(px - dx * 0.5, py - dy * 0.5); ctx.lineTo(px + dx * 0.5, py + dy * 0.5); ctx.stroke();
            drawArrowHead(px + dx * 0.5, py + dy * 0.5, Math.atan2(dy, dx), 4.4, c);
          }
        }
        const sparks = clamp(Math.floor(safeNum(opts.sparks, 18)), 0, 48);
        for (let s = 0; s < sparks; s++) {
          const s1 = hashSeed('fld', s * 2 + 1), s2 = hashSeed('fld', s * 2 + 2);
          const life = (t * 0.22 + ((s * 0.6180339) % 1)) % 1;
          let nx = s1 * 1.8 - 0.9, ny = s2 * 1.6 - 0.8;
          const steps = Math.floor(life * 16);
          if (steps < 2) continue;
          const fade = Math.sin(life * Math.PI) * alpha * 1.6;
          ctx.beginPath();
          let hx = 0, hy = 0;
          for (let k = 0; k <= steps; k++) {
            hx = bx + (nx + 1) * 0.5 * fw;
            hy = by + (ny + 1) * 0.5 * fh;
            k === 0 ? ctx.moveTo(hx, hy) : ctx.lineTo(hx, hy);
            const out = vecFn(nx, ny, t);
            const vx = safeNum(out && out[0], 1), vy = safeNum(out && out[1], 0);
            const m = Math.hypot(vx, vy) || 1;
            nx += (vx / m) * 0.032;
            ny += (vy / m) * 0.032;
          }
          ctx.strokeStyle = c;
          ctx.globalAlpha = 0.42 * fade;
          ctx.lineWidth = 1.4;
          ctx.stroke();
          ctx.fillStyle = '#ffffff';
          ctx.globalAlpha = 0.82 * fade;
          ctx.beginPath(); ctx.arc(hx, hy, 1.8, 0, Math.PI * 2); ctx.fill();
        }
        ctx.restore();
      },

      // 4. Shapes & Physical Forms: clean ring, box, sphere, circle, rect, poly, glow, line, curve, arrow, arc, pill
      ring(nx, ny, nr = 0.075, opts = {}) {
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.01) return;
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const breathe = (opts.breathe === false || frozen) ? 1 : (1 + Math.sin(t * 2.1 + cx * 0.01) * 0.012);
        const r = toR(nr, 0.075) * (0.72 + 0.28 * prog) * breathe;
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * prog * lA;

        ctx.save();
        ctx.globalAlpha = alpha;
        if (opts.aura !== false) {
          const aura = ctx.createRadialGradient(cx, cy, r * 0.35, cx, cy, r * 1.75);
          aura.addColorStop(0, colAlpha(c, 0.14));
          aura.addColorStop(1, 'rgba(5,7,11,0)');
          ctx.fillStyle = aura;
          ctx.beginPath(); ctx.arc(cx, cy, r * 1.75, 0, Math.PI * 2); ctx.fill();
        }
        // Vernier ticks & orbital arcs are opt-in (prevents sci-fi radar clutter!)
        const ticks = opts.vernier === true ? clamp(Math.floor(safeNum(opts.ticks, 24)), 0, 60) : 0;
        if (ticks > 0) {
          const tickR = r + 5;
          ctx.strokeStyle = c;
          for (let i = 0; i < ticks; i++) {
            const a = (i / ticks) * Math.PI * 2 + t * 0.1;
            const maj = i % Math.max(1, Math.round(ticks / 4)) === 0;
            ctx.globalAlpha = (maj ? 0.38 : 0.14) * alpha;
            ctx.lineWidth = maj ? 1.2 : 0.8;
            ctx.beginPath();
            ctx.moveTo(cx + Math.cos(a) * tickR, cy + Math.sin(a) * tickR);
            ctx.lineTo(cx + Math.cos(a) * (tickR + (maj ? 4.5 : 2.2)), cy + Math.sin(a) * (tickR + (maj ? 4.5 : 2.2)));
            ctx.stroke();
          }
        }
        if (opts.orbit === true) {
          const rot = t * 0.38;
          ctx.strokeStyle = c;
          ctx.globalAlpha = 0.42 * alpha;
          ctx.lineWidth = 1.2;
          ctx.beginPath(); ctx.arc(cx, cy, r + 3.5, rot, rot + Math.PI * 0.45); ctx.stroke();
          ctx.beginPath(); ctx.arc(cx, cy, r + 3.5, rot + Math.PI, rot + Math.PI * 1.45); ctx.stroke();
        }
        ctx.globalAlpha = alpha;
        if (opts.fill !== false) {
          const core = ctx.createRadialGradient(cx - r * 0.25, cy - r * 0.25, r * 0.1, cx, cy, r);
          core.addColorStop(0, 'rgba(18, 28, 44, 0.90)');
          core.addColorStop(1, 'rgba(7, 11, 19, 0.92)');
          ctx.fillStyle = core;
          ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.fill();
        }
        ctx.strokeStyle = c;
        ctx.lineWidth = clamp(safeNum(opts.width, 1.9), 0.7, 8);
        if (opts.glow !== false) { ctx.shadowColor = c; ctx.shadowBlur = 9; }
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.stroke();
        ctx.shadowBlur = 0;

        if (opts.metric) {
          const metStr = String(opts.metric);
          const mSize = metStr.length > 10 ? 9.5 : 11;
          ctx.textAlign = 'center';
          ctx.fillStyle = c;
          ctx.font = `600 ${mSize}px ui-monospace, SFMono-Regular, monospace`;
          ctx.fillText(metStr, cx, cy + 4, Math.max(24, r * 1.72));
        }
        ctx.restore();

        if (opts.label) {
          V.label(cx / bw, (cy + r + 18) / bh, String(opts.label), {
            color: opts.labelColor || 'white', size: 11.5, bg: true, alpha,
          });
        }
      },

      box(nx, ny, nw = 0.16, nh = 0.11, opts = {}) {
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.01) return;
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const w = (nw > 1 ? nw : nw * bw) * (0.88 + 0.12 * prog);
        const h = (nh > 1 ? nh : nh * bh) * (0.88 + 0.12 * prog);
        const x0 = cx - w * 0.5, y0 = cy - h * 0.5;
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * prog * lA;
        const rad = clamp(safeNum(opts.radius, 8), 0, 24);

        ctx.save();
        ctx.globalAlpha = alpha;
        if (opts.glow !== false) {
          ctx.shadowColor = colAlpha(c, 0.22);
          ctx.shadowBlur = 10;
        }
        ctx.fillStyle = opts.fill ? colAlpha(opts.fill, safeNum(opts.fillAlpha, 0.88)) : 'rgba(11, 17, 28, 0.88)';
        ctx.beginPath(); ctx.roundRect(x0, y0, w, h, rad); ctx.fill();
        ctx.shadowBlur = 0;

        ctx.strokeStyle = colAlpha(c, 0.42);
        ctx.lineWidth = clamp(safeNum(opts.width, 1.25), 0.6, 4);
        ctx.beginPath(); ctx.roundRect(x0, y0, w, h, rad); ctx.stroke();

        // Corner brackets & status pip are opt-in (clean architectural glass by default)
        if (opts.brackets === true) {
          const bk = Math.min(10, w * 0.2, h * 0.25);
          ctx.strokeStyle = c;
          ctx.lineWidth = 1.8;
          ctx.beginPath();
          ctx.moveTo(x0, y0 + bk); ctx.lineTo(x0, y0); ctx.lineTo(x0 + bk, y0);
          ctx.moveTo(x0 + w - bk, y0); ctx.lineTo(x0 + w, y0); ctx.lineTo(x0 + w, y0 + bk);
          ctx.moveTo(x0, y0 + h - bk); ctx.lineTo(x0, y0 + h); ctx.lineTo(x0 + bk, y0 + h);
          ctx.moveTo(x0 + w - bk, y0 + h); ctx.lineTo(x0 + w, y0 + h); ctx.lineTo(x0 + w, y0 + h - bk);
          ctx.stroke();
        }
        if (opts.pip === true) {
          const pip = frozen ? 0.9 : (0.55 + 0.45 * Math.sin(t * 3.1 + cx * 0.02));
          ctx.fillStyle = c;
          ctx.globalAlpha = pip * alpha;
          ctx.beginPath(); ctx.arc(x0 + w - 9, y0 + 9, 2.2, 0, Math.PI * 2); ctx.fill();
          ctx.globalAlpha = alpha;
        }

        ctx.textAlign = 'center';
        if (opts.label) {
          ctx.fillStyle = '#e8f1fa';
          ctx.font = '600 12px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillText(String(opts.label), cx, opts.metric ? cy - 4 : cy + 4, w - 18);
        }
        if (opts.metric) {
          ctx.fillStyle = c;
          ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
          ctx.fillText(String(opts.metric), cx, opts.label ? cy + 15 : cy + 4, w - 18);
        }
        ctx.restore();
      },

      // Soft radial atmospheric light / bloom (sunrise glow, horizon warmth, photon aura)
      glow(nx, ny, nr = 0.16, color = 'cyan', alpha = 0.24) {
        const cx = toX(nx, false), cy = toY(ny, false);
        const r = toR(nr, 0.16);
        const c = col(color);
        const a = clamp(safeNum(alpha, 0.24), 0, 1) * lA;
        if (r <= 0.5 || a <= 0.002) return;
        ctx.save();
        const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, r);
        g.addColorStop(0, colAlpha(c, a));
        g.addColorStop(0.45, colAlpha(c, a * 0.38));
        g.addColorStop(1, 'rgba(5,7,11,0)');
        ctx.fillStyle = g;
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.fill();
        ctx.restore();
      },

      // 3D specular-shaded physical sphere (sun, moon, atom, carbon bead, cell, planet)
      sphere(nx, ny, nr = 0.032, opts = {}) {
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const r = toR(nr, 0.032);
        if (r <= 0.5) return;
        const c = col(opts.color || 'cyan');
        const hi = opts.highlight ? col(opts.highlight) : '#ffffff';
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * lA;
        ctx.save();
        ctx.globalAlpha = alpha;
        if (opts.halo) {
          const hr = r * safeNum(opts.haloScale, 2.4);
          const hg = ctx.createRadialGradient(cx, cy, r * 0.3, cx, cy, hr);
          hg.addColorStop(0, colAlpha(c, clamp(safeNum(opts.haloAlpha, 0.36), 0, 1)));
          hg.addColorStop(1, 'rgba(5,7,11,0)');
          ctx.fillStyle = hg;
          ctx.beginPath(); ctx.arc(cx, cy, hr, 0, Math.PI * 2); ctx.fill();
        }
        const g = ctx.createRadialGradient(cx - r * 0.32, cy - r * 0.32, r * 0.06, cx, cy, r);
        g.addColorStop(0, hi);
        g.addColorStop(0.38, c);
        g.addColorStop(1, opts.coreDark ? col(opts.coreDark) : 'rgba(6, 12, 22, 0.94)');
        ctx.fillStyle = g;
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.fill();
        if (opts.stroke) {
          ctx.strokeStyle = colAlpha(opts.stroke === true ? c : opts.stroke, 0.55);
          ctx.lineWidth = clamp(safeNum(opts.width, 1.2), 0.5, 6);
          ctx.stroke();
        }
        ctx.restore();
      },

      // Clean geometric circle (flat fill and/or crisp stroke, zero sci-fi clutter)
      circle(nx, ny, nr = 0.04, opts = {}) {
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const r = toR(nr, 0.04);
        if (r <= 0.4) return;
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * lA;
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2);
        if (opts.fill) {
          ctx.fillStyle = typeof opts.fill === 'string'
            ? colAlpha(opts.fill, opts.fillAlpha !== undefined ? opts.fillAlpha : 1)
            : col(opts.color || 'cyan');
          ctx.fill();
        }
        if (opts.stroke !== false && (opts.stroke || !opts.fill)) {
          const sc = col(typeof opts.stroke === 'string' ? opts.stroke : (opts.color || 'cyan'));
          if (opts.dash) ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [5, 5]);
          ctx.strokeStyle = sc;
          ctx.lineWidth = clamp(safeNum(opts.width, 1.6), 0.5, 12);
          if (opts.glow) { ctx.shadowColor = sc; ctx.shadowBlur = 8; }
          ctx.stroke();
          ctx.shadowBlur = 0;
          ctx.setLineDash([]);
        }
        ctx.restore();
      },

      // Clean architectural rectangle / stratum with optional linear gradient fill
      rect(nx, ny, nw = 0.2, nh = 0.12, opts = {}) {
        const isPx = Boolean(opts.px);
        const w = isPx ? safeNum(nw, 40) : safeNum(nw, 0.2) * bw;
        const h = isPx ? safeNum(nh, 24) : safeNum(nh, 0.12) * bh;
        const cx = toX(nx, isPx), cy = toY(ny, isPx);
        const x0 = opts.anchor === 'tl' ? cx : cx - w * 0.5;
        const y0 = opts.anchor === 'tl' ? cy : cy - h * 0.5;
        const rad = clamp(safeNum(opts.radius, 0), 0, Math.min(w, h) * 0.5);
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * lA;
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        if (rad > 0) ctx.roundRect(x0, y0, w, h, rad); else ctx.rect(x0, y0, w, h);
        if (opts.fill) {
          if (typeof opts.fill === 'object' && opts.fill !== null && opts.fill.from && opts.fill.to) {
            const horiz = opts.fill.dir === 'h';
            const g = horiz
              ? ctx.createLinearGradient(x0, y0, x0 + w, y0)
              : ctx.createLinearGradient(x0, y0, x0, y0 + h);
            g.addColorStop(0, colAlpha(opts.fill.from, opts.fill.a0 !== undefined ? opts.fill.a0 : 1));
            g.addColorStop(1, colAlpha(opts.fill.to, opts.fill.a1 !== undefined ? opts.fill.a1 : 1));
            ctx.fillStyle = g;
          } else {
            ctx.fillStyle = colAlpha(opts.fill === true ? (opts.color || 'cyan') : opts.fill, opts.fillAlpha !== undefined ? opts.fillAlpha : 1);
          }
          ctx.fill();
        }
        if (opts.stroke) {
          const sc = col(opts.stroke === true ? (opts.color || 'cyan') : opts.stroke);
          if (opts.dash) ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [5, 5]);
          ctx.strokeStyle = colAlpha(sc, opts.strokeAlpha !== undefined ? opts.strokeAlpha : 0.7);
          ctx.lineWidth = clamp(safeNum(opts.width, 1.3), 0.5, 10);
          ctx.stroke();
          ctx.setLineDash([]);
        }
        ctx.restore();
      },

      // Filled / stroked arbitrary polygon (light beams, horizon terrain, shaded zones, prisms)
      poly(rawPts, opts = {}) {
        if (!Array.isArray(rawPts) || rawPts.length < 3) return;
        const isPx = Boolean(opts.px);
        const pts = [];
        let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
        for (const item of rawPts) {
          const px = Array.isArray(item) ? toX(item[0], isPx) : toX(item && item.x, isPx);
          const py = Array.isArray(item) ? toY(item[1], isPx) : toY(item && item.y, isPx);
          pts.push([px, py]);
          if (px < minX) minX = px; if (px > maxX) maxX = px;
          if (py < minY) minY = py; if (py > maxY) maxY = py;
        }
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * lA;
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        ctx.moveTo(pts[0][0], pts[0][1]);
        for (let i = 1; i < pts.length; i++) ctx.lineTo(pts[i][0], pts[i][1]);
        if (opts.closed !== false) ctx.closePath();
        if (opts.fill) {
          if (typeof opts.fill === 'object' && opts.fill !== null && opts.fill.from && opts.fill.to) {
            const horiz = opts.fill.dir === 'h';
            const g = horiz
              ? ctx.createLinearGradient(minX, minY, maxX, minY)
              : ctx.createLinearGradient(minX, minY, minX, maxY);
            g.addColorStop(0, colAlpha(opts.fill.from, opts.fill.a0 !== undefined ? opts.fill.a0 : 1));
            g.addColorStop(1, colAlpha(opts.fill.to, opts.fill.a1 !== undefined ? opts.fill.a1 : 1));
            ctx.fillStyle = g;
          } else {
            ctx.fillStyle = colAlpha(opts.fill === true ? (opts.color || 'cyan') : opts.fill, opts.fillAlpha !== undefined ? opts.fillAlpha : 0.25);
          }
          ctx.fill();
        }
        if (opts.stroke) {
          const sc = col(opts.stroke === true ? (opts.color || 'cyan') : opts.stroke);
          if (opts.dash) ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [5, 5]);
          ctx.strokeStyle = sc;
          ctx.lineWidth = clamp(safeNum(opts.width, 1.5), 0.5, 10);
          ctx.lineJoin = 'round';
          ctx.stroke();
          ctx.setLineDash([]);
        }
        ctx.restore();
      },

      // Crisp geometric line / directional arrow (hairline by default, no forced neon blur)
      line(x1, y1, x2, y2, opts = {}) {
        const isPx = Boolean(opts.px);
        const ax = toX(x1, isPx), ay = toY(y1, isPx);
        const bx = toX(x2, isPx), by = toY(y2, isPx);
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.002) return;
        const ex = ax + (bx - ax) * prog, ey = ay + (by - ay) * prog;
        const c = col(opts.color || 'dim');
        const alpha = clamp(safeNum(opts.alpha, 0.85), 0, 1) * lA;
        ctx.save();
        ctx.globalAlpha = alpha;
        if (opts.dash) ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [5, 5]);
        ctx.strokeStyle = c;
        ctx.lineWidth = clamp(safeNum(opts.width, 1.3), 0.5, 10);
        ctx.lineCap = 'round';
        if (opts.glow) { ctx.shadowColor = c; ctx.shadowBlur = 8; }
        ctx.beginPath(); ctx.moveTo(ax, ay); ctx.lineTo(ex, ey); ctx.stroke();
        ctx.shadowBlur = 0;
        ctx.setLineDash([]);
        if (opts.arrow) {
          drawArrowHead(ex, ey, Math.atan2(ey - ay, ex - ax), clamp(safeNum(opts.arrowSize, 8), 5, 16), c);
        }
        ctx.restore();
      },

      curve(pts, opts = {}) {
        return V.path(pts, Object.assign({ smooth: true }, opts));
      },

      arrow(x1, y1, x2, y2, opts = {}) {
        return V.line(x1, y1, x2, y2, Object.assign({ arrow: true, width: 1.8, color: 'cyan' }, opts));
      },

      // Normalized-coord gradient builders for custom Canvas2D work
      grad(x1, y1, x2, y2, stops = []) {
        const g = ctx.createLinearGradient(toX(x1, false), toY(y1, false), toX(x2, false), toY(y2, false));
        for (const st of stops) {
          if (Array.isArray(st) && st.length >= 2) {
            g.addColorStop(clamp(safeNum(st[0], 0), 0, 1), colAlpha(st[1], st[2]));
          }
        }
        return g;
      },

      rgrad(nx, ny, r0, r1, stops = []) {
        const cx = toX(nx, false), cy = toY(ny, false);
        const g = ctx.createRadialGradient(cx, cy, toR(r0, 0), cx, cy, Math.max(1, toR(r1, 0.2)));
        for (const st of stops) {
          if (Array.isArray(st) && st.length >= 2) {
            g.addColorStop(clamp(safeNum(st[0], 0), 0, 1), colAlpha(st[1], st[2]));
          }
        }
        return g;
      },

      // Clean architectural scale / timeline axis (horizontal or vertical)
      axis(x1, y1, x2, y2, ticks = [], opts = {}) {
        const ax = toX(x1, opts.px), ay = toY(y1, opts.px);
        const bx = toX(x2, opts.px), by = toY(y2, opts.px);
        const horiz = Math.abs(bx - ax) >= Math.abs(by - ay);
        const alpha = clamp(safeNum(opts.alpha, 0.85), 0, 1) * lA;
        const lineCol = colAlpha(opts.color || 'dim', 0.35);
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.strokeStyle = lineCol;
        ctx.lineWidth = clamp(safeNum(opts.width, 1.1), 0.6, 3);
        ctx.beginPath(); ctx.moveTo(ax, ay); ctx.lineTo(bx, by); ctx.stroke();

        const side = opts.side || (horiz ? 'bottom' : 'left');
        for (const tk of (Array.isArray(ticks) ? ticks : [])) {
          const u = clamp(safeNum(tk.u, 0), 0, 1);
          const tx = ax + (bx - ax) * u;
          const ty = ay + (by - ay) * u;
          const tc = tk.color ? col(tk.color) : (tk.active ? PALETTE.gold : 'rgba(205, 224, 244, 0.72)');
          const active = Boolean(tk.active);
          ctx.strokeStyle = active ? tc : 'rgba(195, 214, 234, 0.34)';
          ctx.lineWidth = active ? 1.8 : 1;
          ctx.beginPath();
          if (horiz) {
            ctx.moveTo(tx, ty - (active ? 6 : 4)); ctx.lineTo(tx, ty + (active ? 6 : 4));
          } else {
            ctx.moveTo(tx - (active ? 6 : 4), ty); ctx.lineTo(tx + (active ? 6 : 4), ty);
          }
          ctx.stroke();

          if (active) {
            ctx.fillStyle = tc;
            ctx.beginPath(); ctx.arc(tx, ty, 3.2, 0, Math.PI * 2); ctx.fill();
          }

          if (tk.label) {
            ctx.font = `${active ? 700 : 600} 11px ui-monospace, SFMono-Regular, monospace`;
            ctx.fillStyle = active ? tc : 'rgba(210, 228, 246, 0.76)';
            if (horiz) {
              ctx.textAlign = 'center';
              const ly = side === 'top' ? ty - 12 : ty + 18;
              ctx.fillText(String(tk.label), tx, ly);
              if (tk.sub) {
                ctx.font = '500 10.5px -apple-system, BlinkMacSystemFont, sans-serif';
                ctx.fillStyle = 'rgba(185, 206, 228, 0.52)';
                ctx.fillText(String(tk.sub), tx, side === 'top' ? ly - 14 : ly + 14);
              }
            } else {
              ctx.textAlign = side === 'right' ? 'left' : 'right';
              const lx = side === 'right' ? tx + 12 : tx - 12;
              ctx.fillText(String(tk.label), lx, ty + 4);
              if (tk.sub) {
                ctx.font = '500 10.5px -apple-system, BlinkMacSystemFont, sans-serif';
                ctx.fillStyle = 'rgba(185, 206, 228, 0.52)';
                ctx.fillText(String(tk.sub), lx, ty + 18);
              }
            }
          }
        }
        ctx.restore();
      },

      // Editorial leader-line callout (modeled on step-zero film: crisp anchor dot + hairline + 2-line tag)
      leader(tx, ty, lx, ly, title, subtitle = '', opts = {}) {
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.02) return null;
        const px1 = toX(tx, opts.px), py1 = toY(ty, opts.px);
        const px2 = toX(lx, opts.px), py2 = toY(ly, opts.px);
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 0.96), 0, 1) * prog * lA;
        const autoAlign = px2 < px1 ? 'right' : 'left';
        const align = opts.align || autoAlign;
        const titleStr = String(title || '');
        const subStr = String(subtitle || '');

        ctx.save();
        ctx.font = '600 11.5px ui-monospace, SFMono-Regular, monospace';
        const tw1 = ctx.measureText(titleStr).width;
        let tw2 = 0;
        if (subStr) {
          ctx.font = '400 12px -apple-system, BlinkMacSystemFont, sans-serif';
          tw2 = ctx.measureText(subStr).width;
        }
        const tw = Math.min(bw - 24, Math.max(tw1, tw2) + 8);
        const th = subStr ? 30 : 18;
        const padX = align === 'right' ? -10 : 10;
        const prefTextX = px2 + padX;
        const prefRx = box.left + (align === 'right' ? prefTextX - tw : prefTextX);
        const prefRy = box.top + py2 - 12;
        const rect = placeRect(prefRx, prefRy, tw, th, box, placed, `vldr:${titleStr.slice(0, 14)}`);
        const adjPy2 = (rect.y - box.top) + 12;
        const adjPx2 = align === 'right' ? (rect.x - box.left) + rect.w + 10 : (rect.x - box.left) - 10;

        ctx.globalAlpha = alpha;
        // Hairline leader line + target anchor dot
        const curX = px1 + (adjPx2 - px1) * prog;
        const curY = py1 + (adjPy2 - py1) * prog;
        ctx.strokeStyle = colAlpha(c, 0.48);
        ctx.lineWidth = 1.1;
        ctx.beginPath();
        ctx.moveTo(px1, py1);
        ctx.lineTo(curX, curY);
        ctx.stroke();

        ctx.fillStyle = c;
        ctx.beginPath(); ctx.arc(px1, py1, 2.8, 0, Math.PI * 2); ctx.fill();

        const textX = adjPx2 + padX;
        ctx.textAlign = align;
        ctx.font = '600 11.5px ui-monospace, SFMono-Regular, monospace';
        ctx.fillStyle = c;
        ctx.fillText(titleStr, textX, adjPy2 + (subStr ? -1 : 4));

        if (subStr) {
          ctx.font = '400 12px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = 'rgba(205, 224, 244, 0.68)';
          ctx.fillText(subStr, textX, adjPy2 + 15);
        }
        ctx.restore();
        return rect;
      },

      // Clean frameless editorial display text (hero numbers, titles, captions)
      text(nx, ny, text, opts = {}) {
        const txt = String(text ?? '');
        if (!txt) return null;
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const size = clamp(safeNum(opts.size, 15), 9, 48);
        const weight = opts.weight || (size >= 20 ? 700 : 600);
        const mono = Boolean(opts.mono);
        const c = col(opts.color || 'white');
        const alpha = clamp(safeNum(opts.alpha, 0.95), 0, 1) * lA;
        const align = opts.align || 'center';
        ctx.save();
        ctx.globalAlpha = alpha;
        ctx.textAlign = align;
        ctx.font = mono
          ? `${weight} ${size}px ui-monospace, SFMono-Regular, monospace`
          : `${weight} ${size}px -apple-system, BlinkMacSystemFont, "SF Pro Display", sans-serif`;
        ctx.fillStyle = c;
        if (opts.glow) { ctx.shadowColor = c; ctx.shadowBlur = 12; }
        ctx.fillText(txt, cx, cy);
        ctx.shadowBlur = 0;
        if (opts.sub) {
          const subSize = clamp(safeNum(opts.subSize, Math.max(11, Math.round(size * 0.56))), 10, 18);
          ctx.font = `400 ${subSize}px -apple-system, BlinkMacSystemFont, sans-serif`;
          ctx.fillStyle = 'rgba(195, 214, 234, 0.60)';
          ctx.fillText(String(opts.sub), cx, cy + subSize + 6);
        }
        ctx.restore();
      },

      arc(nx, ny, nr, a0, a1, opts = {}) {
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        if (prog <= 0.005) return;
        const cx = toX(nx, opts.px), cy = toY(ny, opts.px);
        const r = toR(nr, 0.12);
        const s0 = safeNum(a0, 0);
        const s1 = s0 + (safeNum(a1, Math.PI * 2) - s0) * prog;
        const c = col(opts.color || 'cyan');
        const lw = clamp(safeNum(opts.width, 2.2), 0.6, 16);
        const alpha = clamp(safeNum(opts.alpha, 0.92), 0, 1) * lA;
        const ccw = Boolean(opts.ccw);

        ctx.save();
        ctx.globalAlpha = alpha;
        if (opts.fill) {
          ctx.fillStyle = colAlpha(typeof opts.fill === 'string' ? opts.fill : c, 0.18 * alpha);
          ctx.beginPath();
          ctx.moveTo(cx, cy);
          ctx.arc(cx, cy, r, s0, s1, ccw);
          ctx.closePath();
          ctx.fill();
        }
        if (opts.dash) ctx.setLineDash(Array.isArray(opts.dash) ? opts.dash : [5, 5]);
        ctx.strokeStyle = c;
        ctx.lineWidth = lw;
        ctx.lineCap = 'round';
        if (opts.glow !== false) { ctx.shadowColor = c; ctx.shadowBlur = 10; }
        ctx.beginPath(); ctx.arc(cx, cy, r, s0, s1, ccw); ctx.stroke();
        ctx.shadowBlur = 0;
        ctx.setLineDash([]);
        if (opts.arrow) {
          const ex = cx + Math.cos(s1) * r, ey = cy + Math.sin(s1) * r;
          const tang = s1 + (ccw ? -Math.PI / 2 : Math.PI / 2);
          drawArrowHead(ex, ey, tang, clamp(safeNum(opts.arrowSize, 8.5), 5, 16), c);
        }
        ctx.restore();
      },

      pill(nx, ny, text, opts = {}) {
        const txt = String(text ?? '');
        if (!txt) return null;
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 0.95), 0, 1) * prog * lA;
        ctx.save();
        ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
        const tw = Math.min(bw - 24, ctx.measureText(txt).width + 32);
        const th = 26;
        const prefX = box.left + toX(nx, opts.px) - tw * 0.5;
        const prefY = box.top + toY(ny, opts.px) - th * 0.5;
        const rect = placeRect(prefX, prefY, tw, th, box, placed, opts.tag || `vpill:${txt.slice(0, 14)}`);
        const lx = rect.x - box.left, ly = rect.y - box.top;
        ctx.globalAlpha = alpha;
        ctx.fillStyle = 'rgba(8, 13, 22, 0.90)';
        ctx.strokeStyle = colAlpha(c, 0.55);
        ctx.lineWidth = 1.1;
        ctx.beginPath(); ctx.roundRect(lx, ly, rect.w, rect.h, 13); ctx.fill(); ctx.stroke();
        ctx.fillStyle = c;
        ctx.beginPath(); ctx.arc(lx + 12, ly + 13, 2.8, 0, Math.PI * 2); ctx.fill();
        ctx.textAlign = 'left';
        ctx.fillText(txt, lx + 21, ly + 17, rect.w - 28);
        ctx.restore();
        return rect;
      },

      // 5. Meters & Comparisons: animated gauge/bar/timeline with min/max range, ticks & live counter
      meter(nx, ny, nw, val, max = 100, opts = {}) {
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        const rawVal = safeNum(val, 0);
        const dispVal = opts.id ? V.spring(`meter:${opts.id}`, rawVal, 8.5) : rawVal;
        const minV = safeNum(opts.min, 0);
        const maxV = Math.max(minV + 1e-6, safeNum(max, 100));
        const spanV = maxV - minV;
        const frac = clamp(((dispVal - minV) / spanV) * prog, 0, 1);
        const barW = clamp(nw > 1 ? nw : safeNum(nw, 0.34) * bw, 80, bw - 40);
        const barH = clamp(safeNum(opts.height, 12), 6, 32);
        const align = opts.align || 'center';
        const anchorX = toX(nx, opts.px);
        const x0 = clamp(align === 'left' ? anchorX : (align === 'right' ? anchorX - barW : anchorX - barW * 0.5), 12, bw - barW - 12);
        const y0 = clamp(toY(ny, opts.px) - barH * 0.5, 26, bh - barH - 18);
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 1), 0, 1) * prog * lA;
        const hasFrac = Math.abs(rawVal % 1) > 1e-3 || (opts.target !== undefined && Math.abs(safeNum(opts.target, 0) % 1) > 1e-3);
        const autoDec = spanV <= 2 ? 2 : (hasFrac || spanV <= 10 ? 1 : 0);
        const dec = clamp(Math.floor(safeNum(opts.decimals, autoDec)), 0, 4);
        const unit = opts.unit ? ` ${opts.unit}` : '';
        const valText = opts.format ? String(opts.format(dispVal)) : `${dispVal.toFixed(dec)}${unit}`;

        ctx.save();
        ctx.globalAlpha = alpha;
        // Track
        ctx.fillStyle = 'rgba(255,255,255,0.06)';
        ctx.beginPath(); ctx.roundRect(x0, y0, barW, barH, barH * 0.45); ctx.fill();
        // Scale ticks
        const ticks = clamp(Math.floor(safeNum(opts.ticks, 5)), 0, 20);
        if (ticks > 1) {
          ctx.strokeStyle = 'rgba(200,220,240,0.14)';
          ctx.lineWidth = 1;
          for (let k = 1; k < ticks; k++) {
            const tx = x0 + (k / ticks) * barW;
            ctx.beginPath(); ctx.moveTo(tx, y0 + 2); ctx.lineTo(tx, y0 + barH - 2); ctx.stroke();
          }
        }
        // Luminous fill bar
        const fillW = Math.max(barH * 0.5, frac * barW);
        if (frac > 0.005) {
          const grad = ctx.createLinearGradient(x0, 0, x0 + fillW, 0);
          grad.addColorStop(0, colAlpha(c, 0.55));
          grad.addColorStop(1, c);
          ctx.fillStyle = grad;
          ctx.shadowColor = colAlpha(c, 0.35); ctx.shadowBlur = 8;
          ctx.beginPath(); ctx.roundRect(x0, y0, fillW, barH, barH * 0.45); ctx.fill();
          ctx.shadowBlur = 0;
          // Crisp leading edge highlight
          if (fillW > 8) {
            ctx.fillStyle = '#ffffff';
            ctx.globalAlpha = 0.8 * alpha;
            ctx.fillRect(x0 + fillW - 2, y0 + 2, 2, barH - 4);
            ctx.globalAlpha = alpha;
          }
        }
        // Optional target threshold tick
        if (opts.target !== undefined) {
          const tf = clamp((safeNum(opts.target, minV) - minV) / spanV, 0, 1);
          const tx = x0 + tf * barW;
          ctx.strokeStyle = PALETTE.gold;
          ctx.lineWidth = 1.6;
          ctx.beginPath(); ctx.moveTo(tx, y0 - 4); ctx.lineTo(tx, y0 + barH + 4); ctx.stroke();
        }
        // Integrated label & live counter cleanly above the bar
        if (opts.label) {
          ctx.font = '600 11px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = 'rgba(220,235,250,0.88)';
          ctx.textAlign = 'left';
          ctx.fillText(String(opts.label), x0, y0 - 7, barW * 0.68);
        }
        ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
        ctx.fillStyle = c;
        ctx.textAlign = 'right';
        ctx.fillText(valText, x0 + barW, y0 - 7);
        ctx.restore();
      },

      // 6. Collision-Free Labels & Equations (wired directly into 2D AABB placeRect!)
      label(nx, ny, text, opts = {}) {
        const txt = String(text ?? '');
        if (!txt) return null;
        const size = clamp(safeNum(opts.size, 12), 9, 28);
        const mono = Boolean(opts.mono);
        const c = col(opts.color || 'white');
        const alpha = clamp(safeNum(opts.alpha, 0.94), 0, 1) * lA;
        const align = opts.align || 'center';
        const hasDot = Boolean(opts.dot);

        ctx.save();
        ctx.font = mono
          ? `600 ${size}px ui-monospace, SFMono-Regular, monospace`
          : `600 ${size}px -apple-system, BlinkMacSystemFont, sans-serif`;
        const padX = hasDot ? 24 : 14;
        const tw = Math.min(bw - 20, ctx.measureText(txt).width + padX);
        const th = Math.max(20, Math.round(size * 1.65));
        const anchorX = box.left + toX(nx, opts.px);
        const anchorY = box.top + toY(ny, opts.px);
        const prefX = align === 'left' ? anchorX : (align === 'right' ? anchorX - tw : anchorX - tw * 0.5);
        const prefY = anchorY - th * 0.5;
        const rect = placeRect(prefX, prefY, tw, th, box, placed, opts.tag || `vlbl:${txt.slice(0, 14)}`);
        const lx = rect.x - box.left, ly = rect.y - box.top;

        ctx.globalAlpha = alpha;
        if (opts.bg !== false) {
          ctx.fillStyle = 'rgba(5, 7, 11, 0.78)';
          ctx.beginPath(); ctx.roundRect(lx, ly, rect.w, rect.h, 6); ctx.fill();
        }
        if (hasDot) {
          ctx.fillStyle = c;
          ctx.shadowColor = c; ctx.shadowBlur = 6;
          ctx.beginPath(); ctx.arc(lx + 9, ly + rect.h * 0.5, 3.0, 0, Math.PI * 2); ctx.fill();
          ctx.shadowBlur = 0;
          ctx.textAlign = 'left';
          ctx.fillStyle = c;
          ctx.fillText(txt, lx + 17, ly + rect.h * 0.5 + size * 0.35, rect.w - 22);
        } else {
          ctx.textAlign = 'center';
          ctx.fillStyle = c;
          ctx.fillText(txt, lx + rect.w * 0.5, ly + rect.h * 0.5 + size * 0.35, rect.w - 10);
        }
        ctx.restore();
        return rect;
      },

      eq(nx, ny, text, opts = {}) {
        const txt = String(text ?? '');
        if (!txt) return null;
        const prog = clamp(safeNum(opts.p ?? opts.progress, 1), 0, 1);
        const size = clamp(safeNum(opts.size, 19), 13, 30);
        const c = col(opts.color || 'cyan');
        const alpha = clamp(safeNum(opts.alpha, 0.96), 0, 1) * prog * lA;

        ctx.save();
        ctx.font = `500 ${size}px "STIX Two Math", "Cambria Math", Georgia, -apple-system, serif`;
        const tw = Math.min(bw - 24, ctx.measureText(txt).width + 24);
        const th = Math.max(30, Math.round(size * 1.7));
        const prefX = box.left + toX(nx, opts.px) - tw * 0.5;
        const prefY = box.top + toY(ny, opts.px) - th * 0.5;
        const rect = placeRect(prefX, prefY, tw, th, box, placed, opts.tag || `veq:${txt.slice(0, 14)}`);
        const lx = rect.x - box.left, ly = rect.y - box.top;
        const rcx = lx + rect.w * 0.5;

        ctx.globalAlpha = alpha;
        ctx.textAlign = 'center';
        ctx.fillStyle = c;
        ctx.shadowColor = colAlpha(c, 0.42); ctx.shadowBlur = 14;
        ctx.fillText(txt, rcx, ly + th * 0.66, rect.w - 8);
        ctx.shadowBlur = 0;

        if (opts.underline !== false) {
          const ruleHalf = Math.min(rect.w * 0.44, 180) * prog;
          ctx.strokeStyle = colAlpha(c, 0.42);
          ctx.lineWidth = 1.2;
          ctx.beginPath();
          ctx.moveTo(rcx - ruleHalf, ly + th - 3);
          ctx.lineTo(rcx + ruleHalf, ly + th - 3);
          ctx.stroke();
        }
        ctx.restore();
        return rect;
      },
    };
    return V;
  }

  function runSandboxedDraw(fn, box, dt, beatIdx, beatProg, speechProg, mouse, placed, layerAlpha) {
    ctx.save();
    ctx.translate(box.left, box.top);
    ctx.beginPath();
    ctx.rect(0, 0, box.w, box.h);
    ctx.clip();
    if (layerAlpha < 0.999) ctx.globalAlpha = clamp(layerAlpha, 0, 1);
    const V = createVisualLib(box, dt, beatIdx, beatProg, speechProg, mouse, placed, layerAlpha);
    let errMsg = null;
    try {
      fn(V, SM.simTime, beatIdx, beatProg);
    } catch (err) {
      errMsg = `Runtime error: ${err && err.message ? err.message : String(err)}`;
    }
    ctx.restore();
    return errMsg;
  }

  function renderScene(dt) {
    ctx.fillStyle = '#05070b';
    ctx.fillRect(0, 0, W, H);
    const box = stageBox();

    // Sandboxed Procedural Mode: per-beat `beat.draw` OR scene-level `scene.draw` using unified V
    const activeBeatDraw = SM.beatDrawFns[SM.beatIdx] || null;
    const activeDrawFn = activeBeatDraw || SM.drawFn;
    const isCodeScene = hasProceduralScene(SM.scene);
    if (activeDrawFn || (isCodeScene && SM.drawError)) {
      INTERACT.lastPlot = null; INTERACT.lastCurves = [];
      const placed = [];
      if (!activeDrawFn) {
        lastPlacedRects = placed;
        drawIdlePresence(box);
        return;
      }
      const mx = INTERACT.hoverX !== null ? INTERACT.hoverX - box.left : box.w * 0.5;
      const my = INTERACT.hoverY !== null ? INTERACT.hoverY - box.top : box.h * 0.5;
      const active = INTERACT.hoverX !== null && INTERACT.hoverX >= box.left && INTERACT.hoverX <= box.right && INTERACT.hoverY >= box.top && INTERACT.hoverY <= box.bot;
      const mouse = {
        x: mx, y: my,
        nx: clamp(mx / Math.max(1, box.w), 0, 1),
        ny: clamp(my / Math.max(1, box.h), 0, 1),
        down: INTERACT.down,
        active,
      };
      const speechProg = SM.speechProgress;
      const beatProg = (SM.state === 'SPEAKING' || SM.state === 'FROZEN')
        ? clamp(speechProg, 0, 1)
        : clamp((SM.simTime - SM.beatStartSim) / 0.85 || 1, 0, 1);

      let layerAlpha = 1;
      // Smooth 320ms crossfade when switching between distinct per-beat procedural draw functions
      if (SM.prevDrawFn && SM.prevDrawFn !== activeDrawFn) {
        const transDur = 0.32;
        const elapsed = SM.simTime - SM.beatTransStart;
        if (elapsed >= 0 && elapsed < transDur) {
          const k = easeVal(elapsed / transDur, 'outCubic');
          runSandboxedDraw(SM.prevDrawFn, box, 0, SM.prevDrawBeat, 1, 1, mouse, [], 1 - k);
          layerAlpha = k;
        } else {
          SM.prevDrawFn = null;
        }
      }

      const errMsg = runSandboxedDraw(activeDrawFn, box, dt, SM.beatIdx, beatProg, speechProg, mouse, placed, layerAlpha);
      lastPlacedRects = placed;
      if (errMsg) {
        SM.drawError = errMsg;
        SM.drawErrLogged = true;
        drawIdlePresence(box);
      }
      return;
    }

    const rawOps = compileOps();
    lastPlacedRects = [];
    if (!rawOps.length) {
      morphCache.clear();
      INTERACT.lastPlot = null;
      INTERACT.lastCurves = [];
      drawIdlePresence(box);
      return;
    }

    const ops = rawOps.map(o => morphOp(o, dt));
    pruneMorphCache(ops);
    const sx = v => box.left + clamp(safeNum(v, 0.5), 0.02, 0.98) * box.w;
    const sy = v => box.top + clamp(safeNum(v, 0.5), 0.02, 0.98) * box.h;
    const isFrozen = SM.state === 'FROZEN';
    const placed = [];

    // Reserve clean top equation band when an eq sits above axes/nodes
    const hasTopEq = ops.some(o => o.op === 'eq' && safeNum(o.y, 0.10) <= 0.24);
    const hasCurvesWithLabels = ops.some(o => o.op === 'curve' && Boolean(o.label));
    const topEqBandH = hasTopEq ? 50 : 0;
    const rightLegendReserve = hasCurvesWithLabels ? Math.min(200, Math.max(148, box.w * 0.16)) : 28;

    // Pass 0: Gravity Lens / Black Hole, Axes (3B1B progressive draw-out from origin) & Vector Fields
    let axes = null;
    for (const p of ops) {
      if (p.op === 'black_hole' || p.op === 'gravity_lens') {
        drawGravityLens(p, box, sx, sy);
      } else if (p.op === 'axes') {
        const wN = clamp(safeNum(p.w, 0.68), 0.30, 0.92);
        const hN = clamp(safeNum(p.h, 0.54), 0.28, 0.86);
        let cxN = safeNum(p.x, 0.5);
        let cyN = safeNum(p.y, 0.54);
        if (cxN < 0.35 && cxN + wN <= 1.05) cxN += wN * 0.5;
        if (cyN < 0.35 && cyN + hN <= 1.05) cyN += hN * 0.5;
        const maxW = Math.max(240, box.w - rightLegendReserve - 44);
        const maxH = Math.max(160, box.h - topEqBandH - 54);
        const w = Math.min(wN * box.w, maxW);
        const h = Math.min(hN * box.h, maxH);
        const minCx = box.left + 36 + w * 0.5;
        const maxCx = Math.max(minCx, box.right - rightLegendReserve - w * 0.5);
        const minCy = box.top + topEqBandH + 14 + h * 0.5;
        const maxCy = Math.max(minCy, box.bot - 36 - h * 0.5);
        const cx = clamp(box.left + cxN * box.w, minCx, maxCx);
        const cy = clamp(box.top + cyN * box.h, minCy, maxCy);
        axes = { cx, cy, w, h, left: cx - w * 0.5, right: cx + w * 0.5, top: cy - h * 0.5, bot: cy + h * 0.5 };
        const pr = p._prog;

        ctx.save();
        ctx.globalAlpha = pr * 0.95;
        // Minor & major 3Blue1Brown coordinate grid
        ctx.lineWidth = 1;
        for (let i = -8; i <= 8; i++) {
          const gx = cx + (i / 8) * (w * 0.5);
          ctx.strokeStyle = (i % 2 === 0) ? 'rgba(88,196,221,0.095)' : 'rgba(88,196,221,0.035)';
          ctx.beginPath(); ctx.moveTo(gx, axes.top); ctx.lineTo(gx, axes.bot); ctx.stroke();
        }
        for (let j = -4; j <= 4; j++) {
          const gy = cy + (j / 4) * (h * 0.5);
          ctx.strokeStyle = (j % 2 === 0) ? 'rgba(88,196,221,0.095)' : 'rgba(88,196,221,0.035)';
          ctx.beginPath(); ctx.moveTo(axes.left, gy); ctx.lineTo(axes.right, gy); ctx.stroke();
        }
        // Progressive X & Y axis sketch outward from origin
        const baseY = axes.bot - h * 0.16;
        const xSpan = (w * 0.5) * pr;
        const yUp = (baseY - axes.top) * pr;
        const yDn = (axes.bot - baseY) * pr;
        ctx.strokeStyle = 'rgba(215,232,248,0.52)';
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        ctx.moveTo(cx - xSpan, baseY); ctx.lineTo(cx + xSpan, baseY);
        ctx.moveTo(cx, baseY + yDn); ctx.lineTo(cx, baseY - yUp);
        ctx.stroke();
        // Hairline tick marks along X and Y axes
        ctx.strokeStyle = 'rgba(215,232,248,0.34)';
        ctx.lineWidth = 1;
        for (let i = -4; i <= 4; i++) {
          if (i === 0) continue;
          const tx = cx + (i / 4) * xSpan;
          ctx.beginPath(); ctx.moveTo(tx, baseY - 3.5); ctx.lineTo(tx, baseY + 3.5); ctx.stroke();
        }
        for (let j = 1; j <= 3; j++) {
          const ty = baseY - (j / 3.2) * yUp;
          if (ty > axes.top + 8) {
            ctx.beginPath(); ctx.moveTo(cx - 3.5, ty); ctx.lineTo(cx + 3.5, ty); ctx.stroke();
          }
        }
        // Glowing origin dot
        ctx.fillStyle = PALETTE.cyan;
        ctx.globalAlpha = 0.7 * pr;
        ctx.beginPath(); ctx.arc(cx, baseY, 2.4, 0, Math.PI * 2); ctx.fill();
        ctx.globalAlpha = pr * 0.95;

        if (pr > 0.25) {
          drawArrowHead(cx + xSpan, baseY, 0, 8, 'rgba(215,232,248,0.68)');
          drawArrowHead(cx, baseY - yUp, -Math.PI / 2, 8, 'rgba(215,232,248,0.68)');
        }
        ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
        ctx.fillStyle = 'rgba(195,214,234,0.68)';
        if (p.xlabel) { ctx.textAlign = 'right'; ctx.fillText(String(p.xlabel), axes.right, baseY + 19); }
        if (p.ylabel) { ctx.textAlign = 'left'; ctx.fillText(String(p.ylabel), cx + 10, axes.top + 11); }
        ctx.restore();
      } else if (p.op === 'field') {
        const c = col(p.color || 'cyan');
        const cols = 14, rows = 8;
        const fieldVec = (nx, ny) => {
          if (p.kind === 'radial') return [nx, ny];
          if (p.kind === 'vortex') return [-ny, nx];
          if (p.kind === 'dipole') {
            const r2 = nx * nx + ny * ny + 0.14;
            return [(nx * nx - ny * ny) / r2, (2 * nx * ny) / r2];
          }
          return [1, 0.42 * Math.sin(nx * 3.1 - SM.simTime * 1.8)];
        };
        ctx.save();
        // Vector lattice
        for (let i = 0; i < cols; i++) {
          for (let j = 0; j < rows; j++) {
            const nx = (i + 0.5) / cols * 2 - 1, ny = (j + 0.5) / rows * 2 - 1;
            const px = box.left + (i + 0.5) / cols * box.w, py = box.top + (j + 0.5) / rows * box.h;
            const [vx, vy] = fieldVec(nx, ny);
            const mag = Math.hypot(vx, vy) || 1;
            const visLen = clamp(9 + Math.min(1.4, mag) * 7, 10, 19);
            const dx = (vx / mag) * visLen, dy = (vy / mag) * visLen;
            ctx.strokeStyle = c;
            ctx.globalAlpha = clamp(0.16 + Math.min(1, mag) * 0.22, 0.15, 0.42) * p._prog;
            ctx.lineWidth = 1.2;
            ctx.beginPath(); ctx.moveTo(px - dx * 0.5, py - dy * 0.5); ctx.lineTo(px + dx * 0.5, py + dy * 0.5); ctx.stroke();
            drawArrowHead(px + dx * 0.5, py + dy * 0.5, Math.atan2(dy, dx), 4.5, c);
          }
        }
        // Subtle 60fps streamline tracer sparks drifting along the field
        const sparkCount = 24;
        for (let s = 0; s < sparkCount; s++) {
          const seed = s * 1.6180339;
          const life = (SM.simTime * 0.22 + (seed % 1)) % 1;
          let nx = ((Math.sin(seed * 12.9898) * 43758.5453) % 1);
          let ny = ((Math.sin(seed * 78.233) * 43758.5453) % 1);
          nx = (nx < 0 ? nx + 1 : nx) * 1.8 - 0.9;
          ny = (ny < 0 ? ny + 1 : ny) * 1.6 - 0.8;
          const steps = Math.floor(life * 18);
          const trail = [];
          for (let k = 0; k <= steps; k++) {
            trail.push([box.left + (nx + 1) * 0.5 * box.w, box.top + (ny + 1) * 0.5 * box.h]);
            const [vx, vy] = fieldVec(nx, ny);
            const m = Math.hypot(vx, vy) || 1;
            nx += (vx / m) * 0.032;
            ny += (vy / m) * 0.032;
          }
          if (trail.length >= 2) {
            const fade = Math.sin(life * Math.PI) * p._prog;
            ctx.beginPath();
            trail.forEach(([tx, ty], idx) => idx === 0 ? ctx.moveTo(tx, ty) : ctx.lineTo(tx, ty));
            ctx.strokeStyle = c;
            ctx.globalAlpha = 0.42 * fade;
            ctx.lineWidth = 1.4;
            ctx.stroke();
            const head = trail[trail.length - 1];
            ctx.fillStyle = '#ffffff';
            ctx.globalAlpha = 0.78 * fade;
            ctx.beginPath(); ctx.arc(head[0], head[1], 1.8, 0, Math.PI * 2); ctx.fill();
          }
        }
        ctx.restore();
      }
    }

    // Pass 1: Curves (STRICTLY plotted & clipped inside activeAxes, with 3B1B dual-pass glow & tracer!)
    const plot = axes || {
      left: box.left + box.w * 0.10,
      right: box.right - rightLegendReserve,
      top: box.top + topEqBandH + box.h * 0.08,
      bot: box.bot - box.h * 0.10,
      w: Math.max(220, box.w * 0.90 - rightLegendReserve),
      h: Math.max(160, box.h - topEqBandH - box.h * 0.18),
    };
    const curveBaseY = plot.bot - plot.h * 0.16;
    const curveTopY = plot.top + plot.h * 0.08;
    const curveSpanY = Math.max(40, curveBaseY - curveTopY);
    INTERACT.lastPlot = axes ? Object.assign({}, plot, { baseY: curveBaseY, topY: curveTopY, spanY: curveSpanY }) : null;
    INTERACT.lastCurves = [];
    let legendIdx = 0;
    for (const p of ops) {
      if (p.op !== 'curve') continue;
      const c = col(p.color || 'cyan');
      const effPhase = safeNum(p.phase, 0) + INTERACT.phaseOffset;
      INTERACT.lastCurves.push({ fn: p.fn, amp: p.amp, freq: p.freq, phase: effPhase, color: c, label: p.label || p.id || 'y' });
      const steps = 180;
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
          ? clamp((raw + 0.55) / 1.55, 0, 1)
          : clamp(0.5 + raw * 0.44, 0, 1);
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
        grad.addColorStop(0, c + '44');
        grad.addColorStop(0.65, c + '14');
        grad.addColorStop(1, c + '02');
        ctx.fillStyle = grad;
        ctx.fill();
      }

      // Outer luminous aura pass
      ctx.beginPath();
      pts.forEach(([px, py], i) => i === 0 ? ctx.moveTo(px, py) : ctx.lineTo(px, py));
      ctx.strokeStyle = c;
      ctx.globalAlpha = 0.32;
      ctx.lineWidth = 6.5;
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      ctx.stroke();

      // Razor-sharp anti-aliased core pass
      ctx.beginPath();
      pts.forEach(([px, py], i) => i === 0 ? ctx.moveTo(px, py) : ctx.lineTo(px, py));
      ctx.globalAlpha = 0.96;
      ctx.lineWidth = 2.4;
      ctx.shadowColor = c;
      ctx.shadowBlur = 10;
      ctx.stroke();
      ctx.shadowBlur = 0;

      // Leading 3B1B pen-tip spark while sketching in, or subtle harmonic tracer bead once drawn
      if (pts.length > 4) {
        if (p._prog > 0.03 && p._prog < 0.985) {
          const tip = pts[pts.length - 1];
          ctx.shadowColor = c; ctx.shadowBlur = 16;
          ctx.fillStyle = '#ffffff';
          ctx.beginPath(); ctx.arc(tip[0], tip[1], 3.8, 0, Math.PI * 2); ctx.fill();
        } else if (c !== PALETTE.dim) {
          const u = ((SM.simTime * 0.24 + legendIdx * 0.31) % 1);
          const tidx = Math.min(pts.length - 1, Math.floor(u * (pts.length - 1)));
          const [tx, ty] = pts[tidx];
          ctx.shadowColor = c; ctx.shadowBlur = 14;
          ctx.fillStyle = c;
          ctx.globalAlpha = 0.45;
          ctx.beginPath(); ctx.arc(tx, ty, 6.2, 0, Math.PI * 2); ctx.fill();
          ctx.fillStyle = '#ffffff';
          ctx.globalAlpha = 0.95;
          ctx.beginPath(); ctx.arc(tx, ty, 2.6, 0, Math.PI * 2); ctx.fill();
        }
      }
      ctx.restore();

      if (p.label) {
        ctx.save();
        ctx.font = '600 11px -apple-system, BlinkMacSystemFont, sans-serif';
        const lbl = String(p.label);
        const tw = Math.min(rightLegendReserve - 18, ctx.measureText(lbl).width + 24);
        const lx = Math.min(plot.right + 14, box.right - tw - 6);
        const ly = plot.top + 12 + legendIdx * 28;
        const rect = placeRect(lx, ly, tw, 22, box, placed, `legend:${p.id || legendIdx}`);
        legendIdx++;
        ctx.globalAlpha = p._prog;
        ctx.fillStyle = c;
        ctx.shadowColor = c; ctx.shadowBlur = 8;
        ctx.beginPath(); ctx.arc(rect.x + 6, rect.y + 11, 3.8, 0, Math.PI * 2); ctx.fill();
        ctx.shadowBlur = 0;
        ctx.textAlign = 'left';
        ctx.fillStyle = 'rgba(232,241,250,0.90)';
        ctx.fillText(lbl, rect.x + 16, rect.y + 15, rect.w - 18);
        ctx.restore();
      }
    }

    // Pass 2: Pre-resolve Node geometry (handles normalized r <= 0.45, safe bounds & repulsion)
    const nodeLayouts = new Map();
    const nodeList = [];
    for (let idx = 0; idx < ops.length; idx++) {
      const p = ops[idx];
      if (p.op !== 'node') continue;
      const baseR = resolveRadius(p.r, box, 32);
      const r = baseR * (0.72 + 0.28 * p._prog);
      const isBox = p.shape === 'box';
      ctx.save();
      ctx.font = '600 12px -apple-system, BlinkMacSystemFont, sans-serif';
      const lblW = p.label ? ctx.measureText(String(p.label)).width : 0;
      ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
      const metW = p.metric ? ctx.measureText(String(p.metric)).width : 0;
      ctx.restore();
      const bw = isBox ? clamp(Math.max(104, r * 3.2, lblW + 30, metW + 30), 104, Math.min(240, box.w * 0.34)) : r * 2;
      const bh = isBox ? clamp(Math.max(52, r * 1.7), 52, 92) : r * 2;
      const halfW = Math.max(bw * 0.5, lblW * 0.5 + 8);
      const padTop = bh * 0.5 + 14;
      const padBot = bh * 0.5 + (!isBox && p.label ? 30 : 12);
      const driftY = isFrozen ? 0 : Math.sin(SM.simTime * 1.45 + idx * 1.7) * 1.8;
      const cx = clamp(sx(p.x), box.left + halfW + 8, box.right - halfW - 8);
      const cy = clamp(sy(p.y) + driftY, box.top + topEqBandH + padTop, box.bot - padBot);
      const layout = { p, idx, cx, cy, r, isBox, bw, bh, halfW, padTop, padBot };
      nodeList.push(layout);
      if (p.id) nodeLayouts.set(p.id, layout);
    }
    // Lightweight deterministic separation pass so sibling nodes never overlap
    for (let iter = 0; iter < 5; iter++) {
      for (let i = 0; i < nodeList.length; i++) {
        for (let j = i + 1; j < nodeList.length; j++) {
          const a = nodeList[i], b = nodeList[j];
          const dx = b.cx - a.cx, dy = b.cy - a.cy;
          const dist = Math.hypot(dx, dy) || 0.001;
          const minDist = (a.isBox ? a.bw * 0.52 : a.r) + (b.isBox ? b.bw * 0.52 : b.r) + 34;
          if (dist < minDist) {
            const push = (minDist - dist) * 0.5;
            const ux = dx / dist, uy = dy / dist;
            a.cx = clamp(a.cx - ux * push, box.left + a.halfW + 8, box.right - a.halfW - 8);
            a.cy = clamp(a.cy - uy * push, box.top + topEqBandH + a.padTop, box.bot - a.padBot);
            b.cx = clamp(b.cx + ux * push, box.left + b.halfW + 8, box.right - b.halfW - 8);
            b.cy = clamp(b.cy + uy * push, box.top + topEqBandH + b.padTop, box.bot - b.padBot);
          }
        }
      }
    }
    for (const nl of nodeList) {
      placed.push({
        x: nl.cx - nl.halfW,
        y: nl.cy - nl.bh * 0.5 - 6,
        w: nl.halfW * 2,
        h: nl.bh + (!nl.isBox && nl.p.label ? 30 : 12),
        tag: `node:${nl.p.id || nl.idx}`,
      });
    }

    // Helper: trim a ray from node center to its outer rim + gap
    const rimPoint = (nl, ang, gap = 7) => {
      if (!nl.isBox) {
        const rr = nl.r + 7 + gap;
        return [nl.cx + Math.cos(ang) * rr, nl.cy + Math.sin(ang) * rr];
      }
      const hw = nl.bw * 0.5 + gap, hh = nl.bh * 0.5 + gap;
      const ca = Math.cos(ang), sa = Math.sin(ang);
      const tx = Math.abs(ca) > 1e-4 ? hw / Math.abs(ca) : 1e6;
      const ty = Math.abs(sa) > 1e-4 ? hh / Math.abs(sa) : 1e6;
      const t = Math.min(tx, ty);
      return [nl.cx + ca * t, nl.cy + sa * t];
    };

    // Detect bidirectional flows so A->B and B->A arch gracefully in opposite directions
    const flowPairs = new Set();
    for (const p of ops) if (p.op === 'flow' && p.from && p.to) flowPairs.add(`${p.from}->${p.to}`);

    // Pass 2b: Flows & Vectors (drawn cleanly underneath nodes)
    for (const p of ops) {
      if (p.op === 'flow') {
        const a = nodeLayouts.get(p.from), b = nodeLayouts.get(p.to);
        if (!a || !b) continue;
        const baseAng = Math.atan2(b.cy - a.cy, b.cx - a.cx);
        const [x1, y1] = rimPoint(a, baseAng, 7);
        const [x2, y2] = rimPoint(b, baseAng + Math.PI, 9);
        const dist = Math.hypot(x2 - x1, y2 - y1);
        if (dist < 10) continue;
        const c = col(p.color || 'cyan');
        const hasReverse = flowPairs.has(`${p.to}->${p.from}`);
        const arch = hasReverse ? Math.min(44, dist * 0.22) : Math.min(18, dist * 0.06);
        const nx = -(y2 - y1) / dist, ny = (x2 - x1) / dist;
        const cpx = (x1 + x2) * 0.5 + nx * arch;
        const cpy = (y1 + y2) * 0.5 + ny * arch;
        const qPt = u => {
          const m = 1 - u;
          return [m * m * x1 + 2 * m * u * cpx + u * u * x2, m * m * y1 + 2 * m * u * cpy + u * u * y2];
        };

        ctx.save();
        // Soft outer filament glow
        ctx.strokeStyle = c;
        ctx.globalAlpha = 0.14 * p._prog;
        ctx.lineWidth = 5.5;
        ctx.lineCap = 'round';
        ctx.beginPath(); ctx.moveTo(x1, y1); ctx.quadraticCurveTo(cpx, cpy, x2, y2); ctx.stroke();

        // Crisp inner filament
        ctx.globalAlpha = 0.46 * p._prog;
        ctx.lineWidth = 1.6;
        ctx.beginPath(); ctx.moveTo(x1, y1); ctx.quadraticCurveTo(cpx, cpy, x2, y2); ctx.stroke();

        // Target perimeter arrowhead
        const endAng = Math.atan2(y2 - cpy, x2 - cpx);
        ctx.globalAlpha = 0.78 * p._prog;
        drawArrowHead(x2, y2, endAng, 8.5, c);

        // Velocity-eased luminous energy packets with tapered comet tails
        const pkts = clamp(Math.round(safeNum(p.packets, 2)), 1, 6);
        for (let k = 0; k < pkts; k++) {
          const rawU = ((SM.simTime * 0.42 + k / pkts) % 1);
          // Smooth S-curve velocity ease
          const u = rawU < 0.5 ? 2 * rawU * rawU : 1 - Math.pow(-2 * rawU + 2, 2) / 2;
          const tailLen = 0.11;
          ctx.beginPath();
          for (let s = 0; s <= 6; s++) {
            const tu = clamp(u - (s / 6) * tailLen, 0, 1);
            const [tx, ty] = qPt(tu);
            s === 0 ? ctx.moveTo(tx, ty) : ctx.lineTo(tx, ty);
          }
          ctx.strokeStyle = c;
          ctx.globalAlpha = 0.55 * p._prog;
          ctx.lineWidth = 2.6;
          ctx.stroke();

          const [px, py] = qPt(u);
          ctx.globalAlpha = 0.96 * p._prog;
          ctx.fillStyle = '#ffffff';
          ctx.shadowColor = c; ctx.shadowBlur = 12;
          ctx.beginPath(); ctx.arc(px, py, 3.0, 0, Math.PI * 2); ctx.fill();
          ctx.shadowBlur = 0;
        }

        if (p.label) {
          const [mx, my] = qPt(0.5);
          ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
          const lbl = String(p.label);
          const tw = ctx.measureText(lbl).width + 14;
          const rect = placeRect(mx - tw * 0.5, my - 24, tw, 18, box, placed, `flow:${p.from}-${p.to}`);
          ctx.globalAlpha = 0.86 * p._prog;
          ctx.fillStyle = 'rgba(5,7,11,0.78)';
          ctx.beginPath(); ctx.roundRect(rect.x, rect.y, rect.w, rect.h, 6); ctx.fill();
          ctx.fillStyle = c;
          ctx.textAlign = 'center';
          ctx.fillText(lbl, rect.x + rect.w * 0.5, rect.y + 13);
        }
        ctx.restore();
      } else if (p.op === 'vector') {
        const x1 = sx(p.x1 ?? 0.5), y1 = sy(p.y1 ?? 0.5);
        const tx = sx(p.x2 ?? 0.7), ty = sy(p.y2 ?? 0.35);
        const x2 = x1 + (tx - x1) * p._prog, y2 = y1 + (ty - y1) * p._prog;
        const c = col(p.color || 'gold');
        ctx.save();
        // Origin anchor dot
        ctx.fillStyle = c;
        ctx.globalAlpha = 0.65 * p._prog;
        ctx.beginPath(); ctx.arc(x1, y1, 3.2, 0, Math.PI * 2); ctx.fill();
        // Tapered luminous shaft
        const grad = ctx.createLinearGradient(x1, y1, x2, y2);
        grad.addColorStop(0, c + '55');
        grad.addColorStop(1, c);
        ctx.globalAlpha = 0.95 * p._prog;
        ctx.strokeStyle = grad;
        ctx.lineWidth = 2.6;
        ctx.lineCap = 'round';
        ctx.shadowColor = c; ctx.shadowBlur = 10;
        ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
        drawArrowHead(x2, y2, Math.atan2(y2 - y1, x2 - x1), 10.5, c);
        if (p.label) {
          ctx.shadowBlur = 0;
          ctx.font = '600 12px ui-monospace, SFMono-Regular, monospace';
          const lbl = String(p.label);
          const tw = ctx.measureText(lbl).width + 14;
          const rect = placeRect(x2 + 10, y2 - 14, tw, 20, box, placed, `vec:${p.id || lbl}`);
          ctx.fillStyle = 'rgba(5,7,11,0.78)';
          ctx.beginPath(); ctx.roundRect(rect.x, rect.y, rect.w, rect.h, 6); ctx.fill();
          ctx.fillStyle = c;
          ctx.textAlign = 'center';
          ctx.fillText(lbl, rect.x + rect.w * 0.5, rect.y + 14);
        }
        ctx.restore();
      }
    }

    // Pass 2c: Nodes (3B1B harmonic rings & precision glass instrument boxes)
    for (const nl of nodeList) {
      const { p, idx, cx, cy, r, isBox, bw, bh } = nl;
      const c = col(p.color || 'cyan');
      ctx.save();
      ctx.globalAlpha = p._prog;

      if (isBox) {
        const x0 = cx - bw * 0.5, y0 = cy - bh * 0.5;
        // Subtle ambient glow behind chassis
        ctx.shadowColor = c + '55';
        ctx.shadowBlur = 16;
        ctx.fillStyle = 'rgba(9, 15, 25, 0.90)';
        ctx.beginPath(); ctx.roundRect(x0, y0, bw, bh, 8); ctx.fill();
        ctx.shadowBlur = 0;

        // Subtle clipped micro-scanlines inside box
        ctx.save();
        ctx.beginPath(); ctx.roundRect(x0, y0, bw, bh, 8); ctx.clip();
        ctx.strokeStyle = c + '14';
        ctx.lineWidth = 1;
        for (let syLine = y0 + 5; syLine < y0 + bh; syLine += 5) {
          ctx.beginPath(); ctx.moveTo(x0, syLine); ctx.lineTo(x0 + bw, syLine); ctx.stroke();
        }
        ctx.restore();

        // Hairline perimeter border
        ctx.strokeStyle = c + '55';
        ctx.lineWidth = 1.2;
        ctx.beginPath(); ctx.roundRect(x0, y0, bw, bh, 8); ctx.stroke();

        // Precision L-shaped corner brackets
        const bk = 10;
        ctx.strokeStyle = c;
        ctx.lineWidth = 2.0;
        ctx.beginPath();
        ctx.moveTo(x0, y0 + bk); ctx.lineTo(x0, y0); ctx.lineTo(x0 + bk, y0);
        ctx.moveTo(x0 + bw - bk, y0); ctx.lineTo(x0 + bw, y0); ctx.lineTo(x0 + bw, y0 + bk);
        ctx.moveTo(x0, y0 + bh - bk); ctx.lineTo(x0, y0 + bh); ctx.lineTo(x0 + bk, y0 + bh);
        ctx.moveTo(x0 + bw - bk, y0 + bh); ctx.lineTo(x0 + bw, y0 + bh); ctx.lineTo(x0 + bw, y0 + bh - bk);
        ctx.stroke();

        // Live status pip
        const pipPulse = isFrozen ? 0.9 : (0.55 + 0.45 * Math.sin(SM.simTime * 3.2 + idx));
        ctx.fillStyle = c;
        ctx.globalAlpha = pipPulse * p._prog;
        ctx.beginPath(); ctx.arc(x0 + bw - 9, y0 + 9, 2.3, 0, Math.PI * 2); ctx.fill();
        ctx.globalAlpha = p._prog;

        ctx.textAlign = 'center';
        if (p.label) {
          ctx.fillStyle = '#e8f1fa';
          ctx.font = '600 12px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillText(String(p.label), cx, p.metric ? cy - 3 : cy + 4, bw - 18);
        }
        if (p.metric) {
          ctx.fillStyle = c;
          ctx.font = '600 10.5px ui-monospace, SFMono-Regular, monospace';
          ctx.fillText(String(p.metric), cx, p.label ? cy + 15 : cy + 4, bw - 18);
        }
      } else {
        // Soft outer aura
        const aura = ctx.createRadialGradient(cx, cy, r * 0.4, cx, cy, r * 1.9);
        aura.addColorStop(0, c + '24');
        aura.addColorStop(1, 'rgba(5,7,11,0)');
        ctx.fillStyle = aura;
        ctx.beginPath(); ctx.arc(cx, cy, r * 1.9, 0, Math.PI * 2); ctx.fill();

        // Outer harmonic degree ticks (24 ticks)
        const tickR = r + 6;
        ctx.strokeStyle = c;
        for (let tIdx = 0; tIdx < 24; tIdx++) {
          const a = (tIdx / 24) * Math.PI * 2 + SM.simTime * 0.12 * (idx % 2 === 0 ? 1 : -1);
          const maj = tIdx % 6 === 0;
          ctx.globalAlpha = (maj ? 0.45 : 0.16) * p._prog;
          ctx.lineWidth = maj ? 1.3 : 0.8;
          ctx.beginPath();
          ctx.moveTo(cx + Math.cos(a) * tickR, cy + Math.sin(a) * tickR);
          ctx.lineTo(cx + Math.cos(a) * (tickR + (maj ? 5 : 2.5)), cy + Math.sin(a) * (tickR + (maj ? 5 : 2.5)));
          ctx.stroke();
        }

        // Slow counter-rotating orbital phase arcs
        const rot = SM.simTime * (0.35 + (idx % 3) * 0.08) * (idx % 2 === 0 ? 1 : -1);
        ctx.globalAlpha = 0.52 * p._prog;
        ctx.lineWidth = 1.4;
        ctx.beginPath(); ctx.arc(cx, cy, r + 4, rot, rot + Math.PI * 0.45); ctx.stroke();
        ctx.beginPath(); ctx.arc(cx, cy, r + 4, rot + Math.PI, rot + Math.PI * 1.45); ctx.stroke();

        // Deep glass core gradient
        ctx.globalAlpha = p._prog;
        const core = ctx.createRadialGradient(cx - r * 0.25, cy - r * 0.25, r * 0.1, cx, cy, r);
        core.addColorStop(0, 'rgba(18, 28, 44, 0.94)');
        core.addColorStop(1, 'rgba(7, 11, 19, 0.94)');
        ctx.fillStyle = core;
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.fill();

        // Glowing primary rim + inner hairline ring
        ctx.strokeStyle = c;
        ctx.lineWidth = 2.1;
        ctx.shadowColor = c; ctx.shadowBlur = 12;
        ctx.beginPath(); ctx.arc(cx, cy, r, 0, Math.PI * 2); ctx.stroke();
        ctx.shadowBlur = 0;

        ctx.strokeStyle = c + '3a';
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.arc(cx, cy, Math.max(6, r - 6), 0, Math.PI * 2); ctx.stroke();

        // Auto-fitted metric inside ring
        ctx.textAlign = 'center';
        if (p.metric) {
          const metStr = String(p.metric);
          const fontSize = metStr.length > 10 ? 9.5 : 10.5;
          ctx.fillStyle = c;
          ctx.font = `600 ${fontSize}px ui-monospace, SFMono-Regular, monospace`;
          ctx.fillText(metStr, cx, cy + 3.5, Math.max(24, r * 1.65));
        }
        // Crisp label below ring with subtle dark halo backing
        if (p.label) {
          const lblStr = String(p.label);
          ctx.font = '600 11.5px -apple-system, BlinkMacSystemFont, sans-serif';
          const tw = ctx.measureText(lblStr).width + 14;
          const ly = cy + r + 15;
          ctx.fillStyle = 'rgba(5,7,11,0.72)';
          ctx.beginPath(); ctx.roundRect(cx - tw * 0.5, ly - 9, tw, 18, 6); ctx.fill();
          ctx.fillStyle = '#e8f1fa';
          ctx.fillText(lblStr, cx, ly + 4);
        }
      }
      ctx.restore();
    }

    // Pass 2d: Compare, Equations, Callouts (all collision-checked via placeRect)
    for (const p of ops) {
      if (p.op === 'compare') {
        const cx = sx(p.x ?? 0.5), cy = clamp(sy(p.y ?? 0.54), box.top + topEqBandH + 48, box.bot - 48);
        const w = Math.min(clamp(safeNum(p.w, 0.62), 0.35, 0.88) * box.w, box.w - 64);
        const lv = safeNum(p.left_val, 0), rv = safeNum(p.right_val, 0);
        const maxV = Math.max(1, Math.abs(lv), Math.abs(rv));
        const unit = p.unit ? ' ' + p.unit : '';
        const barX = cx - w * 0.16;
        const barMaxW = w * 0.58;
        ctx.save(); ctx.globalAlpha = p._prog;
        const rows = [
          { lbl: p.left_label || 'A', val: lv, c: col(p.left_color || 'cyan'), y: cy - 26 },
          { lbl: p.right_label || 'B', val: rv, c: col(p.right_color || 'gold'), y: cy + 26 },
        ];
        // Subtle vertical scale ticks across track
        ctx.strokeStyle = 'rgba(200,220,240,0.08)';
        ctx.lineWidth = 1;
        for (let k = 0; k <= 4; k++) {
          const tx = barX + (k / 4) * barMaxW;
          ctx.beginPath(); ctx.moveTo(tx, cy - 42); ctx.lineTo(tx, cy + 42); ctx.stroke();
        }
        for (const row of rows) {
          const bw = (Math.abs(row.val) / maxV) * barMaxW * p._prog;
          ctx.fillStyle = 'rgba(210,228,246,0.82)';
          ctx.font = '600 12px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.textAlign = 'right';
          ctx.fillText(String(row.lbl), barX - 14, row.y + 4);
          ctx.fillStyle = 'rgba(255,255,255,0.05)';
          ctx.beginPath(); ctx.roundRect(barX, row.y - 11, barMaxW, 22, 6); ctx.fill();
          const grad = ctx.createLinearGradient(barX, 0, barX + Math.max(8, bw), 0);
          grad.addColorStop(0, row.c + 'aa');
          grad.addColorStop(1, row.c);
          ctx.fillStyle = grad;
          ctx.shadowColor = row.c + '66'; ctx.shadowBlur = 10;
          ctx.beginPath(); ctx.roundRect(barX, row.y - 11, Math.max(4, bw), 22, 6); ctx.fill();
          ctx.shadowBlur = 0;
          // Crisp leading edge highlight
          if (bw > 8) {
            ctx.fillStyle = '#ffffff';
            ctx.globalAlpha = 0.75 * p._prog;
            ctx.fillRect(barX + bw - 2, row.y - 9, 2, 18);
            ctx.globalAlpha = p._prog;
          }
          ctx.textAlign = 'left';
          ctx.fillStyle = row.c;
          ctx.font = '600 12px ui-monospace, SFMono-Regular, monospace';
          ctx.fillText(`${Math.round(row.val * 100) / 100}${unit}`, barX + bw + 12, row.y + 4);
        }
        placed.push({ x: cx - w * 0.5, y: cy - 42, w, h: 84, tag: `compare:${p.id || '0'}` });
        ctx.restore();
      } else if (p.op === 'eq') {
        const c = col(p.color || 'cyan');
        const txt = String(p.text || '');
        if (!txt) continue;
        ctx.save(); ctx.globalAlpha = p._prog;
        ctx.font = '500 19px "STIX Two Math", "Cambria Math", Georgia, -apple-system, serif';
        const tw = Math.min(box.w - 24, ctx.measureText(txt).width + 24);
        const prefX = sx(p.x ?? 0.5) - tw * 0.5;
        const prefY = (safeNum(p.y, 0.10) <= 0.24)
          ? box.top + 8
          : clamp(sy(p.y ?? 0.10) - 18, box.top + 8, box.bot - 36);
        const rect = placeRect(prefX, prefY, tw, 32, box, placed, `eq:${p.id || txt.slice(0, 12)}`);
        const rcx = rect.x + rect.w * 0.5;
        ctx.textAlign = 'center';
        ctx.fillStyle = c;
        ctx.shadowColor = c + '66'; ctx.shadowBlur = 14;
        ctx.fillText(txt, rcx, rect.y + 21, rect.w - 8);
        ctx.shadowBlur = 0;
        // Classic 3B1B outward-drawing whisper underline
        const ruleHalf = Math.min(rect.w * 0.44, 180) * p._prog;
        ctx.strokeStyle = c + '66';
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        ctx.moveTo(rcx - ruleHalf, rect.y + 29);
        ctx.lineTo(rcx + ruleHalf, rect.y + 29);
        ctx.stroke();
        ctx.restore();
      } else if (p.op === 'callout') {
        const c = col(p.color || 'coral');
        const txt = String(p.text || '');
        if (!txt) continue;
        ctx.save(); ctx.globalAlpha = p._prog;
        ctx.font = '600 11px ui-monospace, SFMono-Regular, monospace';
        const tw = Math.min(box.w - 24, ctx.measureText(txt).width + 32);
        const prefX = sx(p.x ?? 0.5) - tw * 0.5;
        const prefY = clamp(sy(p.y ?? 0.90) - 13, box.top + 8, box.bot - 30);
        const rect = placeRect(prefX, prefY, tw, 26, box, placed, `callout:${p.id || txt.slice(0, 12)}`);
        ctx.fillStyle = 'rgba(8, 13, 22, 0.88)';
        ctx.strokeStyle = c + '88'; ctx.lineWidth = 1.1;
        ctx.beginPath(); ctx.roundRect(rect.x, rect.y, rect.w, rect.h, 13); ctx.fill(); ctx.stroke();
        ctx.fillStyle = c;
        ctx.beginPath(); ctx.arc(rect.x + 12, rect.y + 13, 2.8, 0, Math.PI * 2); ctx.fill();
        ctx.textAlign = 'left';
        ctx.fillText(txt, rect.x + 21, rect.y + 17, rect.w - 28);
        ctx.restore();
      }
    }
    lastPlacedRects = placed;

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
  function frame(now) {
    // Keep DPR crisp if window moves across Retina / external displays
    if (Math.min(2, window.devicePixelRatio || 1) !== DPR) resize();
    const dt = Math.min(0.05, Math.max(0, (now - lastFrame) / 1000));
    lastFrame = now;
    if (dt > 0.001) SM.fps = SM.fps * 0.92 + (1 / dt) * 0.08;

    if (SM.state === 'SPEAKING') {
      SM.simTime += dt;
      // Continuous real-time 1.0x clock extrapolation bounded by chunk duration (never freezes at 140ms!)
      const localDelta = Math.max(0, now - SM.anchorPerfMs);
      const estPlayed = clamp(SM.anchorPlayedMs + localDelta + syncLeadMs, 0, SM.anchorDurationMs);
      SM.speechProgress = clamp(estPlayed / Math.max(1, SM.anchorDurationMs), 0, 1);
      const nextIdx = Math.max(SM.wordIdx, computeWordIdx(estPlayed, SM.anchorDurationMs));
      if (nextIdx !== SM.wordIdx) {
        SM.wordIdx = nextIdx;
        paintWordHighlight(nextIdx, false);
      }
      if (typeof MOBILE !== 'undefined' && MOBILE.playing && SM.scene && Array.isArray(SM.scene.beats) && SM.scene.beats.length > 1) {
        const autoBeat = Math.min(SM.scene.beats.length - 1, Math.floor(SM.speechProgress * SM.scene.beats.length));
        if (autoBeat > SM.beatIdx) {
          const outgoing = SM.beatDrawFns[SM.beatIdx] || null;
          if (outgoing) {
            SM.prevDrawFn = outgoing;
            SM.prevDrawBeat = SM.beatIdx;
            SM.beatTransStart = SM.simTime;
          }
          SM.beatIdx = autoBeat;
          SM.beatStartSim = SM.simTime;
          updateBeatDots();
        }
      }
    } else if (SM.state === 'LISTENING' || SM.state === 'IDLE') {
      // Keep 60fps interactive canvas alive & breathing when IDLE (0 DOM writes, zero flicker!)
      SM.simTime += dt;
      if (SM.state === 'IDLE') SM.speechProgress = SM.words.length ? 1 : 0;
    }
    // ONLY freeze simTime on explicit Space or barge-in FROZEN state!
    if (!SM.artifactUrl) {
      renderScene(SM.state === 'FROZEN' ? 0 : dt);
    }
    if (SM.debugOpen) refreshDebugLayer();
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  // --- Single-Connection SSE Client (zero reconnect timer leaks) ---
  let activeES = null;
  let reconnectTimer = null;
  let sseRetries = 0;
  function scheduleReconnect() {
    if (reconnectTimer !== null) return;
    const delay = Math.min(4000, 600 + sseRetries * 400);
    sseRetries = Math.min(10, sseRetries + 1);
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      connect();
    }, delay);
  }
  function connect() {
    if (activeES) {
      try { activeES.close(); } catch (_) {}
      activeES = null;
    }
    const es = new EventSource('/events');
    activeES = es;
    es.onopen = () => { sseRetries = 0; };
    es.onmessage = ev => { try { applySnapshot(JSON.parse(ev.data)); } catch (_) {} };
    es.onerror = () => {
      if (activeES !== es) return;
      try { es.close(); } catch (_) {}
      activeES = null;
      scheduleReconnect();
    };
  }
  window.addEventListener('beforeunload', () => {
    if (reconnectTimer !== null) { clearTimeout(reconnectTimer); reconnectTimer = null; }
    if (activeES) { try { activeES.close(); } catch (_) {} activeES = null; }
  });
  fetch('/api/state').then(r => r.json()).then(applySnapshot).catch(() => {});
  connect();

  // --- PWA Service Worker Registration ---
  if ('serviceWorker' in navigator) {
    window.addEventListener('load', () => {
      navigator.serviceWorker.register('/sw.js').catch(() => {});
    });
  }

  // --- Unified Mobile Audio Bridge (Phonon-2.5 STT + Phonon-31M TTS) + Discreet Collapsible Chat ---
  const elDock = document.getElementById('corner-dock');
  const elBtnChat = document.getElementById('btn-chat');
  const elBtnMic = document.getElementById('btn-mic');
  const elChatBar = document.getElementById('chat-bar');
  const elChatInput = document.getElementById('chat-input');
  const elChatMute = document.getElementById('chat-mute');
  const elChatMuteSvg = document.getElementById('chat-mute-svg');
  const elChatSend = document.getElementById('chat-send');
  const elChatClose = document.getElementById('chat-close');

  const SVG_MUTED = '<path d="M11 5L6 9H2v6h4l5 4V5z"/><line x1="22" y1="9" x2="16" y2="15"/><line x1="16" y1="9" x2="22" y2="15"/>';
  const SVG_UNMUTED = '<path d="M11 5L6 9H2v6h4l5 4V5z"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M19 5a10 10 0 0 1 0 14"/>';

  const MOBILE = {
    callId: 'pwa-' + Math.random().toString(36).slice(2, 10),
    micActive: false,
    thinking: false,
    playing: false,
    chatOpen: false,
    chatMuted: (() => {
      try {
        const v = localStorage.getItem('entity_chat_mute');
        return v === null ? true : v === '1';
      } catch (_) { return true; }
    })(),
    audioCtx: null,
    mediaStream: null,
    sourceNode: null,
    procNode: null,
    activeSource: null,
    silentTimer: null,
    turnSeq: 0,
    abortCtrl: null,
    // Client-side Energy VAD state
    vadSpeaking: false,
    vadSpeechFrames: 0,
    vadSilenceMs: 0,
    vadBargeFrames: 0,
    vadPreRoll: [],
    vadChunks: [],
    vadSpeechMs: 0,
  };

  function syncMuteUI() {
    if (!elChatMute || !elChatMuteSvg) return;
    elChatMute.classList.toggle('muted', MOBILE.chatMuted);
    elChatMute.classList.toggle('unmuted', !MOBILE.chatMuted);
    elChatMute.title = MOBILE.chatMuted ? 'Silent replies (no audio)' : 'Speak replies on phone';
    elChatMuteSvg.innerHTML = MOBILE.chatMuted ? SVG_MUTED : SVG_UNMUTED;
  }
  syncMuteUI();

  function syncMicUI(rms = 0) {
    if (!elBtnMic) return;
    elBtnMic.classList.toggle('listening', MOBILE.micActive && !MOBILE.thinking && !MOBILE.playing);
    elBtnMic.classList.toggle('thinking', MOBILE.thinking);
    elBtnMic.classList.toggle('speaking', MOBILE.playing);
    elBtnMic.style.setProperty('--mic-rms', String(Math.min(1, rms * 8)));
  }

  function openChat() {
    if (MOBILE.chatOpen) return;
    MOBILE.chatOpen = true;
    if (elDock) elDock.classList.add('hidden');
    if (elChatBar) elChatBar.classList.add('open');
    setTimeout(() => { if (elChatInput) elChatInput.focus(); }, 40);
  }
  function closeChat() {
    if (!MOBILE.chatOpen) return;
    MOBILE.chatOpen = false;
    if (elChatBar) elChatBar.classList.remove('open');
    if (elDock) elDock.classList.remove('hidden');
    if (elChatInput) elChatInput.blur();
  }
  window.__ENTITY_CLOSE_CHAT__ = closeChat;

  if (window.visualViewport) {
    const syncKb = () => {
      const vv = window.visualViewport;
      const kb = Math.max(0, Math.round(window.innerHeight - vv.height - vv.offsetTop));
      document.documentElement.style.setProperty('--kb-offset', kb + 'px');
    };
    window.visualViewport.addEventListener('resize', syncKb);
    window.visualViewport.addEventListener('scroll', syncKb);
  }

  function ensureAudioCtx() {
    const AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) return null;
    if (!MOBILE.audioCtx) MOBILE.audioCtx = new AC();
    if (MOBILE.audioCtx.state === 'suspended') {
      MOBILE.audioCtx.resume().catch(() => {});
    }
    try {
      const buf = MOBILE.audioCtx.createBuffer(1, 1, MOBILE.audioCtx.sampleRate);
      const src = MOBILE.audioCtx.createBufferSource();
      src.buffer = buf;
      src.connect(MOBILE.audioCtx.destination);
      src.start(0);
    } catch (_) {}
    return MOBILE.audioCtx;
  }

  function stopMobilePlayback(freezeCanvas = false) {
    if (MOBILE.silentTimer) {
      clearTimeout(MOBILE.silentTimer);
      MOBILE.silentTimer = null;
    }
    if (MOBILE.activeSource) {
      try { MOBILE.activeSource.onended = null; MOBILE.activeSource.stop(); } catch (_) {}
      try { MOBILE.activeSource.disconnect(); } catch (_) {}
      MOBILE.activeSource = null;
    }
    const wasPlaying = MOBILE.playing;
    MOBILE.playing = false;
    syncMicUI(0);
    if (freezeCanvas && (wasPlaying || SM.state === 'SPEAKING')) {
      SM.manualFreeze = true;
      setStateBadge('FROZEN');
      paintWordHighlight(SM.wordIdx, true);
      fetch('/api/mobile/barge', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ call_id: MOBILE.callId }),
      }).catch(() => {});
    }
  }

  function startLocalCaptionPlayback(replyText, durationMs) {
    const clean = String(replyText || '').trim();
    if (!clean) return;
    const dur = Math.max(1200, safeNum(durationMs, Math.max(1800, clean.length * 52)));
    SM.turnId = `pwa-${++MOBILE.turnSeq}`;
    SM.chunkIdx = 0;
    SM.wordIdx = -1;
    SM.wordTimings = null;
    SM.anchorPlayedMs = 0;
    SM.anchorDurationMs = dur;
    SM.anchorPerfMs = performance.now();
    SM.manualFreeze = false;
    rebuildCaptionDOM(clean);
    setStateBadge('SPEAKING');
    paintWordHighlight(0, false);
  }

  async function playMobileReply(replyText, audioB64, durationMs) {
    stopMobilePlayback(false);
    const clean = String(replyText || '').trim();
    if (!clean && !audioB64) {
      setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
      return;
    }
    if (audioB64) {
      const ac = ensureAudioCtx();
      if (ac) {
        try {
          const bin = atob(audioB64);
          const bytes = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
          const decoded = await ac.decodeAudioData(bytes.buffer.slice(0));
          const realDurMs = Math.max(400, Math.round(decoded.duration * 1000));
          const src = ac.createBufferSource();
          src.buffer = decoded;
          src.connect(ac.destination);
          MOBILE.activeSource = src;
          MOBILE.playing = true;
          syncMicUI(0);
          startLocalCaptionPlayback(clean, realDurMs);
          src.onended = () => {
            if (MOBILE.activeSource !== src) return;
            MOBILE.activeSource = null;
            MOBILE.playing = false;
            syncMicUI(0);
            if (!SM.manualFreeze) {
              const lastIdx = SM.words.length ? SM.words.length - 1 : -1;
              SM.wordIdx = lastIdx;
              paintWordHighlight(lastIdx, false);
              setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
            }
          };
          src.start(0);
          return;
        } catch (err) {
          showToast('AUDIO FALLBACK · SILENT');
        }
      }
    }
    // Silent reading-pace caption playback (when muted or no audio)
    const silentDur = Math.max(1800, Math.min(24000, clean.length * 52));
    MOBILE.playing = true;
    syncMicUI(0);
    startLocalCaptionPlayback(clean, silentDur);
    MOBILE.silentTimer = setTimeout(() => {
      MOBILE.silentTimer = null;
      MOBILE.playing = false;
      syncMicUI(0);
      if (!SM.manualFreeze) {
        const lastIdx = SM.words.length ? SM.words.length - 1 : -1;
        SM.wordIdx = lastIdx;
        paintWordHighlight(lastIdx, false);
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
      }
    }, silentDur + 120);
  }

  function encodeWav16k(floatChunks, srcRate) {
    let totalLen = 0;
    for (const c of floatChunks) totalLen += c.length;
    const merged = new Float32Array(totalLen);
    let off = 0;
    for (const c of floatChunks) { merged.set(c, off); off += c.length; }
    const targetRate = 16000;
    const ratio = srcRate / targetRate;
    const outLen = Math.max(1, Math.floor(merged.length / ratio));
    const buf = new ArrayBuffer(44 + outLen * 2);
    const view = new DataView(buf);
    const writeStr = (pos, s) => { for (let i = 0; i < s.length; i++) view.setUint8(pos + i, s.charCodeAt(i)); };
    writeStr(0, 'RIFF');
    view.setUint32(4, 36 + outLen * 2, true);
    writeStr(8, 'WAVE');
    writeStr(12, 'fmt ');
    view.setUint32(16, 16, true);
    view.setUint16(20, 1, true);
    view.setUint16(22, 1, true);
    view.setUint32(24, targetRate, true);
    view.setUint32(28, targetRate * 2, true);
    view.setUint16(32, 2, true);
    view.setUint16(34, 16, true);
    writeStr(36, 'data');
    view.setUint32(40, outLen * 2, true);
    let pos = 44;
    for (let i = 0; i < outLen; i++) {
      const idx = Math.min(merged.length - 1, Math.floor(i * ratio));
      const s = Math.max(-1, Math.min(1, merged[idx]));
      view.setInt16(pos, s < 0 ? s * 0x8000 : s * 0x7fff, true);
      pos += 2;
    }
    return new Blob([buf], { type: 'audio/wav' });
  }

  async function sendVoiceUtterance(chunks, srcRate) {
    if (!chunks.length) return;
    if (MOBILE.abortCtrl) { try { MOBILE.abortCtrl.abort(); } catch (_) {} }
    MOBILE.abortCtrl = new AbortController();
    MOBILE.thinking = true;
    syncMicUI(0);
    elYouText.textContent = 'listening…';
    elYou.classList.add('visible', 'live');
    setStateBadge('LISTENING');
    const wavBlob = encodeWav16k(chunks, srcRate);
    const turnId = `${MOBILE.callId}-${Date.now()}`;
    try {
      const resp = await fetch('/api/mobile/voice', {
        method: 'POST',
        headers: {
          'Content-Type': 'audio/wav',
          'X-Entity-Call-Id': MOBILE.callId,
          'X-Entity-Turn-Id': turnId,
        },
        body: wavBlob,
        signal: MOBILE.abortCtrl.signal,
      });
      const data = await resp.json();
      elYou.classList.remove('live');
      MOBILE.thinking = false;
      syncMicUI(0);
      if (!data || !data.ok) {
        showToast('VOICE BRIDGE ERROR');
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
        return;
      }
      if (data.rejected) {
        showToast('VOICE IGNORED');
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
        return;
      }
      if (data.heard) {
        SM.userText = data.heard;
        elYouText.textContent = data.heard;
        elYou.classList.add('visible');
      }
      if (data.reply || data.audio_b64) {
        await playMobileReply(data.reply, data.audio_b64, data.duration_ms);
      } else {
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
      }
    } catch (err) {
      elYou.classList.remove('live');
      MOBILE.thinking = false;
      syncMicUI(0);
      if (err && err.name !== 'AbortError') {
        showToast('VOICE OFFLINE');
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
      }
    }
  }

  async function startMic() {
    if (MOBILE.micActive) return;
    if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      showToast('MIC NEEDS HTTPS');
      return;
    }
    const ac = ensureAudioCtx();
    if (!ac) { showToast('AUDIO UNAVAILABLE'); return; }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 },
      });
      MOBILE.mediaStream = stream;
      MOBILE.micActive = true;
      MOBILE.vadSpeaking = false;
      MOBILE.vadSpeechFrames = 0;
      MOBILE.vadSilenceMs = 0;
      MOBILE.vadBargeFrames = 0;
      MOBILE.vadPreRoll = [];
      MOBILE.vadChunks = [];
      MOBILE.vadSpeechMs = 0;

      fetch('/api/mobile/session', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ active: true, call_id: MOBILE.callId }),
      }).catch(() => {});

      const src = ac.createMediaStreamSource(stream);
      const proc = ac.createScriptProcessor(4096, 1, 1);
      const sr = ac.sampleRate || 48000;
      const frameMs = (4096 / sr) * 1000;

      proc.onaudioprocess = ev => {
        if (!MOBILE.micActive) return;
        const ch = ev.inputBuffer.getChannelData(0);
        let sum = 0;
        for (let i = 0; i < ch.length; i++) sum += ch[i] * ch[i];
        const rms = Math.sqrt(sum / ch.length);
        syncMicUI(rms);

        // Voice barge-in while Entity is speaking on phone
        if (MOBILE.playing) {
          if (rms > 0.048) {
            MOBILE.vadBargeFrames++;
            if (MOBILE.vadBargeFrames >= 2) {
              MOBILE.vadBargeFrames = 0;
              stopMobilePlayback(true);
              MOBILE.vadSpeaking = true;
              MOBILE.vadChunks = [new Float32Array(ch)];
              MOBILE.vadSpeechMs = frameMs;
              MOBILE.vadSilenceMs = 0;
              showToast('BARGE-IN');
            }
          } else {
            MOBILE.vadBargeFrames = 0;
          }
          return;
        }
        if (MOBILE.thinking) return;

        const copy = new Float32Array(ch);
        if (!MOBILE.vadSpeaking) {
          MOBILE.vadPreRoll.push(copy);
          if (MOBILE.vadPreRoll.length > 4) MOBILE.vadPreRoll.shift();
          if (rms > 0.018) {
            MOBILE.vadSpeechFrames++;
            if (MOBILE.vadSpeechFrames >= 2) {
              MOBILE.vadSpeaking = true;
              MOBILE.vadChunks = MOBILE.vadPreRoll.slice();
              MOBILE.vadSpeechMs = MOBILE.vadChunks.length * frameMs;
              MOBILE.vadSilenceMs = 0;
              elYouText.textContent = 'listening…';
              elYou.classList.add('visible', 'live');
              setStateBadge('LISTENING');
            }
          } else {
            MOBILE.vadSpeechFrames = 0;
          }
        } else {
          MOBILE.vadChunks.push(copy);
          MOBILE.vadSpeechMs += frameMs;
          if (rms < 0.012) {
            MOBILE.vadSilenceMs += frameMs;
          } else {
            MOBILE.vadSilenceMs = 0;
          }
          if (MOBILE.vadSilenceMs >= 880 || MOBILE.vadSpeechMs >= 16000) {
            const utt = MOBILE.vadChunks.slice();
            const dur = MOBILE.vadSpeechMs;
            MOBILE.vadSpeaking = false;
            MOBILE.vadSpeechFrames = 0;
            MOBILE.vadChunks = [];
            MOBILE.vadSilenceMs = 0;
            MOBILE.vadSpeechMs = 0;
            if (dur >= 340) {
              sendVoiceUtterance(utt, sr);
            } else {
              elYou.classList.remove('live');
            }
          }
        }
      };

      // Connect through zero-gain sink so iOS Safari keeps ScriptProcessor alive without howling feedback
      const muteGain = ac.createGain();
      muteGain.gain.value = 0;
      src.connect(proc);
      proc.connect(muteGain);
      muteGain.connect(ac.destination);
      MOBILE.sourceNode = src;
      MOBILE.procNode = proc;
      setStateBadge('LISTENING');
      syncMicUI(0);
      showToast('VOICE LIVE · HANDS-FREE');
    } catch (err) {
      showToast('MIC PERMISSION DENIED');
      stopMic();
    }
  }

  function stopMic() {
    const wasActive = MOBILE.micActive;
    MOBILE.micActive = false;
    MOBILE.vadSpeaking = false;
    MOBILE.vadChunks = [];
    if (MOBILE.procNode) { try { MOBILE.procNode.disconnect(); } catch (_) {} MOBILE.procNode = null; }
    if (MOBILE.sourceNode) { try { MOBILE.sourceNode.disconnect(); } catch (_) {} MOBILE.sourceNode = null; }
    if (MOBILE.mediaStream) {
      try { MOBILE.mediaStream.getTracks().forEach(t => t.stop()); } catch (_) {}
      MOBILE.mediaStream = null;
    }
    elYou.classList.remove('live');
    syncMicUI(0);
    if (wasActive) {
      fetch('/api/mobile/session', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ active: false, call_id: MOBILE.callId }),
      }).catch(() => {});
      if (!MOBILE.playing && !SM.manualFreeze) setStateBadge('IDLE');
      showToast('VOICE PAUSED');
    }
  }

  async function submitChatText(raw) {
    const text = String(raw || '').trim();
    if (!text) return;
    if (!MOBILE.chatMuted) ensureAudioCtx();
    if (elChatInput) elChatInput.value = '';
    closeChat();
    stopMobilePlayback(false);
    SM.userText = text;
    elYouText.textContent = text;
    elYou.classList.add('visible', 'live');
    MOBILE.thinking = true;
    syncMicUI(0);
    setStateBadge('LISTENING');
    try {
      const resp = await fetch('/api/mobile/chat', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          text,
          mute_audio: MOBILE.chatMuted,
          call_id: MOBILE.callId,
        }),
      });
      const data = await resp.json();
      elYou.classList.remove('live');
      MOBILE.thinking = false;
      syncMicUI(0);
      if (!data || !data.ok) {
        showToast('MESSAGE FAILED');
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
        return;
      }
      if (data.reply || data.audio_b64) {
        await playMobileReply(data.reply, MOBILE.chatMuted ? null : data.audio_b64, data.duration_ms);
      } else {
        setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
      }
    } catch (_) {
      elYou.classList.remove('live');
      MOBILE.thinking = false;
      syncMicUI(0);
      showToast('ENTITY OFFLINE');
      setStateBadge(MOBILE.micActive ? 'LISTENING' : 'IDLE');
    }
  }

  if (elBtnChat) elBtnChat.addEventListener('click', openChat);
  if (elChatClose) elChatClose.addEventListener('click', closeChat);
  if (elChatMute) {
    elChatMute.addEventListener('click', () => {
      MOBILE.chatMuted = !MOBILE.chatMuted;
      try { localStorage.setItem('entity_chat_mute', MOBILE.chatMuted ? '1' : '0'); } catch (_) {}
      syncMuteUI();
      showToast(MOBILE.chatMuted ? 'CHAT · SILENT' : 'CHAT · VOICE ON');
    });
  }
  if (elChatBar) {
    elChatBar.addEventListener('submit', e => {
      e.preventDefault();
      submitChatText(elChatInput ? elChatInput.value : '');
    });
  }
  if (elBtnMic) {
    elBtnMic.addEventListener('click', () => {
      if (MOBILE.playing) {
        stopMobilePlayback(true);
        showToast('BARGE-IN');
        return;
      }
      if (MOBILE.micActive) stopMic();
      else startMic();
    });
  }
  // Tap empty canvas: dismiss empty chat bar OR tap barge-in when phone is speaking
  canvas.addEventListener('click', () => {
    if (MOBILE.chatOpen && elChatInput && !elChatInput.value.trim()) {
      closeChat();
      return;
    }
    if (MOBILE.playing) {
      stopMobilePlayback(true);
      showToast('FROZEN');
    }
  });
  window.addEventListener('pagehide', () => {
    if (MOBILE.micActive && navigator.sendBeacon) {
      navigator.sendBeacon('/api/mobile/session', JSON.stringify({ active: false, call_id: MOBILE.callId }));
    }
  });

  window.__ENTITY_DEBUG__ = () => ({
    state: SM.state, turnId: SM.turnId, chunkIdx: SM.chunkIdx, wordIdx: SM.wordIdx,
    simTime: SM.simTime, syncLeadMs,
    hasWordTimings: Array.isArray(SM.wordTimings) && SM.wordTimings.length > 0,
    hasCustomDraw: Boolean(SM.drawFn || SM.beatDrawFns.some(Boolean)),
    isProcedural: hasProceduralScene(SM.scene),
    isArtifact: Boolean(SM.artifactUrl),
    artifactUrl: SM.artifactUrl,
    micMuted: SM.micMuted,
    drawError: SM.drawError,
    drawErrLogged: SM.drawErrLogged,
    debugOpen: SM.debugOpen,
    swarmCount: SM.drawSwarms.size,
    springCount: SM.drawSprings.size,
    userLive: elYou.classList.contains('live'),
    phaseOffset: INTERACT.phaseOffset,
    beatIdx: SM.beatIdx, captionText: SM.chunkText, userText: SM.userText,
    sceneTitle: SM.scene ? SM.scene.title : null, domWrites: SM.domWrites,
    morphCount: morphCache.size,
    mobileMicActive: MOBILE.micActive,
    mobilePlaying: MOBILE.playing,
    chatOpen: MOBILE.chatOpen,
    chatMuted: MOBILE.chatMuted,
  });

  window.__ENTITY_EVAL__ = {
    inject(snapshot) {
      if (snapshot && snapshot.audio_sync && !snapshot.sync) {
        snapshot = Object.assign({}, snapshot, { sync: snapshot.audio_sync });
      }
      applySnapshot(snapshot);
      return window.__ENTITY_DEBUG__();
    },
    bounds() {
      const box = stageBox();
      const hudRect = elHud ? elHud.getBoundingClientRect() : { top: H - 120 };
      const topRect = document.getElementById('topbar')?.getBoundingClientRect() || { bottom: 48 };
      const overlaps = [];
      for (let i = 0; i < lastPlacedRects.length; i++) {
        const a = lastPlacedRects[i];
        if (a.y < topRect.bottom + 2 || a.y + a.h > hudRect.top - 2) {
          overlaps.push({ kind: 'hud_clip', a });
        }
        for (let j = i + 1; j < lastPlacedRects.length; j++) {
          const b = lastPlacedRects[j];
          const ox = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
          const oy = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
          if (ox > 2 && oy > 2) overlaps.push({ kind: 'rect_overlap', a, b, ox, oy });
        }
      }
      return { stage: box, rects: lastPlacedRects.slice(), overlaps };
    },
    debug: window.__ENTITY_DEBUG__,
  };
})();
</script>
</body>
</html>
"""


MANIFEST_JSON = json.dumps(
    {
        "name": "Entity",
        "short_name": "Entity",
        "description": "Entity Live Visual & Voice Companion",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "orientation": "any",
        "background_color": "#05070b",
        "theme_color": "#05070b",
        "icons": [
            {"src": "/icon.svg", "sizes": "any", "type": "image/svg+xml", "purpose": "any"},
            {"src": "/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any maskable"},
            {"src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable"},
        ],
    },
    separators=(",", ":"),
).encode("utf-8")

ICON_SVG = (
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">'
    '<defs><radialGradient id="g" cx="50%" cy="50%" r="50%">'
    '<stop offset="0%" stop-color="#58c4dd" stop-opacity="0.34"/>'
    '<stop offset="58%" stop-color="#58c4dd" stop-opacity="0.06"/>'
    '<stop offset="100%" stop-color="#05070b" stop-opacity="0"/>'
    '</radialGradient></defs>'
    '<rect width="512" height="512" rx="112" fill="#05070b"/>'
    '<circle cx="256" cy="256" r="200" fill="url(#g)"/>'
    '<circle cx="256" cy="256" r="118" fill="none" stroke="#58c4dd" stroke-width="10" stroke-opacity="0.88"/>'
    '<circle cx="256" cy="256" r="154" fill="none" stroke="#58c4dd" stroke-width="2.5" stroke-opacity="0.28" stroke-dasharray="14 14"/>'
    '<circle cx="256" cy="256" r="22" fill="#e8f1fa"/>'
    '<circle cx="374" cy="256" r="10" fill="#58c4dd"/>'
    '</svg>'
).encode("utf-8")

SERVICE_WORKER_JS = (
    "self.addEventListener('install', e => { self.skipWaiting(); });\n"
    "self.addEventListener('activate', e => { e.waitUntil(self.clients.claim()); });\n"
    "self.addEventListener('fetch', e => {\n"
    "  const url = new URL(e.request.url);\n"
    "  if (url.pathname === '/events' || url.pathname.startsWith('/api/')) return;\n"
    "  e.respondWith(fetch(e.request).catch(() => caches.match(e.request)));\n"
    "});\n"
).encode("utf-8")

_ICON_PNG_CACHE: dict[int, bytes] = {}
_ICON_PNG_LOCK = threading.Lock()


def _png_chunk(tag: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(tag + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)


def _render_icon_png(size: int) -> bytes:
    """Pure-stdlib anti-aliased #05070b Entity orbital icon PNG (zero external deps)."""
    with _ICON_PNG_LOCK:
        cached = _ICON_PNG_CACHE.get(size)
        if cached is not None:
            return cached
    cx = (size - 1) * 0.5
    cy = (size - 1) * 0.5
    r_ring = size * 0.23
    ring_half = max(1.5, size * 0.011)
    r_outer = size * 0.305
    r_core = size * 0.045
    r_glow = size * 0.38
    bg_r, bg_g, bg_b = 5, 7, 11
    cy_r, cy_g, cy_b = 88, 196, 221
    wh_r, wh_g, wh_b = 232, 241, 250

    rows = bytearray()
    for y in range(size):
        rows.append(0)
        dy = y - cy
        dy2 = dy * dy
        for x in range(size):
            dx = x - cx
            dist = math.sqrt(dx * dx + dy2)
            r = float(bg_r)
            g = float(bg_g)
            b = float(bg_b)
            if dist < r_glow:
                u = 1.0 - (dist / r_glow)
                glow = (u * u) * 0.26
                r += (cy_r - r) * glow
                g += (cy_g - g) * glow
                b += (cy_b - b) * glow
            d_ring = abs(dist - r_ring)
            if d_ring < ring_half + 1.5:
                a = max(0.0, min(1.0, (ring_half + 1.0 - d_ring) / 1.5)) * 0.90
                r += (cy_r - r) * a
                g += (cy_g - g) * a
                b += (cy_b - b) * a
            d_out = abs(dist - r_outer)
            if d_out < 1.6:
                a = max(0.0, min(1.0, (1.4 - d_out) / 1.4)) * 0.25
                r += (cy_r - r) * a
                g += (cy_g - g) * a
                b += (cy_b - b) * a
            if dist < r_core + 1.5:
                a = max(0.0, min(1.0, (r_core + 0.8 - dist) / 1.5))
                r += (wh_r - r) * a
                g += (wh_g - g) * a
                b += (wh_b - b) * a
            rows.append(int(max(0, min(255, r))))
            rows.append(int(max(0, min(255, g))))
            rows.append(int(max(0, min(255, b))))
            rows.append(255)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=6)
    png = b"\x89PNG\r\n\x1a\n" + _png_chunk(b"IHDR", ihdr) + _png_chunk(b"IDAT", idat) + _png_chunk(b"IEND", b"")
    with _ICON_PNG_LOCK:
        _ICON_PNG_CACHE[size] = png
    return png


def _wav_info(wav_bytes: bytes) -> tuple[int, int]:
    """Return (sample_rate, duration_ms) from PCM WAV bytes."""
    if not wav_bytes or len(wav_bytes) < 44:
        return 24000, 0
    try:
        with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
            sr = int(wf.getframerate() or 24000)
            nframes = int(wf.getnframes() or 0)
            dur_ms = int(round((nframes / max(1, sr)) * 1000.0))
            return sr, max(0, dur_ms)
    except Exception:
        return 24000, 0


class CosBridge:
    """Thin local bridge between Mobile PWA and entity-cos (127.0.0.1:7879) + entity-face."""

    def __init__(
        self,
        cos_url: str,
        cos_dir: Path,
        face_bin: str | None = None,
        tts_voice: str = "en_us_Easton",
    ) -> None:
        self.cos_url = cos_url.rstrip("/")
        self.cos_dir = cos_dir
        self.turns_path = cos_dir / "turns.jsonl"
        default_face = str(Path.home() / ".cache" / "entity-face-swift" / "build" / "release" / "entity-face")
        self.face_bin = face_bin or default_face
        self.tts_voice = tts_voice

    def _post_json(self, path: str, payload: dict[str, Any], timeout: float = 45.0) -> tuple[int, dict[str, Any]]:
        raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        req = urllib.request.Request(
            f"{self.cos_url}{path}",
            data=raw,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                body = resp.read().decode("utf-8", errors="ignore")
                data = json.loads(body) if body.strip() else {}
                return int(resp.status), data if isinstance(data, dict) else {}
        except urllib.error.HTTPError as e:
            try:
                body = e.read().decode("utf-8", errors="ignore")
                data = json.loads(body) if body.strip() else {"error": str(e)}
            except Exception:
                data = {"error": str(e)}
            return int(e.code), data if isinstance(data, dict) else {"error": str(e)}
        except Exception as e:
            return 502, {"ok": False, "error": f"entity-cos unreachable: {e}"}

    def _post_wav(
        self,
        path: str,
        wav_bytes: bytes,
        headers: dict[str, str],
        timeout: float = 65.0,
    ) -> tuple[int, dict[str, str], bytes]:
        req_headers = {"Content-Type": "audio/wav", **headers}
        req = urllib.request.Request(
            f"{self.cos_url}{path}",
            data=wav_bytes,
            headers=req_headers,
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                resp_headers = {k.lower(): v for k, v in resp.headers.items()}
                return int(resp.status), resp_headers, resp.read()
        except urllib.error.HTTPError as e:
            return int(e.code), {}, e.read()
        except Exception as e:
            return 502, {}, json.dumps({"ok": False, "error": f"entity-cos unreachable: {e}"}).encode("utf-8")

    def _latest_turn_record(self, channel: str, since_ts: float) -> dict[str, Any] | None:
        try:
            st = self.turns_path.stat()
            read_from = max(0, st.st_size - 16384)
            with self.turns_path.open("rb") as f:
                f.seek(read_from)
                tail = f.read().decode("utf-8", errors="ignore")
            for line in reversed(tail.splitlines()):
                line = line.strip()
                if not line:
                    continue
                try:
                    rec = json.loads(line)
                except ValueError:
                    continue
                if not isinstance(rec, dict):
                    continue
                if rec.get("channel") == channel and float(rec.get("ts") or 0) >= since_ts - 2.0:
                    return rec
        except OSError:
            pass
        return None

    def _synth_reply_wav(self, text: str, timeout: float = 15.0) -> bytes:
        """Synthesize Phonon-31M WAV locally without touching Mac room speakers."""
        if not text.strip() or not Path(self.face_bin).exists():
            return b""
        with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tf:
            out_path = tf.name
        try:
            p = subprocess.Popen(
                [
                    self.face_bin,
                    "--no-mic",
                    "--tts",
                    "phonon",
                    "--voice",
                    self.tts_voice,
                    "--ack-after",
                    "0",
                    "--no-talker",
                    "--keepalive-s",
                    "0",
                    "--out-wav",
                    out_path,
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                text=True,
            )
            assert p.stdin is not None
            p.stdin.write(json.dumps({"say": text}) + "\n")
            p.stdin.flush()
            p.stdin.close()
            p.wait(timeout=timeout)
            p_out = Path(out_path)
            return p_out.read_bytes() if p_out.exists() else b""
        except Exception:
            return b""
        finally:
            try:
                os.unlink(out_path)
            except OSError:
                pass

    def set_session(self, active: bool, call_id: str = "pwa-mobile") -> tuple[int, dict[str, Any]]:
        return self._post_json(
            "/api/phone-state",
            {"active": bool(active), "call_id": (call_id or "pwa-mobile").strip() or "pwa-mobile"},
            timeout=5.0,
        )

    def barge(self, call_id: str = "pwa-mobile") -> tuple[int, dict[str, Any]]:
        code, data = self._post_json("/api/hush", {"call_id": call_id}, timeout=5.0)
        return code, {"ok": code < 400, **data}

    def set_room_mute(self, muted: bool) -> tuple[int, dict[str, Any]]:
        code, data = self._post_json("/api/mute", {"muted": bool(muted)}, timeout=3.0)
        return code, {"ok": code < 400, **data}

    def voice_turn(
        self,
        wav_bytes: bytes,
        call_id: str = "pwa-mobile",
        turn_id: str = "",
        mute_audio: bool = False,
    ) -> tuple[int, dict[str, Any]]:
        if len(wav_bytes) < 44:
            return 400, {"ok": False, "error": "empty wav"}
        t0 = time.time()
        hdrs = {"X-Entity-Call-Id": (call_id or "pwa-mobile").strip() or "pwa-mobile"}
        if turn_id:
            hdrs["X-Entity-Turn-Id"] = turn_id.strip()
        code, rh, body = self._post_wav("/api/phone-turn", wav_bytes, hdrs, timeout=65.0)
        if code >= 400:
            try:
                err = json.loads(body.decode("utf-8", errors="ignore"))
            except Exception:
                err = {"ok": False, "error": f"phone-turn failed ({code})"}
            return code, err if isinstance(err, dict) else {"ok": False, "error": str(err)}

        if rh.get("x-entity-speaker-rejected") == "1":
            return 200, {
                "ok": True,
                "rejected": True,
                "score": float(rh.get("x-entity-speaker-score") or 0.0),
                "heard": "",
                "reply": "",
                "duration_ms": 0,
                "sample_rate": 24000,
                "audio_b64": None,
            }

        reply = (rh.get("x-entity-reply") or "").strip()
        heard = ""
        rec = self._latest_turn_record("phone", t0)
        if rec:
            if rec.get("user"):
                heard = str(rec["user"]).strip()
            if rec.get("assistant"):
                reply = str(rec["assistant"]).strip()

        sr, dur_ms = _wav_info(body)
        audio_b64 = None if (mute_audio or len(body) < 44) else base64.b64encode(body).decode("ascii")
        return 200, {
            "ok": True,
            "rejected": False,
            "heard": heard,
            "reply": reply,
            "duration_ms": dur_ms,
            "sample_rate": sr,
            "audio_b64": audio_b64,
        }

    def chat_turn(
        self,
        text: str,
        mute_audio: bool = True,
        call_id: str = "pwa-mobile",
    ) -> tuple[int, dict[str, Any]]:
        clean = (text or "").strip()
        if not clean:
            return 400, {"ok": False, "error": "empty text"}
        code, data = self._post_json("/api/ask-sync", {"text": clean}, timeout=60.0)
        if code >= 400 or not data.get("ok"):
            return code, {"ok": False, "error": data.get("error") or f"ask-sync failed ({code})"}
        reply = str(data.get("reply") or "").strip()
        audio_b64: str | None = None
        dur_ms = 0
        sr = 24000
        if reply and not mute_audio:
            wav_out = self._synth_reply_wav(reply)
            if len(wav_out) >= 44:
                sr, dur_ms = _wav_info(wav_out)
                audio_b64 = base64.b64encode(wav_out).decode("ascii")
        return 200, {
            "ok": True,
            "text": clean,
            "reply": reply,
            "duration_ms": dur_ms,
            "sample_rate": sr,
            "audio_b64": audio_b64,
        }


def make_handler(hub: StateHub, bridge: CosBridge | None = None):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, fmt: str, *args: Any) -> None:
            pass

        def _send(self, code: HTTPStatus | int, ctype: str, body: bytes, cache: str = "no-store", head_only: bool = False) -> None:
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", cache)
            self.end_headers()
            if not head_only:
                self.wfile.write(body)

        def do_HEAD(self) -> None:
            path = self.path.split("?", 1)[0]
            static_map = {
                "/": ("text/html; charset=utf-8", HTML_PAGE.encode("utf-8"), "no-store"),
                "/index.html": ("text/html; charset=utf-8", HTML_PAGE.encode("utf-8"), "no-store"),
                "/manifest.json": ("application/manifest+json; charset=utf-8", MANIFEST_JSON, "public, max-age=3600"),
                "/sw.js": ("application/javascript; charset=utf-8", SERVICE_WORKER_JS, "no-cache"),
                "/icon.svg": ("image/svg+xml", ICON_SVG, "public, max-age=86400"),
                "/apple-touch-icon.png": ("image/png", _render_icon_png(180), "public, max-age=86400"),
                "/icon-192.png": ("image/png", _render_icon_png(192), "public, max-age=86400"),
                "/icon-512.png": ("image/png", _render_icon_png(512), "public, max-age=86400"),
                "/health": (
                    "application/json; charset=utf-8",
                    json.dumps({
                        "ok": True,
                        "build_id": BUILD_ID,
                        "pwa": True,
                        "mobile_bridge": bridge is not None,
                        "artifact_viewport": True,
                        "room_mic_mute": True,
                        "mic_muted": hub.is_mic_muted(),
                    }).encode("utf-8"),
                    "no-store",
                ),
            }
            if path in static_map:
                ct, body, cache = static_map[path]
                self._send(HTTPStatus.OK, ct, body, cache=cache, head_only=True)
                return
            self._send(HTTPStatus.NOT_FOUND, "text/plain", b"", head_only=True)

        def _send_json(self, code: HTTPStatus | int, payload: dict[str, Any]) -> None:
            self._send(code, "application/json; charset=utf-8", json.dumps(payload, ensure_ascii=False).encode("utf-8"))

        def _read_json_body(self) -> dict[str, Any]:
            n = int(self.headers.get("Content-Length") or 0)
            if n <= 0 or n > 1_048_576:
                return {}
            try:
                data = json.loads(self.rfile.read(n).decode("utf-8"))
                return data if isinstance(data, dict) else {}
            except Exception:
                return {}

        def do_OPTIONS(self) -> None:
            self.send_response(HTTPStatus.NO_CONTENT)
            self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            self.send_header("Access-Control-Allow-Headers", "Content-Type, X-Entity-Call-Id, X-Entity-Turn-Id, X-Entity-Mute-Audio")
            self.end_headers()

        def do_GET(self) -> None:
            path = self.path.split("?", 1)[0]
            if path in ("/", "/index.html"):
                self._send(HTTPStatus.OK, "text/html; charset=utf-8", HTML_PAGE.encode("utf-8"))
                return
            if path == "/manifest.json":
                self._send(HTTPStatus.OK, "application/manifest+json; charset=utf-8", MANIFEST_JSON, cache="public, max-age=3600")
                return
            if path == "/sw.js":
                self._send(HTTPStatus.OK, "application/javascript; charset=utf-8", SERVICE_WORKER_JS, cache="no-cache")
                return
            if path == "/icon.svg":
                self._send(HTTPStatus.OK, "image/svg+xml", ICON_SVG, cache="public, max-age=86400")
                return
            if path == "/apple-touch-icon.png":
                self._send(HTTPStatus.OK, "image/png", _render_icon_png(180), cache="public, max-age=86400")
                return
            if path == "/icon-192.png":
                self._send(HTTPStatus.OK, "image/png", _render_icon_png(192), cache="public, max-age=86400")
                return
            if path == "/icon-512.png":
                self._send(HTTPStatus.OK, "image/png", _render_icon_png(512), cache="public, max-age=86400")
                return
            if path == "/api/state":
                self._send(HTTPStatus.OK, "application/json; charset=utf-8", hub.snapshot_json().encode("utf-8"))
                return
            if path == "/api/mic/mute":
                self._send_json(HTTPStatus.OK, {"ok": True, "muted": hub.is_mic_muted()})
                return
            if path == "/api/artifact":
                qs = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query)
                token = (qs.get("token") or [""])[0].strip()
                artifact_path = hub.resolve_artifact_token(token)
                if artifact_path is None:
                    self._send(HTTPStatus.NOT_FOUND, "text/plain; charset=utf-8", b"artifact not found")
                    return
                try:
                    raw = artifact_path.read_bytes()
                except OSError:
                    self._send(HTTPStatus.NOT_FOUND, "text/plain; charset=utf-8", b"artifact unreadable")
                    return
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.end_headers()
                self.wfile.write(raw)
                return
            if path == "/health":
                self._send_json(
                    HTTPStatus.OK,
                    {
                        "ok": True,
                        "build_id": BUILD_ID,
                        "pwa": True,
                        "mobile_bridge": bridge is not None,
                        "artifact_viewport": True,
                        "room_mic_mute": True,
                        "mic_muted": hub.is_mic_muted(),
                    },
                )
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

        def do_POST(self) -> None:
            path = self.path.split("?", 1)[0]
            if path == "/api/mount":
                body = self._read_json_body()
                if body.get("clear") or not body.get("path"):
                    code, res = hub.mount_artifact(None)
                else:
                    code, res = hub.mount_artifact(
                        str(body.get("path") or ""),
                        title=str(body.get("title") or "") or None,
                        beats=body.get("beats") if isinstance(body.get("beats"), list) else None,
                    )
                self._send_json(code, res)
                return
            if path == "/api/mic/mute":
                body = self._read_json_body()
                target = bool(body["muted"]) if "muted" in body else (not hub.is_mic_muted())
                muted_now = hub.set_mic_muted(target)
                cos_synced = False
                if bridge is not None:
                    c_code, _ = bridge.set_room_mute(muted_now)
                    cos_synced = c_code < 400
                self._send_json(HTTPStatus.OK, {"ok": True, "muted": muted_now, "cos_synced": cos_synced})
                return
            if bridge is None:
                self._send_json(HTTPStatus.SERVICE_UNAVAILABLE, {"ok": False, "error": "mobile bridge unavailable"})
                return
            if path == "/api/mobile/session":
                body = self._read_json_body()
                code, res = bridge.set_session(bool(body.get("active", False)), str(body.get("call_id") or "pwa-mobile"))
                self._send_json(code, res)
                return
            if path == "/api/mobile/barge":
                body = self._read_json_body()
                code, res = bridge.barge(str(body.get("call_id") or "pwa-mobile"))
                self._send_json(code, res)
                return
            if path == "/api/mobile/chat":
                body = self._read_json_body()
                code, res = bridge.chat_turn(
                    str(body.get("text") or ""),
                    mute_audio=bool(body.get("mute_audio", True)),
                    call_id=str(body.get("call_id") or "pwa-mobile"),
                )
                self._send_json(code, res)
                return
            if path == "/api/mobile/voice":
                n = int(self.headers.get("Content-Length") or 0)
                if n <= 0 or n > 12_000_000:
                    self._send_json(HTTPStatus.BAD_REQUEST, {"ok": False, "error": "invalid wav size"})
                    return
                wav_in = self.rfile.read(n)
                call_id = (self.headers.get("X-Entity-Call-Id") or "pwa-mobile").strip()
                turn_id = (self.headers.get("X-Entity-Turn-Id") or "").strip()
                mute_audio = (self.headers.get("X-Entity-Mute-Audio") or "").strip() in ("1", "true", "yes")
                code, res = bridge.voice_turn(wav_in, call_id=call_id, turn_id=turn_id, mute_audio=mute_audio)
                self._send_json(code, res)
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
    parser.add_argument("--cos-url", default="http://127.0.0.1:7879")
    parser.add_argument("--face-bin", default="")
    parser.add_argument("--open", action="store_true")
    args = parser.parse_args()

    cos_dir = Path(args.cos_dir)
    hub = StateHub(cos_dir)
    hub.start()
    bridge = CosBridge(cos_url=args.cos_url, cos_dir=cos_dir, face_bin=args.face_bin or None)
    server = ThreadingHTTPServer((args.host, args.port), make_handler(hub, bridge))
    server.daemon_threads = True
    url = f"http://{args.host}:{args.port}"
    print(f"[entity-canvas-live] v2.1 PWA listening on {url} (cos={args.cos_url})", flush=True)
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
