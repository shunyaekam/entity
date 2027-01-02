#!/usr/bin/env python3
"""
entity_vision_room.py — 2-Layer Persistent Room-Map Schema & Zero-Token Delta Reflex.

Layer 1 — Static Base Room Map (~/.entity/vision/room_map.json, ~400-550 tokens):
  - Ingests iPhone LiDAR exports (.usdz / .obj / .ply from Apple RoomPlan, Polycam, Scaniverse)
    OR walkthrough videos (.mov / .mp4, using sharp-keyframe 4x4 packer + optional --wall-m scale).
  - Compiles a compact semantic JSON room graph: dimensions_m, walls, anchors (desk,
    projector_wall, speakers, printer, furniture), cameras, and sheet_path.

Layer 2 — Event-Driven Zero-Token Delta Reflex (~/.entity/vision/room_deltas.jsonl):
  - Sub-millisecond local pixel-diff check against the last settled frame per camera
    (~/.entity/vision/settled/<cam>.jpg).
  - Burns ~0 CPU and 0 tokens when still; only logs a compact timestamped delta + crisp
    bounding-box crop (~/.entity/vision/deltas/delta_<ts>_<cam>.jpg) once change settles.
"""
from __future__ import annotations

import datetime
import json
import math
import os
import re
import shutil
import signal
import struct
import subprocess
import tempfile
import threading
import time
import zipfile
from pathlib import Path
from typing import Any, Callable, Optional

import cv2
import numpy as np

from entity_vision_pack import (
    VISION_DIR,
    extract_frames_from_video,
    save_scan_bundle,
    select_best_keyframes,
)

ROOM_MAP_JSON = VISION_DIR / "room_map.json"
ROOM_SHEET_JPG = VISION_DIR / "room_sheet.jpg"
ROOM_DELTAS_JSONL = VISION_DIR / "room_deltas.jsonl"
SETTLED_DIR = VISION_DIR / "settled"
DELTAS_DIR = VISION_DIR / "deltas"

LIDAR_EXTS = {".usdz", ".usda", ".obj", ".ply"}
VIDEO_EXTS = {".mov", ".mp4", ".m4v", ".webm", ".avi"}


def _atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp.json")
    tmp.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def _atomic_write_jpg(path: Path, frame_bgr: np.ndarray, quality: int = 86) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp.jpg")
    cv2.imwrite(str(tmp), frame_bgr, [int(cv2.IMWRITE_JPEG_QUALITY), quality])
    os.replace(tmp, path)


def load_room_map(path: Path = ROOM_MAP_JSON) -> Optional[dict[str, Any]]:
    if not path.exists():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None


# --------------------------------------------------------------------------- Layer 1: LiDAR & Video Ingest

def _normalize_points_to_meters(pts: np.ndarray) -> tuple[np.ndarray, str, str]:
    """
    Auto-detect units (m vs cm vs mm) and vertical axis (Y-up vs Z-up).
    Returns (pts_xyz_meters_yup, unit_note, up_axis).
    """
    if pts.size == 0:
        return pts, "empty", "y"
    # Use 2..98th percentile span to ignore stray LiDAR outlier rays
    lo = np.percentile(pts, 2, axis=0)
    hi = np.percentile(pts, 98, axis=0)
    spans = hi - lo
    max_span = float(np.max(spans))

    unit_note = "meters"
    scale = 1.0
    if max_span > 500.0:
        scale = 0.001
        unit_note = "mm_to_m"
    elif max_span > 35.0:
        scale = 0.01
        unit_note = "cm_to_m"
    pts_m = (pts - lo) * scale
    spans_m = spans * scale

    # Heuristic: room ceiling height is usually 2.0-3.5m; in Y-up (Apple/ARKit) Y is vertical,
    # in Z-up (Blender/CAD) Z is vertical. Keep Y-up unless Z is clearly the smallest vertical axis.
    up_axis = "y"
    if 1.8 <= spans_m[2] <= 4.2 and spans_m[2] < spans_m[1] * 0.95 and spans_m[1] > 3.2:
        # Swap Y and Z -> convert to Y-up canonical (X=width, Y=height, Z=depth)
        pts_m = pts_m[:, [0, 2, 1]]
        up_axis = "z_converted_to_y"
    return pts_m, unit_note, up_axis


