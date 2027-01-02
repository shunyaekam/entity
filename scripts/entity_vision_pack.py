#!/usr/bin/env python3
"""
entity_vision_pack.py — Fast, token-efficient keyframe selector & 4x4 contact sheet packer.

Core design:
  - Runs in milliseconds on Apple Silicon CPU (OpenCV + NumPy + Pillow, zero heavy model load).
  - Drops motion-blurred frames via Laplacian variance sharpness scoring.
  - Drops near-duplicate frames via perceptual structure + HSV color histogram novelty delta.
  - Packs up to 16 best keyframes into a crisp labeled 4x4 (or adaptive) contact sheet at
    ~/.entity/vision/latest_sheet.jpg (~5-25 vision tokens/frame) while preserving full-res
    individual keyframes in ~/.entity/vision/scan_<ts>/frame_XX.jpg for on-demand zoom-in.
  - Atomically updates ~/.entity/vision/state.json and ~/.entity/vision/latest.jpg.
"""
from __future__ import annotations

import datetime
import json
import math
import os
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Optional, Sequence

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont

HOME = Path.home()
VISION_DIR = HOME / ".entity" / "vision"
LATEST_JPG = VISION_DIR / "latest.jpg"
LATEST_SHEET_JPG = VISION_DIR / "latest_sheet.jpg"
STATE_JSON = VISION_DIR / "state.json"
EVENTS_JSONL = VISION_DIR / "events.jsonl"


@dataclass
class FrameFeatures:
    sharpness: float
    luma_vec: np.ndarray  # normalized 32x18 float32 vector
    hsv_hist: np.ndarray  # normalized 16x8 HS histogram
    dhash: np.ndarray     # 64-bit boolean gradient hash


@dataclass
class CandidateFrame:
    frame_bgr: np.ndarray
    ts_offset_s: float
    features: FrameFeatures
    novelty: float = 1.0
    note: str = ""


def compute_sharpness(frame_bgr: np.ndarray) -> float:
    """Compute Laplacian variance on a standardized 480px-wide grayscale image."""
    h, w = frame_bgr.shape[:2]
    if w > 480:
        scale = 480.0 / w
        small = cv2.resize(frame_bgr, (480, max(1, int(h * scale))), interpolation=cv2.INTER_AREA)
    else:
        small = frame_bgr
    gray = cv2.cvtColor(small, cv2.COLOR_BGR2GRAY)
    return float(cv2.Laplacian(gray, cv2.CV_64F).var())


def extract_features(frame_bgr: np.ndarray) -> FrameFeatures:
    """Extract fast sharpness + perceptual structure + color histogram features (<1ms)."""
    sharp = compute_sharpness(frame_bgr)

    # 1. Normalized 32x18 grayscale luminance structure vector
    small = cv2.resize(frame_bgr, (32, 18), interpolation=cv2.INTER_AREA)
    gray = cv2.cvtColor(small, cv2.COLOR_BGR2GRAY).astype(np.float32)
    mean = float(gray.mean())
    std = float(gray.std()) + 1e-5
    luma_vec = ((gray - mean) / std).reshape(-1)

    # 2. 64-bit dHash (9x8 grayscale horizontal gradient)
    dh_small = cv2.resize(frame_bgr, (9, 8), interpolation=cv2.INTER_AREA)
    dh_gray = cv2.cvtColor(dh_small, cv2.COLOR_BGR2GRAY)
    dhash = (dh_gray[:, 1:] > dh_gray[:, :-1]).reshape(-1)

    # 3. 16x8 Hue-Saturation histogram on 160x90 thumbnail
    thumb = cv2.resize(frame_bgr, (160, 90), interpolation=cv2.INTER_AREA)
    hsv = cv2.cvtColor(thumb, cv2.COLOR_BGR2HSV)
    hist = cv2.calcHist([hsv], [0, 1], None, [16, 8], [0, 180, 0, 256]).reshape(-1)
    hist_sum = float(hist.sum()) + 1e-6
    hsv_hist = (hist / hist_sum).astype(np.float32)

    return FrameFeatures(sharpness=sharp, luma_vec=luma_vec, hsv_hist=hsv_hist, dhash=dhash)


