#!/usr/bin/env python3
"""
entity_vision_cameras.py — Unified Camera Pool for Entity Vision.

Combines:
  1. Local AVFoundation cameras (MacBook Pro Camera, iPhone Continuity Camera).
  2. Configured network cameras in ~/.entity/vision/cameras.json (including `--source printer`
     for Bambu Lab P1S/A1/X1C, Klipper/Mainsail/Fluidd, OctoPrint, or generic RTSP/HTTP JPEG).

Graceful by design: if the 3D printer is unconfigured or powered off, returns a clear
status without hanging (short connect timeout).
"""
from __future__ import annotations

import json
import os
import re
import socket
import ssl
import struct
import subprocess
import time
import urllib.request
from pathlib import Path
from typing import Any, Optional

import cv2
import numpy as np

HOME = Path.home()
VISION_DIR = HOME / ".entity" / "vision"
CAMERAS_JSON = VISION_DIR / "cameras.json"

DEFAULT_CAMERAS_CONFIG: dict[str, Any] = {
    "schema": "entity.vision.cameras.v1",
    "cameras": {
        "printer": {
            "enabled": False,
            "kind": "3d_printer",
            "protocol": "auto",
            "url": "",
            "ip": "",
            "access_code": "",
            "notes": (
                "Configure once printer is on LAN/Tailscale: "
                "entity-vision cameras set printer <http-snapshot-url | rtsp-url | bambu-ip> "
                "[--access-code CODE] [--protocol auto|http|rtsp|bambu_p1]"
            ),
        }
    },
}