def _summarize_geometry(
    pts_m: np.ndarray,
    named_groups: Optional[dict[str, np.ndarray]] = None,
) -> tuple[dict[str, float], list[dict[str, Any]], list[dict[str, Any]]]:
    """Compute room dimensions_m, 4 cardinal walls, and compact semantic anchors."""
    lo = np.percentile(pts_m, 2, axis=0)
    hi = np.percentile(pts_m, 98, axis=0)
    w_m = round(float(max(0.1, hi[0] - lo[0])), 2)
    h_m = round(float(max(0.1, hi[1] - lo[1])), 2)
    d_m = round(float(max(0.1, hi[2] - lo[2])), 2)
    dims = {
        "width": w_m,
        "depth": d_m,
        "height": h_m,
        "floor_area_m2": round(w_m * d_m, 2),
    }

    walls = [
        {"id": "north", "length_m": w_m, "height_m": h_m, "axis": "x", "pos_m": [round(w_m / 2, 2), 0.0, 0.0]},
        {"id": "south", "length_m": w_m, "height_m": h_m, "axis": "x", "pos_m": [round(w_m / 2, 2), 0.0, d_m]},
        {"id": "west", "length_m": d_m, "height_m": h_m, "axis": "z", "pos_m": [0.0, 0.0, round(d_m / 2, 2)]},
        {"id": "east", "length_m": d_m, "height_m": h_m, "axis": "z", "pos_m": [w_m, 0.0, round(d_m / 2, 2)]},
    ]

    anchors: list[dict[str, Any]] = []
    if named_groups:
        for gname, gpts in list(named_groups.items())[:20]:
            if gpts.shape[0] < 3:
                continue
            glo = gpts.min(axis=0)
            ghi = gpts.max(axis=0)
            center = 0.5 * (glo + ghi)
            size = ghi - glo
            low_name = gname.lower()
            kind = "wall" if "wall" in low_name else (
                "opening" if any(k in low_name for k in ("door", "window", "opening")) else (
                    "speaker" if "speaker" in low_name else (
                        "projector" if "projector" in low_name else "furniture"
                    )
                )
            )
            anchors.append(
                {
                    "id": re.sub(r"[^a-zA-Z0-9_]+", "_", gname).strip("_").lower()[:32] or "item",
                    "kind": kind,
                    "pos_m": [round(float(center[0]), 2), round(float(center[1]), 2), round(float(center[2]), 2)],
                    "size_m": [round(float(size[0]), 2), round(float(size[1]), 2), round(float(size[2]), 2)],
                }
            )
    return dims, walls, anchors


def _parse_obj(path: Path) -> tuple[np.ndarray, dict[str, np.ndarray]]:
    verts: list[tuple[float, float, float]] = []
    group_indices: dict[str, list[int]] = {}
    cur_group = "room"

    with path.open("r", encoding="utf-8", errors="ignore") as fh:
        for line in fh:
            if line.startswith("v "):
                parts = line.split()
                if len(parts) >= 4:
                    try:
                        verts.append((float(parts[1]), float(parts[2]), float(parts[3])))
                        group_indices.setdefault(cur_group, []).append(len(verts) - 1)
                    except ValueError:
                        pass
            elif line.startswith(("o ", "g ")):
                name = line[2:].strip()
                if name:
                    cur_group = name

    if not verts:
        raise RuntimeError(f"OBJ file contains no vertices: {path}")
    arr = np.array(verts, dtype=np.float32)
    pts_m, _unit, _up = _normalize_points_to_meters(arr)
    groups: dict[str, np.ndarray] = {}
    for gname, idxs in group_indices.items():
        if gname.lower() not in ("room", "default", "mesh") and len(idxs) >= 3:
            groups[gname] = pts_m[idxs]
    return pts_m, groups


