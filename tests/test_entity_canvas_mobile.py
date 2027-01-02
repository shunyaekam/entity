#!/usr/bin/env python3
"""Unit & integration tests for Entity Mobile PWA + Audio/Chat Bridge in scripts/entity-canvas-live.py."""
from __future__ import annotations

import base64
import importlib.util
import io
import json
import struct
import tempfile
import threading
import time
import unittest
import urllib.request
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def _load_canvas_module():
    path = Path(__file__).resolve().parent.parent / "scripts" / "entity-canvas-live.py"
    spec = importlib.util.spec_from_file_location("entity_canvas_live", str(path))
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _make_wav(sr: int = 16000, dur_s: float = 0.25) -> bytes:
    n = int(sr * dur_s)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(struct.pack(f"<{n}h", *([0] * n)))
    return buf.getvalue()


class TestEntityCanvasMobilePWA(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.mod = _load_canvas_module()
        cls.tmpdir = tempfile.TemporaryDirectory()
        cls.cos_dir = Path(cls.tmpdir.name)
        cls.mock_events: list[dict] = []
        cls.reply_wav = _make_wav(sr=24000, dur_s=0.40)

        # Start mock entity-cos server
        class MockCosHandler(BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def _json(self, code: int, payload: dict) -> None:
                raw = json.dumps(payload).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_POST(self) -> None:
                n = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(n) if n > 0 else b""
                if self.path == "/api/phone-state":
                    body = json.loads(raw.decode("utf-8"))
                    cls.mock_events.append({"path": self.path, "body": body})
                    self._json(200, {"ok": True, "phone_call_active": bool(body.get("active"))})
                    return
                if self.path == "/api/hush":
                    cls.mock_events.append({"path": self.path})
                    self._json(200, {"ok": True})
                    return
                if self.path == "/api/mute":
                    body = json.loads(raw.decode("utf-8"))
                    cls.mock_events.append({"path": self.path, "body": body})
                    self._json(200, {"ok": True, "muted": bool(body.get("muted", True))})
                    return
                if self.path == "/api/ask-sync":
                    body = json.loads(raw.decode("utf-8"))
                    cls.mock_events.append({"path": self.path, "body": body})
                    self._json(200, {"ok": True, "reply": f"Echo: {body.get('text', '')}"})
                    return
                if self.path == "/api/phone-turn":
                    cls.mock_events.append({
                        "path": self.path,
                        "call_id": self.headers.get("X-Entity-Call-Id"),
                        "turn_id": self.headers.get("X-Entity-Turn-Id"),
                        "wav_len": len(raw),
                    })
                    # Write full turn record to turns.jsonl just like entity-cos does
                    full_reply = "Here is the complete acoustic phase cancellation explanation without truncation."
                    rec = {
                        "id": 999,
                        "ts": time.time(),
                        "channel": "phone",
                        "user": "Explain phase cancellation.",
                        "assistant": full_reply,
                    }
                    with (cls.cos_dir / "turns.jsonl").open("a", encoding="utf-8") as f:
                        f.write(json.dumps(rec) + "\n")
                    self.send_response(200)
                    self.send_header("Content-Type", "audio/wav")
                    self.send_header("X-Entity-Reply", full_reply[:40])
                    self.send_header("Content-Length", str(len(cls.reply_wav)))
                    self.end_headers()
                    self.wfile.write(cls.reply_wav)
                    return
                self._json(404, {"error": "not found"})

        cls.cos_server = ThreadingHTTPServer(("127.0.0.1", 0), MockCosHandler)
        cls.cos_port = cls.cos_server.server_address[1]
        threading.Thread(target=cls.cos_server.serve_forever, daemon=True).start()

        # Start entity-canvas-live server wired to mock entity-cos
        cls.hub = cls.mod.StateHub(cls.cos_dir)
        cls.hub.start()
        cls.bridge = cls.mod.CosBridge(
            cos_url=f"http://127.0.0.1:{cls.cos_port}",
            cos_dir=cls.cos_dir,
            face_bin="/nonexistent/entity-face",
        )
        cls.canvas_server = ThreadingHTTPServer(("127.0.0.1", 0), cls.mod.make_handler(cls.hub, cls.bridge))
        cls.canvas_port = cls.canvas_server.server_address[1]
        cls.base = f"http://127.0.0.1:{cls.canvas_port}"
        threading.Thread(target=cls.canvas_server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.hub.stop()
        cls.canvas_server.shutdown()
        cls.canvas_server.server_close()
        cls.cos_server.shutdown()
        cls.cos_server.server_close()
        cls.tmpdir.cleanup()

    def _get(self, path: str) -> tuple[int, dict[str, str], bytes]:
        with urllib.request.urlopen(f"{self.base}{path}", timeout=5) as r:
            return r.status, {k.lower(): v for k, v in r.headers.items()}, r.read()

    def _post_json(self, path: str, payload: dict) -> tuple[int, dict]:
        req = urllib.request.Request(
            f"{self.base}{path}",
            data=json.dumps(payload).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=5) as r:
            return r.status, json.loads(r.read().decode("utf-8"))

    def test_pwa_manifest_icons_and_html_meta(self) -> None:
        code, hdrs, body = self._get("/manifest.json")
        self.assertEqual(code, 200)
        self.assertIn("manifest+json", hdrs["content-type"])
        mf = json.loads(body.decode("utf-8"))
        self.assertEqual(mf["display"], "standalone")
        self.assertEqual(mf["background_color"], "#05070b")
        self.assertEqual(mf["theme_color"], "#05070b")

        code, hdrs, sw = self._get("/sw.js")
        self.assertEqual(code, 200)
        self.assertIn("javascript", hdrs["content-type"])
        self.assertIn("/events", sw.decode("utf-8"))

        for icon_path, sig in [
            ("/icon.svg", b"<svg"),
            ("/apple-touch-icon.png", b"\x89PNG\r\n\x1a\n"),
            ("/icon-192.png", b"\x89PNG\r\n\x1a\n"),
            ("/icon-512.png", b"\x89PNG\r\n\x1a\n"),
        ]:
            code, _, data = self._get(icon_path)
            self.assertEqual(code, 200)
            self.assertTrue(data.startswith(sig), f"{icon_path} bad signature")

        code, _, html_b = self._get("/")
        self.assertEqual(code, 200)
        html = html_b.decode("utf-8")
        for token in [
            'viewport-fit=cover',
            'apple-mobile-web-app-capable',
            'black-translucent',
            'href="/manifest.json"',
            'href="/apple-touch-icon.png"',
            'id="corner-dock"',
            'id="btn-room-mute"',
            'id="btn-chat"',
            'id="btn-mic"',
            'id="artifact-frame"',
            'sandbox="allow-scripts allow-same-origin"',
            'body.client-desktop #btn-mic { display: none; }',
            'body.client-mobile #btn-room-mute { display: none; }',
            '--artifact-dock-h',
            'id="chat-bar"',
            'id="chat-mute"',
        ]:
            self.assertIn(token, html)

        code, _, health_b = self._get("/health")
        self.assertEqual(code, 200)
        h = json.loads(health_b.decode("utf-8"))
        self.assertTrue(h["ok"])
        self.assertTrue(h["pwa"])
        self.assertTrue(h["mobile_bridge"])
        self.assertTrue(h["artifact_viewport"])
        self.assertTrue(h["room_mic_mute"])

    def test_mobile_session_and_barge(self) -> None:
        code, res = self._post_json("/api/mobile/session", {"active": True, "call_id": "pwa-test1"})
        self.assertEqual(code, 200)
        self.assertTrue(res["ok"])
        self.assertTrue(res["phone_call_active"])

        code, res = self._post_json("/api/mobile/barge", {"call_id": "pwa-test1"})
        self.assertEqual(code, 200)
        self.assertTrue(res["ok"])

        code, res = self._post_json("/api/mobile/session", {"active": False, "call_id": "pwa-test1"})
        self.assertEqual(code, 200)
        self.assertFalse(res["phone_call_active"])

    def test_mobile_chat_muted(self) -> None:
        code, res = self._post_json("/api/mobile/chat", {"text": "Quiet check-in", "mute_audio": True})
        self.assertEqual(code, 200)
        self.assertTrue(res["ok"])
        self.assertEqual(res["reply"], "Echo: Quiet check-in")
        self.assertIsNone(res["audio_b64"])

    def test_mobile_voice_turn_and_full_reply_enrichment(self) -> None:
        wav_in = _make_wav(sr=16000, dur_s=0.30)
        req = urllib.request.Request(
            f"{self.base}/api/mobile/voice",
            data=wav_in,
            headers={
                "Content-Type": "audio/wav",
                "X-Entity-Call-Id": "pwa-voice1",
                "X-Entity-Turn-Id": "turn-001",
            },
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=5) as r:
            self.assertEqual(r.status, 200)
            res = json.loads(r.read().decode("utf-8"))
        self.assertTrue(res["ok"])
        self.assertFalse(res["rejected"])
        self.assertEqual(res["heard"], "Explain phase cancellation.")
        self.assertIn("without truncation", res["reply"])
        self.assertEqual(res["sample_rate"], 24000)
        self.assertGreaterEqual(res["duration_ms"], 350)
        decoded_wav = base64.b64decode(res["audio_b64"])
        self.assertEqual(decoded_wav, self.reply_wav)

    def test_universal_gpu_artifact_mount_and_whitelist_security(self) -> None:
        # 1. Create a real temporary HTML artifact and a non-HTML secret file
        art = self.cos_dir / "demo_3d.html"
        art.write_text("<!doctype html><html><body><canvas id='gl'></canvas></body></html>", encoding="utf-8")
        secret = self.cos_dir / "secret.txt"
        secret.write_text("top-secret", encoding="utf-8")

        # Non-HTML file must be rejected
        try:
            self._post_json("/api/mount", {"path": str(secret), "title": "SECRET"})
            self.fail("Expected HTTPError 400 for non-HTML file")
        except urllib.error.HTTPError as e:
            self.assertEqual(e.code, 400)

        # Mount real HTML artifact via POST /api/mount
        code, res = self._post_json("/api/mount", {"path": str(art), "title": "DEMO 3D"})
        self.assertEqual(code, 200)
        self.assertTrue(res["ok"])
        self.assertTrue(res["mounted"])
        tok = res["token"]
        self.assertTrue(tok)
        self.assertEqual(res["url"], f"/api/artifact?token={tok}")

        # Verify /api/artifact serves exact HTML for whitelisted token
        code, hdrs, body = self._get(res["url"])
        self.assertEqual(code, 200)
        self.assertIn("text/html", hdrs["content-type"])
        self.assertIn(b"<canvas id='gl'>", body)

        # Arbitrary / traversal / unknown token must return 404
        for bad in ["/api/artifact", "/api/artifact?token=../../etc/passwd", "/api/artifact?path=/etc/passwd"]:
            try:
                self._get(bad)
                self.fail(f"Expected 404 for {bad}")
            except urllib.error.HTTPError as e:
                self.assertEqual(e.code, 404)

        # Verify /api/state exposes artifact_url in scene
        code, _, state_b = self._get("/api/state")
        self.assertEqual(code, 200)
        st = json.loads(state_b.decode("utf-8"))
        self.assertEqual(st["scene"]["mode"], "artifact")
        self.assertEqual(st["scene"]["artifact_url"], res["url"])

        # Unmount cleanly
        code, res2 = self._post_json("/api/mount", {"clear": True})
        self.assertEqual(code, 200)
        self.assertFalse(res2["mounted"])
        code, _, state_b2 = self._get("/api/state")
        st2 = json.loads(state_b2.decode("utf-8"))
        self.assertIsNone(st2["scene"])

    def test_global_room_mic_mute_flag_and_cos_sync(self) -> None:
        code, _, raw = self._get("/api/mic/mute")
        self.assertEqual(code, 200)
        self.assertFalse(json.loads(raw.decode("utf-8"))["muted"])

        # Mute room mic
        code, res = self._post_json("/api/mic/mute", {"muted": True})
        self.assertEqual(code, 200)
        self.assertTrue(res["ok"])
        self.assertTrue(res["muted"])
        self.assertTrue(res["cos_synced"])
        self.assertTrue((self.cos_dir / "mic_muted").exists())

        code, _, st_raw = self._get("/api/state")
        self.assertTrue(json.loads(st_raw.decode("utf-8"))["mic_muted"])

        # Toggle back to live (no explicit body)
        code, res2 = self._post_json("/api/mic/mute", {})
        self.assertEqual(code, 200)
        self.assertFalse(res2["muted"])
        self.assertFalse((self.cos_dir / "mic_muted").exists())

        code, _, st_raw2 = self._get("/api/state")
        self.assertFalse(json.loads(st_raw2.decode("utf-8"))["mic_muted"])


if __name__ == "__main__":
    unittest.main()