def perceptual_distance(a: FrameFeatures, b: FrameFeatures) -> float:
    """Return perceptual novelty in [0.0, 1.0] combining structure, dHash, and color."""
    # Cosine distance on zero-mean normalized luminance
    denom = (float(np.linalg.norm(a.luma_vec)) * float(np.linalg.norm(b.luma_vec))) + 1e-6
    cos_sim = float(np.dot(a.luma_vec, b.luma_vec)) / denom
    luma_dist = max(0.0, min(1.0, (1.0 - cos_sim) * 0.5))

    # Hamming distance on 64-bit dHash
    hamming = float(np.mean(a.dhash != b.dhash))

    # L1 / Bhattacharyya-like histogram distance (0..1)
    hist_dist = float(0.5 * np.sum(np.abs(a.hsv_hist - b.hsv_hist)))

    # Weighted blend tuned for indoor room pans & handheld object inspection
    return 0.45 * luma_dist + 0.35 * hamming + 0.20 * hist_dist


class LiveKeyframeFilter:
    """Stateful real-time filter used during live iPhone/webcam scanning."""

    def __init__(
        self,
        max_frames: int = 16,
        min_sharpness: float = 35.0,
        novelty_threshold: float = 0.14,
        full_res_max_edge: int = 1600,
    ) -> None:
        self.max_frames = max(1, min(16, max_frames))
        self.min_sharpness = min_sharpness
        self.novelty_threshold = novelty_threshold
        self.full_res_max_edge = full_res_max_edge
        self.started_at = time.monotonic()
        self.received = 0
        self.dropped_blurry = 0
        self.dropped_duplicate = 0
        self.kept: list[CandidateFrame] = []
        self._best_fallback: Optional[CandidateFrame] = None

    def _cap_resolution(self, frame_bgr: np.ndarray) -> np.ndarray:
        h, w = frame_bgr.shape[:2]
        scale = min(1.0, self.full_res_max_edge / max(h, w))
        if scale < 1.0:
            return cv2.resize(
                frame_bgr, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
            )
        return frame_bgr

    def consider(
        self,
        frame_bgr: np.ndarray,
        ts_offset_s: Optional[float] = None,
        force: bool = False,
    ) -> tuple[bool, str, float, float]:
        """Evaluate a frame. Returns (accepted, reason, sharpness, novelty)."""
        self.received += 1
        offset = (time.monotonic() - self.started_at) if ts_offset_s is None else ts_offset_s
        feats = extract_features(frame_bgr)

        # Keep sharpest frame as fallback in case the entire room is very dim/low-contrast
        if self._best_fallback is None or feats.sharpness > self._best_fallback.features.sharpness:
            self._best_fallback = CandidateFrame(
                frame_bgr=self._cap_resolution(frame_bgr),
                ts_offset_s=offset,
                features=feats,
                novelty=1.0,
            )

        if not force and feats.sharpness < self.min_sharpness:
            self.dropped_blurry += 1
            return False, "blurry", feats.sharpness, 0.0

        if not self.kept:
            self.kept.append(
                CandidateFrame(
                    frame_bgr=self._cap_resolution(frame_bgr),
                    ts_offset_s=offset,
                    features=feats,
                    novelty=1.0,
                )
            )
            return True, "initial", feats.sharpness, 1.0

        # Compare against the most recent kept frame AND nearest kept frame
        last_nov = perceptual_distance(feats, self.kept[-1].features)
        min_nov = min(perceptual_distance(feats, k.features) for k in self.kept)
        novelty = min(last_nov, min_nov * 1.15)

        if not force and novelty < self.novelty_threshold:
            # If this frame is substantially sharper than the last kept frame of the same view,
            # silently upgrade the last kept frame in-place!
            if last_nov < self.novelty_threshold * 0.7 and feats.sharpness > self.kept[-1].features.sharpness * 1.25:
                self.kept[-1] = CandidateFrame(
                    frame_bgr=self._cap_resolution(frame_bgr),
                    ts_offset_s=offset,
                    features=feats,
                    novelty=self.kept[-1].novelty,
                )
                return True, "upgraded_sharper", feats.sharpness, last_nov
            self.dropped_duplicate += 1
            return False, "duplicate", feats.sharpness, novelty

        cand = CandidateFrame(
            frame_bgr=self._cap_resolution(frame_bgr),
            ts_offset_s=offset,
            features=feats,
            novelty=novelty,
        )
        if len(self.kept) < self.max_frames:
            self.kept.append(cand)
            return True, "novel", feats.sharpness, novelty

        # Already at max_frames: replace the lowest-value (least novel) interior frame if this is better
        if len(self.kept) >= 3:
            worst_idx = min(range(1, len(self.kept)), key=lambda i: self.kept[i].novelty)
            if novelty > self.kept[worst_idx].novelty * 1.15:
                self.kept.pop(worst_idx)
                self.kept.append(cand)
                return True, "replaced_weaker", feats.sharpness, novelty

        self.dropped_duplicate += 1
        return False, "buffer_full", feats.sharpness, novelty

    def finalized_frames(self) -> list[CandidateFrame]:
        if self.kept:
            return list(self.kept)
        if self._best_fallback is not None:
            return [self._best_fallback]
        return []