def _parse_ply(path: Path) -> np.ndarray:
    """Parse ASCII or binary_little_endian PLY vertices into Nx3 float32 meters."""
    with path.open("rb") as fh:
        fmt = "ascii"
        n_verts = 0
        props: list[tuple[str, str]] = []
        in_vertex = False
        while True:
            raw = fh.readline()
            if not raw:
                raise RuntimeError("Invalid PLY: missing end_header")
            line = raw.decode("ascii", errors="ignore").strip()
            if line.startswith("format "):
                fmt = line.split()[1]
            elif line.startswith("element "):
                parts = line.split()
                in_vertex = parts[1] == "vertex"
                if in_vertex:
                    n_verts = int(parts[2])
            elif line.startswith("property ") and in_vertex:
                parts = line.split()
                if parts[1] != "list" and len(parts) >= 3:
                    props.append((parts[1], parts[2]))
            elif line == "end_header":
                break

        if n_verts <= 0:
            raise RuntimeError(f"PLY has 0 vertices: {path}")

        names = [p[1] for p in props]
        ix, iy, iz = names.index("x"), names.index("y"), names.index("z")

        if fmt == "ascii":
            pts = np.zeros((n_verts, 3), dtype=np.float32)
            for i in range(n_verts):
                row = fh.readline().decode("ascii", errors="ignore").split()
                if len(row) > max(ix, iy, iz):
                    pts[i] = (float(row[ix]), float(row[iy]), float(row[iz]))
        elif fmt == "binary_little_endian":
            type_map = {
                "char": "b", "int8": "b",
                "uchar": "B", "uint8": "B",
                "short": "h", "int16": "h",
                "ushort": "H", "uint16": "H",
                "int": "i", "int32": "i",
                "uint": "I", "uint32": "I",
                "float": "f", "float32": "f",
                "double": "d", "float64": "d",
            }
            struct_fmt = "<" + "".join(type_map.get(t, "f") for t, _ in props)
            rec_size = struct.calcsize(struct_fmt)
            raw_bytes = fh.read(rec_size * n_verts)
            # Stride-sample if huge (>250k points) so ingest stays <50ms
            step = max(1, n_verts // 100_000)
            out_list = []
            for i in range(0, n_verts, step):
                off = i * rec_size
                if off + rec_size > len(raw_bytes):
                    break
                vals = struct.unpack_from(struct_fmt, raw_bytes, off)
                out_list.append((float(vals[ix]), float(vals[iy]), float(vals[iz])))
            pts = np.array(out_list, dtype=np.float32)
        else:
            raise RuntimeError(f"Unsupported PLY format: {fmt}")

    pts_m, _unit, _up = _normalize_points_to_meters(pts)
    return pts_m


def _parse_usda_text(text: str) -> tuple[Optional[np.ndarray], dict[str, np.ndarray], list[dict[str, Any]]]:
    """Parse Apple RoomPlan / USD ASCII (.usda) semantic prims & points/extents."""
    anchors: list[dict[str, Any]] = []
    all_pts: list[tuple[float, float, float]] = []

    # Extract all 3D point tuples in `points = [(x, y, z), ...]` or `extent = [(x, y, z), ...]`
    for m in re.finditer(r"(?:points|extent)\s*=\s*\[([^\]]+)\]", text):
        chunk = m.group(1)
        for pm in re.finditer(r"\(\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*\)", chunk):
            all_pts.append((float(pm.group(1)), float(pm.group(2)), float(pm.group(3))))

    # Extract semantic RoomPlan prim definitions (Wall, Door, Window, Table, Desk, Bed, Sofa, Storage, Chair)
    sem_re = re.compile(
        r'def\s+(?:Xform|Mesh|Cube)\s+"([A-Za-z0-9_]+)"[^{]*\{([^}]{0,2500})',
        re.DOTALL,
    )
    for m in sem_re.finditer(text):
        name = m.group(1)
        body = m.group(2)
        low = name.lower()
        if not any(k in low for k in ("wall", "door", "window", "opening", "table", "desk", "bed", "sofa", "chair", "storage", "tv", "television", "speaker", "projector", "shelf")):
            continue
        pos = [0.0, 0.0, 0.0]
        size = [0.0, 0.0, 0.0]
        tm = re.search(r"xformOp:translate\s*=\s*\(\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*\)", body)
        if tm:
            pos = [round(float(tm.group(1)), 2), round(float(tm.group(2)), 2), round(float(tm.group(3)), 2)]
        sm = re.search(r"xformOp:scale\s*=\s*\(\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*,\s*([-0-9.eE+]+)\s*\)", body)
        if sm:
            size = [round(abs(float(sm.group(1))), 2), round(abs(float(sm.group(2))), 2), round(abs(float(sm.group(3))), 2)]
        kind = "wall" if "wall" in low else (
            "opening" if any(k in low for k in ("door", "window", "opening")) else "furniture"
        )
        anchors.append({"id": low[:32], "kind": kind, "pos_m": pos, "size_m": size})

    pts_arr = np.array(all_pts, dtype=np.float32) if all_pts else None
    if pts_arr is not None and pts_arr.shape[0] >= 2:
        pts_arr, _, _ = _normalize_points_to_meters(pts_arr)
    return pts_arr, {}, anchors


def _parse_usdz(path: Path) -> tuple[Optional[np.ndarray], dict[str, np.ndarray], list[dict[str, Any]]]:
    """Unpack .usdz archive and parse embedded .usda / .obj / .ply (or convert .usdc via usdcat if installed)."""
    if path.suffix.lower() == ".usda":
        return _parse_usda_text(path.read_text(encoding="utf-8", errors="ignore"))

    with zipfile.ZipFile(path, "r") as zf:
        names = zf.namelist()
        # 1. Prefer embedded .usda
        for n in names:
            if n.lower().endswith(".usda"):
                return _parse_usda_text(zf.read(n).decode("utf-8", errors="ignore"))
        # 2. Try embedded .obj or .ply
        with tempfile.TemporaryDirectory() as td:
            for n in names:
                low = n.lower()
                if low.endswith(".obj"):
                    out = Path(td) / "mesh.obj"
                    out.write_bytes(zf.read(n))
                    pts, groups = _parse_obj(out)
                    return pts, groups, []
                if low.endswith(".ply"):
                    out = Path(td) / "cloud.ply"
                    out.write_bytes(zf.read(n))
                    pts = _parse_ply(out)
                    return pts, {}, []
            # 3. Binary .usdc -> try usdcat if available, else scan semantic tokens
            for n in names:
                if n.lower().endswith(".usdc"):
                    raw = zf.read(n)
                    if shutil.which("usdcat"):
                        usdc_p = Path(td) / "scene.usdc"
                        usdc_p.write_bytes(raw)
                        proc = subprocess.run(["usdcat", str(usdc_p)], capture_output=True, text=True, timeout=10)
                        if proc.returncode == 0 and proc.stdout:
                            return _parse_usda_text(proc.stdout)
                    # Fallback: extract RoomPlan semantic names from binary strings
                    found = sorted(set(re.findall(
                        rb"(?:Wall|Door|Window|Opening|Table|Desk|Bed|Sofa|Chair|Storage|Television)[0-9_]*",
                        raw,
                    )))
                    anchors = [
                        {"id": f.decode("ascii").lower(), "kind": "wall" if f.lower().startswith(b"wall") else "furniture", "pos_m": None, "size_m": None}
                        for f in found[:24]
                    ]
                    return None, {}, anchors
    raise RuntimeError(f"No readable USD/OBJ/PLY geometry inside {path.name}")


def ingest_room(
    file_path: Path,
    *,
    wall_m: Optional[float] = None,
    room_id: str = "main_room",
    label: str = "",
    vision_dir: Path = VISION_DIR,
) -> dict[str, Any]:
    """
    Layer 1: Compile a LiDAR file (.usdz/.usda/.obj/.ply) or walkthrough video (.mov/.mp4)
    into compact ~/.entity/vision/room_map.json (~400-550 tokens).
    """
    fpath = Path(file_path).expanduser().resolve()
    if not fpath.exists():
        raise FileNotFoundError(f"Room input not found: {fpath}")

    ext = fpath.suffix.lower()
    now = time.time()
    iso = datetime.datetime.fromtimestamp(now).strftime("%Y-%m-%d %H:%M:%S")
    existing = load_room_map(vision_dir / "room_map.json") or {}

    dims: dict[str, Any] = {}
    walls: list[dict[str, Any]] = []
    anchors: list[dict[str, Any]] = []
    sheet_path: str = str(existing.get("sheet_path") or "")
    scan_dir: str = ""
    source_kind = ""
    scale_note = "metric_lidar"

    if ext == ".obj":
        source_kind = "lidar_obj"
        pts_m, groups = _parse_obj(fpath)
        dims, walls, anchors = _summarize_geometry(pts_m, groups)
    elif ext == ".ply":
        source_kind = "lidar_ply"
        pts_m = _parse_ply(fpath)
        dims, walls, anchors = _summarize_geometry(pts_m)
    elif ext in (".usdz", ".usda"):
        source_kind = "lidar_usdz"
        pts_m, groups, usd_anchors = _parse_usdz(fpath)
        if pts_m is not None and pts_m.shape[0] >= 2:
            dims, walls, g_anchors = _summarize_geometry(pts_m, groups)
            anchors = usd_anchors or g_anchors
        else:
            anchors = usd_anchors
            scale_note = "usdc_semantic_only"
    elif ext in VIDEO_EXTS:
        source_kind = "walkthrough_video"
        raw_frames = extract_frames_from_video(fpath, sample_fps=2.0, max_raw_frames=160)
        if not raw_frames:
            raise RuntimeError(f"Could not decode frames from video: {fpath}")
        selected, drop_b, drop_d = select_best_keyframes(raw_frames, max_frames=16)
        manifest = save_scan_bundle(
            selected,
            source=f"room_video:{fpath.name}",
            mode="room_ingest",
            label=label or f"room:{room_id}",
            dropped_blurry=drop_b,
            dropped_duplicate=drop_d,
            vision_dir=vision_dir,
        )
        # Copy dedicated room_sheet.jpg so later snaps don't overwrite the base room sheet
        room_sheet = vision_dir / "room_sheet.jpg"
        shutil.copy2(manifest["latest_sheet"], room_sheet)
        sheet_path = str(room_sheet)
        scan_dir = manifest["scan_dir"]
        scale_note = f"wall_ref_{wall_m:.2f}m" if wall_m else "uncalibrated_video"
        if wall_m:
            dims = {"reference_wall_m": round(float(wall_m), 2)}
        walls = [
            {"id": "north", "length_m": round(float(wall_m), 2) if wall_m else None, "role": "reference_wall" if wall_m else "unmapped"},
            {"id": "east", "length_m": None},
            {"id": "south", "length_m": None},
            {"id": "west", "length_m": None},
        ]
    else:
        raise ValueError(f"Unsupported room ingest format '{ext}'. Use .usdz, .obj, .ply, .mov, or .mp4.")

    # Preserve manually-pinned anchors (e.g., speaker_l, projector_wall) if re-ingesting
    manual_anchors = [a for a in (existing.get("anchors") or []) if a.get("pinned")]
    seen_ids = {a["id"] for a in anchors}
    for ma in manual_anchors:
        if ma["id"] not in seen_ids:
            anchors.append(ma)

    room_map: dict[str, Any] = {
        "schema": "entity.vision.room_map.v1",
        "room_id": room_id,
        "updated_at": round(now, 3),
        "iso": iso,
        "label": label,
        "source": {
            "kind": source_kind,
            "file": str(fpath),
            "scale_note": scale_note,
        },
        "dimensions_m": dims,
        "walls": walls,
        "anchors": anchors[:24],
        "cameras": {
            "mac": {"source": "mac", "settled_frame": str(vision_dir / "settled" / "mac.jpg")},
            "printer": {"source": "printer", "settled_frame": str(vision_dir / "settled" / "printer.jpg")},
        },
        "sheet_path": sheet_path,
        "scan_dir": scan_dir,
        "recent_deltas": (existing.get("recent_deltas") or [])[-10:],
    }

    _atomic_write_json(vision_dir / "room_map.json", room_map)
    return room_map


def set_room_anchor(
    anchor_id: str,
    *,
    kind: str = "furniture",
    pos_m: Optional[list[float]] = None,
    size_m: Optional[list[float]] = None,
    note: str = "",
    vision_dir: Path = VISION_DIR,
) -> dict[str, Any]:
    """Add or update a pinned semantic anchor (e.g. desk, projector_wall, speaker_l) in room_map.json."""
    rmap = load_room_map(vision_dir / "room_map.json") or {
        "schema": "entity.vision.room_map.v1",
        "room_id": "main_room",
        "updated_at": round(time.time(), 3),
        "iso": datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
        "source": {"kind": "manual"},
        "dimensions_m": {},
        "walls": [],
        "anchors": [],
        "cameras": {
            "mac": {"source": "mac", "settled_frame": str(vision_dir / "settled" / "mac.jpg")},
            "printer": {"source": "printer", "settled_frame": str(vision_dir / "settled" / "printer.jpg")},
        },
        "recent_deltas": [],
    }
    entry: dict[str, Any] = {
        "id": anchor_id.strip().lower(),
        "kind": kind,
        "pinned": True,
    }
    if pos_m is not None:
        entry["pos_m"] = [round(float(v), 2) for v in pos_m]
    if size_m is not None:
        entry["size_m"] = [round(float(v), 2) for v in size_m]
    if note:
        entry["note"] = note

    anchors = [a for a in (rmap.get("anchors") or []) if a.get("id") != entry["id"]]
    anchors.append(entry)
    rmap["anchors"] = anchors
    rmap["updated_at"] = round(time.time(), 3)
    rmap["iso"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    _atomic_write_json(vision_dir / "room_map.json", rmap)
    return rmap


# --------------------------------------------------------------------------- Layer 2: Zero-Token Delta Reflex

def _prep_small_gray(frame_bgr: np.ndarray) -> np.ndarray:
    small = cv2.resize(frame_bgr, (160, 90), interpolation=cv2.INTER_AREA)
    gray = cv2.cvtColor(small, cv2.COLOR_BGR2GRAY)
    return cv2.GaussianBlur(gray, (5, 5), 0)


def _compute_delta_metrics(
    cur_bgr: np.ndarray, base_bgr: np.ndarray, pixel_delta: int = 22
) -> tuple[float, float, Optional[tuple[int, int, int, int]]]:
    """
    Sub-millisecond pixel-diff against settled baseline.
    Returns (mad, changed_ratio, norm_bbox_0_1000).
    """
    g_cur = _prep_small_gray(cur_bgr)
    g_base = _prep_small_gray(base_bgr)
    diff = cv2.absdiff(g_cur, g_base)
    mad = float(np.mean(diff))
    mask = (diff > pixel_delta).astype(np.uint8) * 255
    changed_ratio = float(np.mean(mask > 0))

    # Find tight bounding box covering significant changed contours
    kernel = cv2.getStructuringElement(cv2.MORPH_RECT, (5, 5))
    mask = cv2.morphologyEx(mask, cv2.MORPH_CLOSE, kernel)
    mask = cv2.morphologyEx(mask, cv2.MORPH_OPEN, cv2.getStructuringElement(cv2.MORPH_RECT, (3, 3)))
    contours, _ = cv2.findContours(mask, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
    if not contours:
        return mad, changed_ratio, None

    # Merge top changed regions (>12 small-grid pixels)
    xs1, ys1, xs2, ys2 = [], [], [], []
    for cnt in contours:
        if cv2.contourArea(cnt) < 12:
            continue
        x, y, w, h = cv2.boundingRect(cnt)
        xs1.append(x)
        ys1.append(y)
        xs2.append(x + w)
        ys2.append(y + h)
    if not xs1:
        return mad, changed_ratio, None

    x1 = int(round(min(xs1) * 1000.0 / 160.0))
    y1 = int(round(min(ys1) * 1000.0 / 90.0))
    x2 = int(round(max(xs2) * 1000.0 / 160.0))
    y2 = int(round(max(ys2) * 1000.0 / 90.0))
    return mad, changed_ratio, (x1, y1, x2, y2)


def _save_delta_crop(frame_bgr: np.ndarray, norm_bbox: tuple[int, int, int, int], out_path: Path) -> Path:
    """Save a crisp padded crop of the changed region from the full-res frame."""
    h, w = frame_bgr.shape[:2]
    x1, y1, x2, y2 = norm_bbox
    pad_x = max(24, int(w * 0.05))
    pad_y = max(24, int(h * 0.05))
    px1 = max(0, int(x1 * w / 1000.0) - pad_x)
    py1 = max(0, int(y1 * h / 1000.0) - pad_y)
    px2 = min(w, int(x2 * w / 1000.0) + pad_x)
    py2 = min(h, int(y2 * h / 1000.0) + pad_y)
    crop = frame_bgr[py1:py2, px1:px2]
    if crop.size == 0:
        crop = frame_bgr
    _atomic_write_jpg(out_path, crop, quality=88)
    return out_path


def evaluate_room_delta(
    camera_id: str,
    frame_bgr: np.ndarray,
    *,
    mad_threshold: float = 5.5,
    ratio_threshold: float = 0.025,
    pixel_delta: int = 22,
    vision_dir: Path = VISION_DIR,
) -> dict[str, Any]:
    """
    One-shot sub-ms delta check for a camera ('mac' / 'printer').
    - First call initializes settled/<camera_id>.jpg.
    - When still: returns changed=False with zero disk writes and zero tokens.
    - When changed: saves crisp crop, updates settled baseline, appends room_deltas.jsonl,
      and refreshes room_map.json's recent_deltas tail.
    """
    cam = re.sub(r"[^a-zA-Z0-9_-]+", "_", camera_id.strip().lower()) or "cam"
    settled_path = vision_dir / "settled" / f"{cam}.jpg"
    now = time.time()
    iso = datetime.datetime.fromtimestamp(now).strftime("%Y-%m-%d %H:%M:%S")

    if not settled_path.exists():
        _atomic_write_jpg(settled_path, frame_bgr, quality=85)
        return {
            "camera": cam,
            "status": "initialized",
            "changed": False,
            "iso": iso,
            "settled_frame": str(settled_path),
        }

    base_bgr = cv2.imread(str(settled_path))
    if base_bgr is None:
        _atomic_write_jpg(settled_path, frame_bgr, quality=85)
        return {
            "camera": cam,
            "status": "reinitialized",
            "changed": False,
            "iso": iso,
            "settled_frame": str(settled_path),
        }

    t0 = time.perf_counter()
    mad, ratio, norm_bbox = _compute_delta_metrics(frame_bgr, base_bgr, pixel_delta=pixel_delta)
    diff_ms = (time.perf_counter() - t0) * 1000.0

    if mad < mad_threshold and ratio < ratio_threshold:
        return {
            "camera": cam,
            "status": "still",
            "changed": False,
            "mad": round(mad, 2),
            "changed_ratio": round(ratio, 4),
            "diff_ms": round(diff_ms, 2),
            "iso": iso,
        }

    # Real change detected -> save crisp crop + update settled frame + log compact delta
    ts_tag = datetime.datetime.fromtimestamp(now).strftime("%Y%m%d_%H%M%S")
    crop_path = vision_dir / "deltas" / f"delta_{ts_tag}_{cam}.jpg"
    bbox = norm_bbox or (0, 0, 1000, 1000)
    _save_delta_crop(frame_bgr, bbox, crop_path)
    _prune_old_delta_crops(vision_dir / "deltas", max_keep=200)
    _atomic_write_jpg(settled_path, frame_bgr, quality=85)

    event = {
        "ts": round(now, 3),
        "iso": iso,
        "camera": cam,
        "status": "delta",
        "changed": True,
        "mad": round(mad, 2),
        "changed_ratio": round(ratio, 4),
        "norm_bbox": list(bbox),
        "crop": str(crop_path),
        "settled_frame": str(settled_path),
        "diff_ms": round(diff_ms, 2),
    }

    deltas_log = vision_dir / "room_deltas.jsonl"
    deltas_log.parent.mkdir(parents=True, exist_ok=True)
    with deltas_log.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(event, ensure_ascii=False) + "\n")

    # Update room_map.json recent_deltas tail (keep last 10)
    rmap_path = vision_dir / "room_map.json"
    rmap = load_room_map(rmap_path)
    if rmap is not None:
        recent = list(rmap.get("recent_deltas") or [])
        recent.append(
            {
                "iso": iso,
                "camera": cam,
                "norm_bbox": list(bbox),
                "changed_ratio": round(ratio, 4),
                "crop": str(crop_path),
            }
        )
        rmap["recent_deltas"] = recent[-10:]
        _atomic_write_json(rmap_path, rmap)

    return event


def _prune_old_delta_crops(deltas_dir: Path, max_keep: int = 200) -> None:
    """Keep deltas_dir bounded on disk without touching recent crops."""
    if max_keep <= 0 or not deltas_dir.exists():
        return
    try:
        files = sorted(deltas_dir.glob("delta_*.jpg"), key=lambda p: p.stat().st_mtime)
        excess = len(files) - max_keep
        for old in files[: max(0, excess)]:
            try:
                old.unlink()
            except OSError:
                pass
    except OSError:
        pass


def is_mac_lid_closed() -> bool:
    """Return True if macOS reports the MacBook lid is closed (clamshell mode)."""
    try:
        proc = subprocess.run(
            ["/usr/sbin/ioreg", "-r", "-k", "AppleClamshellState", "-d", "4"],
            capture_output=True,
            text=True,
            timeout=2.0,
        )
        return '"AppleClamshellState" = Yes' in (proc.stdout or "")
    except Exception:
        return False


def watch_room_delta(
    camera_id: str,
    grab_frame: Callable[[], np.ndarray],
    *,
    interval_s: float = 2.0,
    settle_s: float = 4.0,
    mad_threshold: float = 5.5,
    ratio_threshold: float = 0.025,
    max_checks: int = 0,
    vision_dir: Path = VISION_DIR,
    is_paused: Optional[Callable[[], bool]] = None,
    pause_sleep_s: float = 15.0,
    max_backoff_s: float = 60.0,
    stop_event: Optional[threading.Event] = None,
) -> int:
    """
    Low-energy watch loop:
      - Samples at `interval_s` (~0.3ms CPU per diff check, 0 tokens).
      - Pauses cleanly when `is_paused()` is True (e.g. MacBook lid closed).
      - Handles transient camera errors (busy / unplugged / permission) with
        exponential backoff and rate-limited logging instead of tight crash loops.
      - Ignores transient motion (e.g. walking past); only emits a delta once the scene
        differs from `settled/<cam>.jpg` AND stays internally still for `settle_s` seconds.
    """
    cam = re.sub(r"[^a-zA-Z0-9_-]+", "_", camera_id.strip().lower()) or "cam"
    settled_path = vision_dir / "settled" / f"{cam}.jpg"
    prev_gray: Optional[np.ndarray] = None
    still_since: Optional[float] = None
    checks = 0
    consecutive_errors = 0
    last_err_msg = ""
    last_err_log_ts = 0.0
    was_paused = False

    stopper = stop_event if stop_event is not None else threading.Event()
    if stop_event is None and threading.current_thread() is threading.main_thread():
        def _handle_stop(_sig: int, _frame: Any) -> None:
            stopper.set()

        signal.signal(signal.SIGINT, _handle_stop)
        signal.signal(signal.SIGTERM, _handle_stop)

    while not stopper.is_set():
        t_loop = time.monotonic()

        if is_paused is not None:
            try:
                paused = bool(is_paused())
            except Exception:
                paused = False
            if paused:
                if not was_paused:
                    print(f"[room-delta] {cam} paused (lid closed / inactive)", flush=True)
                    was_paused = True
                prev_gray = None
                still_since = None
                checks += 1
                if max_checks and checks >= max_checks:
                    break
                stopper.wait(max(0.05, pause_sleep_s))
                continue
            if was_paused:
                print(f"[room-delta] {cam} resumed", flush=True)
                was_paused = False

        try:
            frame = grab_frame()
            if frame is None or getattr(frame, "size", 0) == 0:
                raise RuntimeError(f"Empty frame from camera '{cam}'")
        except Exception as exc:
            consecutive_errors += 1
            prev_gray = None
            still_since = None
            checks += 1
            err_msg = str(exc) or type(exc).__name__
            backoff_s = min(max_backoff_s, max(interval_s, 5.0) * (2 ** min(consecutive_errors - 1, 4)))
            if err_msg != last_err_msg or (t_loop - last_err_log_ts) >= 300.0:
                print(
                    f"[room-delta] {cam} capture unavailable ({err_msg}); backing off {backoff_s:.1f}s",
                    flush=True,
                )
                last_err_msg = err_msg
                last_err_log_ts = t_loop
            if max_checks and checks >= max_checks:
                break
            stopper.wait(max(0.05, backoff_s))
            continue

        if consecutive_errors > 0:
            print(f"[room-delta] {cam} recovered after {consecutive_errors} error(s)", flush=True)
            consecutive_errors = 0
            last_err_msg = ""

        checks += 1

        if not settled_path.exists():
            res = evaluate_room_delta(cam, frame, vision_dir=vision_dir)
            print(f"[room-delta] {cam} initialized baseline -> {res['settled_frame']}", flush=True)
            prev_gray = _prep_small_gray(frame)
            still_since = t_loop
        else:
            cur_gray = _prep_small_gray(frame)
            # Check inter-frame stability (is motion still happening right now?)
            if prev_gray is not None:
                step_mad = float(np.mean(cv2.absdiff(cur_gray, prev_gray)))
                if step_mad >= 3.5:
                    still_since = None  # still moving
                elif still_since is None:
                    still_since = t_loop
            prev_gray = cur_gray

            # Only compare against settled baseline once scene has been still for settle_s
            if still_since is not None and (t_loop - still_since) >= settle_s:
                res = evaluate_room_delta(
                    cam,
                    frame,
                    mad_threshold=mad_threshold,
                    ratio_threshold=ratio_threshold,
                    vision_dir=vision_dir,
                )
                if res.get("changed"):
                    print(
                        f"[room-delta] EMIT {cam} mad={res['mad']} ratio={res['changed_ratio']:.2%} "
                        f"bbox={res['norm_bbox']} crop={res['crop']} ({res['diff_ms']}ms)",
                        flush=True,
                    )
                    still_since = t_loop

        if max_checks and checks >= max_checks:
            break
        sleep_s = interval_s - (time.monotonic() - t_loop)
        if sleep_s > 0:
            stopper.wait(sleep_s)
    return 0