def load_cameras_config(path: Path = CAMERAS_JSON) -> dict[str, Any]:
    """Load ~/.entity/vision/cameras.json, creating a clean template if absent."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists():
        tmp = path.with_suffix(".tmp.json")
        tmp.write_text(json.dumps(DEFAULT_CAMERAS_CONFIG, indent=2) + "\n", encoding="utf-8")
        os.replace(tmp, path)
        return json.loads(json.dumps(DEFAULT_CAMERAS_CONFIG))
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if "cameras" not in data or not isinstance(data["cameras"], dict):
            data["cameras"] = {}
        return data
    except Exception:
        return json.loads(json.dumps(DEFAULT_CAMERAS_CONFIG))


def save_cameras_config(cfg: dict[str, Any], path: Path = CAMERAS_JSON) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp.json")
    tmp.write_text(json.dumps(cfg, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def configure_network_camera(
    name: str,
    target: str,
    *,
    protocol: str = "auto",
    access_code: str = "",
    kind: str = "3d_printer",
    path: Path = CAMERAS_JSON,
) -> dict[str, Any]:
    """Save or update a named network camera (e.g. 'printer') in cameras.json."""
    cfg = load_cameras_config(path)
    target = target.strip()
    is_url = "://" in target

    entry: dict[str, Any] = {
        "enabled": True,
        "kind": kind,
        "protocol": protocol,
        "url": target if is_url else "",
        "ip": "" if is_url else target,
        "access_code": access_code.strip(),
    }
    if not is_url and protocol == "auto":
        # If an access code was provided with a bare IP, default to Bambu P1/A1 TLS or X1C RTSPS
        if access_code:
            entry["protocol"] = "bambu_p1"
        else:
            entry["protocol"] = "http"
            entry["url"] = f"http://{target}/webcam/?action=snapshot"
    elif is_url and protocol == "auto":
        if target.lower().startswith(("rtsp://", "rtsps://")):
            entry["protocol"] = "rtsp"
        else:
            entry["protocol"] = "http"

    cfg["cameras"][name.lower()] = entry
    save_cameras_config(cfg, path)
    return entry


def list_avfoundation_cameras() -> list[dict[str, Any]]:
    """Query ffmpeg AVFoundation for available video cameras (MacBook + iPhone Continuity Cam)."""
    try:
        proc = subprocess.run(
            ["ffmpeg", "-f", "avfoundation", "-list_devices", "true", "-i", ""],
            capture_output=True,
            text=True,
            timeout=5,
        )
        out = proc.stderr or proc.stdout or ""
    except Exception:
        return []

    cameras: list[dict[str, Any]] = []
    in_video = False
    for line in out.splitlines():
        if "AVFoundation video devices:" in line:
            in_video = True
            continue
        if "AVFoundation audio devices:" in line:
            break
        if in_video:
            m = re.search(r"\[(\d+)\]\s+(.+)$", line.strip())
            if m:
                idx = int(m.group(1))
                name = m.group(2).strip()
                if name.lower().startswith("capture screen"):
                    continue
                is_mac = "macbook" in name.lower() or "facetime" in name.lower()
                is_desk = "desk view" in name.lower()
                cameras.append(
                    {
                        "id": f"av:{idx}",
                        "index": idx,
                        "name": name,
                        "kind": "mac" if is_mac else "continuity_iphone",
                        "desk_view": is_desk,
                        "transport": "avfoundation",
                        "enabled": True,
                    }
                )
    return cameras


def list_all_cameras(path: Path = CAMERAS_JSON) -> list[dict[str, Any]]:
    """Return unified list of AVFoundation + configured network cameras."""
    cams = list_avfoundation_cameras()
    cfg = load_cameras_config(path)
    for name, info in (cfg.get("cameras") or {}).items():
        endpoint = info.get("url") or info.get("ip") or "(not configured)"
        cams.append(
            {
                "id": name,
                "index": None,
                "name": f"{name} ({info.get('protocol', 'auto')}: {endpoint})",
                "kind": info.get("kind", "network"),
                "desk_view": False,
                "transport": "network",
                "enabled": bool(info.get("enabled") and (info.get("url") or info.get("ip"))),
                "config": info,
            }
        )
    return cams


def _grab_http_snapshot(url: str, timeout_s: float = 4.0) -> np.ndarray:
    req = urllib.request.Request(url, headers={"User-Agent": "entity-vision/1.0"})
    with urllib.request.urlopen(req, timeout=timeout_s) as resp:
        data = resp.read()
    arr = np.frombuffer(data, dtype=np.uint8)
    frame = cv2.imdecode(arr, cv2.IMREAD_COLOR)
    if frame is None:
        raise RuntimeError(f"HTTP snapshot at {url} did not return a valid image")
    return frame


def _grab_bambu_p1_jpeg(ip: str, access_code: str, port: int = 6000, timeout_s: float = 4.0) -> np.ndarray:
    """
    Minimal Bambu Lab P1P/P1S/A1/A1-Mini LAN camera frame grabber (TLS port 6000).
    Protocol: 80-byte auth packet (len=0x40, type=0x3000, user='bblp', pass=access_code),
    followed by 16-byte frame headers (uint32 payload_size) + raw JPEG payload.
    """
    auth = bytearray(80)
    struct.pack_into("<I", auth, 0, 0x40)
    struct.pack_into("<I", auth, 4, 0x3000)
    auth[16 : 16 + 4] = b"bblp"
    code_bytes = access_code.encode("ascii")[:32]
    auth[48 : 48 + len(code_bytes)] = code_bytes

    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE

    with socket.create_connection((ip, port), timeout=timeout_s) as raw_sock:
        with ctx.wrap_socket(raw_sock, server_hostname=ip) as sock:
            sock.settimeout(timeout_s)
            sock.sendall(auth)
            hdr = b""
            while len(hdr) < 16:
                chunk = sock.recv(16 - len(hdr))
                if not chunk:
                    raise RuntimeError("Bambu camera closed connection during header")
                hdr += chunk
            payload_len = struct.unpack_from("<I", hdr, 0)[0]
            if payload_len <= 0 or payload_len > 10_000_000:
                raise RuntimeError(f"Unexpected Bambu JPEG frame size: {payload_len}")
            buf = bytearray()
            while len(buf) < payload_len:
                chunk = sock.recv(min(65536, payload_len - len(buf)))
                if not chunk:
                    break
                buf.extend(chunk)
    arr = np.frombuffer(bytes(buf), dtype=np.uint8)
    frame = cv2.imdecode(arr, cv2.IMREAD_COLOR)
    if frame is None:
        raise RuntimeError("Failed to decode Bambu LAN JPEG frame")
    return frame


def _grab_rtsp_frame(url: str, timeout_s: float = 5.0) -> np.ndarray:
    """Grab one crisp frame from RTSP/RTSPS using ffmpeg (more reliable than cv2 for TLS/RTSPS)."""
    cmd = [
        "ffmpeg",
        "-hide_banner",
        "-loglevel",
        "error",
        "-rtsp_transport",
        "tcp",
        "-i",
        url,
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "-",
    ]
    proc = subprocess.run(cmd, capture_output=True, timeout=timeout_s)
    if proc.returncode != 0 or not proc.stdout:
        err = (proc.stderr or b"").decode("utf-8", errors="replace").strip()
        raise RuntimeError(f"RTSP capture failed for {url}: {err or 'no frame'}")
    arr = np.frombuffer(proc.stdout, dtype=np.uint8)
    frame = cv2.imdecode(arr, cv2.IMREAD_COLOR)
    if frame is None:
        raise RuntimeError(f"Could not decode RTSP frame from {url}")
    return frame


def resolve_network_camera(source: str, path: Path = CAMERAS_JSON) -> Optional[tuple[str, dict[str, Any]]]:
    """If source matches a configured network camera name (e.g. 'printer'), return (name, entry)."""
    low = source.strip().lower()
    cfg = load_cameras_config(path)
    cams = cfg.get("cameras") or {}
    if low in cams:
        return low, cams[low]
    return None


def capture_network_frame(name: str, entry: dict[str, Any], timeout_s: float = 4.0) -> tuple[np.ndarray, str]:
    """Capture a single BGR frame from a configured network camera (HTTP/RTSP/Bambu)."""
    url = str(entry.get("url") or "").strip()
    ip = str(entry.get("ip") or "").strip()
    code = str(entry.get("access_code") or "").strip()
    proto = str(entry.get("protocol") or "auto").lower()

    if not entry.get("enabled") or (not url and not ip):
        raise RuntimeError(
            f"Camera '{name}' is not configured yet. Configure it with:\n"
            f"  entity-vision cameras set {name} <url-or-ip> [--access-code CODE] [--protocol auto|http|rtsp|bambu_p1]\n"
            f"Config file: {CAMERAS_JSON}"
        )

    try:
        if proto == "bambu_p1" or (proto == "auto" and ip and code and not url):
            frame = _grab_bambu_p1_jpeg(ip, code, timeout_s=timeout_s)
            return frame, f"printer:bambu_p1:{ip}"

        if proto == "rtsp" or url.lower().startswith(("rtsp://", "rtsps://")):
            if not url and ip:
                url = f"rtsps://bblp:{code}@{ip}:322/streaming/live/1" if code else f"rtsp://{ip}:554/stream"
            frame = _grab_rtsp_frame(url, timeout_s=timeout_s)
            return frame, f"{name}:rtsp"

        # HTTP JPEG snapshot (OctoPrint / Mainsail / Fluidd / Crowsnest / generic)
        snap_url = url or f"http://{ip}/webcam/?action=snapshot"
        frame = _grab_http_snapshot(snap_url, timeout_s=timeout_s)
        return frame, f"{name}:http"
    except Exception as exc:
        raise RuntimeError(
            f"Camera '{name}' is unreachable (powered off or wrong IP/URL?): {exc}"
        ) from exc