def select_best_keyframes(
    frames: Sequence[tuple[np.ndarray, float]],
    max_frames: int = 16,
    min_sharpness: float = 35.0,
    novelty_threshold: float = 0.14,
) -> tuple[list[CandidateFrame], int, int]:
    """Offline selection over a sequence of (frame_bgr, ts_offset_s) pairs."""
    filt = LiveKeyframeFilter(
        max_frames=max_frames,
        min_sharpness=min_sharpness,
        novelty_threshold=novelty_threshold,
    )
    for frame_bgr, ts_off in frames:
        filt.consider(frame_bgr, ts_offset_s=ts_off)
    selected = filt.finalized_frames()

    # If the user uploaded a short video/burst and strict thresholds kept very few frames,
    # relax thresholds once so we still give Entity useful coverage.
    if len(selected) < min(4, len(frames)) and len(frames) > 1:
        relaxed = LiveKeyframeFilter(
            max_frames=max_frames,
            min_sharpness=max(5.0, min_sharpness * 0.25),
            novelty_threshold=max(0.05, novelty_threshold * 0.5),
        )
        for frame_bgr, ts_off in frames:
            relaxed.consider(frame_bgr, ts_offset_s=ts_off)
        selected = relaxed.finalized_frames()
        return selected, relaxed.dropped_blurry, relaxed.dropped_duplicate

    return selected, filt.dropped_blurry, filt.dropped_duplicate


def choose_grid(count: int, force_4x4: bool = False) -> tuple[int, int]:
    """Choose compact (cols, rows) grid up to 4x4."""
    if force_4x4:
        return (4, 4)
    if count <= 1:
        return (1, 1)
    if count == 2:
        return (2, 1)
    if count <= 4:
        return (2, 2)
    if count <= 6:
        return (3, 2)
    if count <= 9:
        return (3, 3)
    if count <= 12:
        return (4, 3)
    return (4, 4)


def _load_font(size: int) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    for path in (
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/Helvetica.ttc",
    ):
        if os.path.exists(path):
            try:
                return ImageFont.truetype(path, size=size)
            except Exception:
                pass
    return ImageFont.load_default()


def render_contact_sheet(
    candidates: Sequence[CandidateFrame],
    tile_w: int = 384,
    tile_h: int = 288,
    force_4x4: bool = False,
    header_text: Optional[str] = None,
) -> tuple[Image.Image, tuple[int, int]]:
    """Render a crisp, labeled temporal contact sheet (max 4x4)."""
    if not candidates:
        raise ValueError("Cannot render contact sheet with zero frames")

    cols, rows = choose_grid(len(candidates), force_4x4=force_4x4)
    # Use higher per-tile resolution when there are fewer frames so detail stays super sharp
    if cols == 1 and rows == 1:
        tile_w, tile_h = 1024, 768
    elif cols == 2:
        tile_w, tile_h = 640, 480
    elif cols == 3:
        tile_w, tile_h = 480, 360

    pad = 4
    header_h = 28 if header_text else 0
    sheet_w = cols * tile_w + (cols + 1) * pad
    sheet_h = header_h + rows * tile_h + (rows + 1) * pad

    canvas = Image.new("RGB", (sheet_w, sheet_h), (14, 15, 18))
    draw = ImageDraw.Draw(canvas)
    badge_font = _load_font(max(13, tile_h // 18))
    header_font = _load_font(14)

    if header_text:
        draw.text((pad + 4, 6), header_text, fill=(210, 218, 228), font=header_font)

    for idx, cand in enumerate(candidates[: cols * rows]):
        r = idx // cols
        c = idx % cols
        x0 = pad + c * (tile_w + pad)
        y0 = header_h + pad + r * (tile_h + pad)

        rgb = cv2.cvtColor(cand.frame_bgr, cv2.COLOR_BGR2RGB)
        im = Image.fromarray(rgb)
        # Aspect-preserving letterbox/fit inside tile so nothing is distorted or cropped
        im.thumbnail((tile_w, tile_h), Image.Resampling.LANCZOS)
        ox = x0 + (tile_w - im.width) // 2
        oy = y0 + (tile_h - im.height) // 2
        canvas.paste(im, (ox, oy))

        # Crisp high-contrast corner label: "01 +1.4s"
        tag = f"{idx + 1:02d} +{cand.ts_offset_s:.1f}s"
        bbox = draw.textbbox((0, 0), tag, font=badge_font)
        tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
        draw.rectangle([x0 + 4, y0 + 4, x0 + 12 + tw, y0 + 10 + th], fill=(10, 12, 16))
        draw.text((x0 + 8, y0 + 6), tag, fill=(245, 248, 255), font=badge_font)

    return canvas, (cols, rows)


def estimate_vision_tokens(width: int, height: int) -> int:
    """Rough frontier VLM token estimate (~258 tokens per 768x768 tile)."""
    tiles_x = max(1, math.ceil(width / 768))
    tiles_y = max(1, math.ceil(height / 768))
    return tiles_x * tiles_y * 258


def _atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    tmp = path.with_suffix(".tmp.json")
    tmp.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def _atomic_save_jpeg(img: Image.Image, path: Path, quality: int = 84) -> None:
    tmp = path.with_suffix(".tmp.jpg")
    img.save(str(tmp), format="JPEG", quality=quality, optimize=True)
    os.replace(tmp, path)


def save_scan_bundle(
    candidates: Sequence[CandidateFrame],
    *,
    source: str,
    mode: str,
    label: str = "",
    dropped_blurry: int = 0,
    dropped_duplicate: int = 0,
    force_4x4: bool = False,
    vision_dir: Path = VISION_DIR,
) -> dict[str, Any]:
    """
    Save full-res individual keyframes + packed 4x4 contact sheet and atomically update:
      - ~/.entity/vision/latest_sheet.jpg
      - ~/.entity/vision/latest.jpg
      - ~/.entity/vision/state.json
      - ~/.entity/vision/scan_<ts>/frame_01.jpg ... + sheet.jpg + manifest.json
    """
    if not candidates:
        raise ValueError("No keyframes to save")

    vision_dir.mkdir(parents=True, exist_ok=True)
    now = time.time()
    dt = datetime.datetime.fromtimestamp(now)
    scan_id = f"scan_{dt.strftime('%Y%m%d_%H%M%S')}"
    scan_dir = vision_dir / scan_id
    # Avoid collision if two scans happen within the same second
    suffix = 1
    while scan_dir.exists():
        scan_id = f"scan_{dt.strftime('%Y%m%d_%H%M%S')}_{suffix}"
        scan_dir = vision_dir / scan_id
        suffix += 1
    scan_dir.mkdir(parents=True, exist_ok=True)

    frame_records: list[dict[str, Any]] = []
    best_frame_idx = 0
    best_sharp = -1.0

    for idx, cand in enumerate(candidates, start=1):
        fname = f"frame_{idx:02d}.jpg"
        fpath = scan_dir / fname
        cv2.imwrite(str(fpath), cand.frame_bgr, [int(cv2.IMWRITE_JPEG_QUALITY), 88])
        h, w = cand.frame_bgr.shape[:2]
        if cand.features.sharpness > best_sharp:
            best_sharp = cand.features.sharpness
            best_frame_idx = idx - 1
        frame_records.append(
            {
                "index": idx,
                "file": str(fpath),
                "ts_offset_s": round(cand.ts_offset_s, 2),
                "sharpness": round(cand.features.sharpness, 1),
                "novelty": round(cand.novelty, 3),
                "width": w,
                "height": h,
            }
        )

    iso = dt.strftime("%Y-%m-%d %H:%M:%S")
    header = f"ENTITY VISION | {mode.upper()} | {source} | {iso}"
    if label:
        header += f" | {label}"
    sheet_img, (cols, rows) = render_contact_sheet(
        candidates, force_4x4=force_4x4, header_text=header
    )
    sheet_in_scan = scan_dir / "sheet.jpg"
    sheet_img.save(str(sheet_in_scan), format="JPEG", quality=84, optimize=True)

    latest_sheet = vision_dir / "latest_sheet.jpg"
    _atomic_save_jpeg(sheet_img, latest_sheet, quality=84)

    # Also update latest.jpg with the sharpest/last single frame for backward compatibility
    best_bgr = candidates[best_frame_idx].frame_bgr
    best_rgb = cv2.cvtColor(best_bgr, cv2.COLOR_BGR2RGB)
    best_img = Image.fromarray(best_rgb)
    best_img.thumbnail((1280, 1280), Image.Resampling.LANCZOS)
    latest_jpg = vision_dir / "latest.jpg"
    _atomic_save_jpeg(best_img, latest_jpg, quality=84)

    approx_tokens = estimate_vision_tokens(sheet_img.width, sheet_img.height)
    manifest: dict[str, Any] = {
        "schema": "entity.vision.state.v1",
        "scan_id": scan_id,
        "updated_at": round(now, 3),
        "iso": iso,
        "mode": mode,
        "source": source,
        "label": label,
        "scan_dir": str(scan_dir),
        "latest_sheet": str(latest_sheet),
        "latest_frame": str(latest_jpg),
        "sheet_in_scan": str(sheet_in_scan),
        "frame_count": len(frame_records),
        "grid": f"{cols}x{rows}",
        "sheet_width": sheet_img.width,
        "sheet_height": sheet_img.height,
        "approx_sheet_tokens": approx_tokens,
        "tokens_per_frame": round(approx_tokens / max(1, len(frame_records)), 1),
        "dropped_blurry": dropped_blurry,
        "dropped_duplicate": dropped_duplicate,
        "frames": frame_records,
    }

    _atomic_write_json(scan_dir / "manifest.json", manifest)
    _atomic_write_json(vision_dir / "state.json", manifest)

    # Append compact summary event to events.jsonl
    event = {
        "ts": round(now, 3),
        "iso": iso,
        "source": source,
        "reason": mode,
        "scan_id": scan_id,
        "frame_count": len(frame_records),
        "grid": f"{cols}x{rows}",
        "label": label,
        "latest_sheet": str(latest_sheet),
    }
    with (vision_dir / "events.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(event, ensure_ascii=False) + "\n")

    return manifest


def extract_frames_from_video(
    video_path: Path, sample_fps: float = 2.0, max_raw_frames: int = 120
) -> list[tuple[np.ndarray, float]]:
    """Decode sampled frames from a video file (MOV/MP4/WebM) using OpenCV."""
    cap = cv2.VideoCapture(str(video_path))
    if not cap.isOpened():
        raise RuntimeError(f"Failed to open video file: {video_path}")
    fps = cap.get(cv2.CAP_PROP_FPS) or 30.0
    step = max(1, int(round(fps / max(0.25, sample_fps))))
    out: list[tuple[np.ndarray, float]] = []
    idx = 0
    try:
        while len(out) < max_raw_frames:
            ok, frame = cap.read()
            if not ok or frame is None:
                break
            if idx % step == 0:
                out.append((frame, idx / fps))
            idx += 1
    finally:
        cap.release()
    return out


def decode_jpeg_bytes(data: bytes) -> np.ndarray:
    """Decode raw JPEG/PNG/WebP bytes into a BGR numpy array."""
    arr = np.frombuffer(data, dtype=np.uint8)
    frame = cv2.imdecode(arr, cv2.IMREAD_COLOR)
    if frame is None:
        # Fallback via Pillow (handles HEIC/EXIF/odd formats if Pillow plugin available)
        import io
        im = Image.open(io.BytesIO(data)).convert("RGB")
        frame = cv2.cvtColor(np.array(im), cv2.COLOR_RGB2BGR)
    return frame
