#!/usr/bin/env python3
"""
entity_vision_measure.py — Sub-Millimeter Reference Measure Mode for Entity Vision.

Lay a small physical part flat next to a standard reference object and snap a straight-down photo:
  - Credit card (ISO/IEC 7810 ID-1): 85.60 x 53.98 mm (full 4-corner homography rectification)
  - Canadian quarter (25c coin):     23.88 mm diameter (ellipse-to-circle tilt rectification)

Outputs:
  - Perspective-rectified, metric-grid-annotated JPEG (~/.entity/vision/latest_measure.jpg)
  - Structured JSON measurements (~/.entity/vision/latest_measure.json + state.json)
"""
from __future__ import annotations

import datetime
import json
import math
import os
import time
from pathlib import Path
from typing import Any, Optional

import cv2
import numpy as np

HOME = Path.home()
VISION_DIR = HOME / ".entity" / "vision"

CARD_W_MM = 85.60
CARD_H_MM = 53.98
CARD_ASPECT = CARD_W_MM / CARD_H_MM  # 1.5857725
QUARTER_DIAM_MM = 23.88


def _order_quad_points(pts: np.ndarray) -> np.ndarray:
    """Order 4 points as [top-left, top-right, bottom-right, bottom-left]."""
    pts = pts.reshape(4, 2).astype(np.float32)
    s = pts.sum(axis=1)
    diff = np.diff(pts, axis=1).reshape(-1)
    ordered = np.zeros((4, 2), dtype=np.float32)
    ordered[0] = pts[np.argmin(s)]      # tl
    ordered[2] = pts[np.argmax(s)]      # br
    ordered[1] = pts[np.argmin(diff)]   # tr
    ordered[3] = pts[np.argmax(diff)]   # bl
    return ordered


def _detect_credit_card(frame_bgr: np.ndarray) -> Optional[np.ndarray]:
    """Detect a credit-card-shaped 4-corner quadrilateral and refine corners to subpixel."""
    h, w = frame_bgr.shape[:2]
    img_area = float(h * w)
    gray = cv2.cvtColor(frame_bgr, cv2.COLOR_BGR2GRAY)
    blur = cv2.GaussianBlur(gray, (5, 5), 0)

    # Try multiple edge/threshold strategies so both dark cards on light desk and light cards on dark desk work
    candidate_maps: list[np.ndarray] = []
    med = float(np.median(blur))
    low = int(max(10, 0.66 * med))
    high = int(min(255, 1.33 * med))
    edges = cv2.Canny(blur, low, high)
    kernel = cv2.getStructuringElement(cv2.MORPH_RECT, (5, 5))
    candidate_maps.append(cv2.morphologyEx(edges, cv2.MORPH_CLOSE, kernel, iterations=2))

    edges_hi = cv2.Canny(blur, 30, 120)
    candidate_maps.append(cv2.morphologyEx(edges_hi, cv2.MORPH_CLOSE, kernel, iterations=2))

    _, otsu = cv2.threshold(blur, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
    candidate_maps.append(cv2.morphologyEx(otsu, cv2.MORPH_CLOSE, kernel))
    candidate_maps.append(cv2.morphologyEx(255 - otsu, cv2.MORPH_CLOSE, kernel))

    best_quad: Optional[np.ndarray] = None
    best_score = -1.0

    for cmap in candidate_maps:
        contours, _ = cv2.findContours(cmap, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
        for cnt in contours:
            area = cv2.contourArea(cnt)
            if area < img_area * 0.015 or area > img_area * 0.60:
                continue
            peri = cv2.arcLength(cnt, True)
            approx = cv2.approxPolyDP(cnt, 0.02 * peri, True)
            if len(approx) != 4 or not cv2.isContourConvex(approx):
                continue

            quad = _order_quad_points(approx)
            w_top = float(np.linalg.norm(quad[1] - quad[0]))
            w_bot = float(np.linalg.norm(quad[2] - quad[3]))
            h_left = float(np.linalg.norm(quad[3] - quad[0]))
            h_right = float(np.linalg.norm(quad[2] - quad[1]))
            avg_w = 0.5 * (w_top + w_bot)
            avg_h = 0.5 * (h_left + h_right)
            if min(avg_w, avg_h) < 30:
                continue

            aspect = max(avg_w, avg_h) / max(1e-6, min(avg_w, avg_h))
            aspect_err = abs(aspect - CARD_ASPECT) / CARD_ASPECT
            if aspect_err > 0.18:
                continue

            # Check rectangularity / parallelism
            w_sym = abs(w_top - w_bot) / max(avg_w, 1e-6)
            h_sym = abs(h_left - h_right) / max(avg_h, 1e-6)
            if max(w_sym, h_sym) > 0.20:
                continue

            # Score prefers closer aspect ratio + clean rectangular area
            score = (1.0 - aspect_err * 3.0) * (1.0 - 0.5 * (w_sym + h_sym)) * math.sqrt(area / img_area)
            if score > best_score:
                best_score = score
                best_quad = quad

    if best_quad is None:
        return None

    # Subpixel corner refinement on grayscale
    criteria = (cv2.TERM_CRITERIA_EPS + cv2.TERM_CRITERIA_MAX_ITER, 40, 0.01)
    refined = cv2.cornerSubPix(gray, best_quad.copy().reshape(-1, 1, 2), (7, 7), (-1, -1), criteria)
    return refined.reshape(4, 2)


def _rectify_with_card(
    frame_bgr: np.ndarray, quad: np.ndarray, target_px_per_mm: Optional[float] = None
) -> tuple[np.ndarray, np.ndarray, float, np.ndarray]:
    """Warp full image using the 4 credit-card corners into a flat metric plane."""
    w_top = float(np.linalg.norm(quad[1] - quad[0]))
    w_bot = float(np.linalg.norm(quad[2] - quad[3]))
    h_left = float(np.linalg.norm(quad[3] - quad[0]))
    h_right = float(np.linalg.norm(quad[2] - quad[1]))
    avg_w = 0.5 * (w_top + w_bot)
    avg_h = 0.5 * (h_left + h_right)

    # Orient card landscape in output (85.60 wide x 53.98 tall)
    if avg_h > avg_w:
        # Rotate corner order 90 deg so edge 0->1 is the long edge
        quad = np.array([quad[3], quad[0], quad[1], quad[2]], dtype=np.float32)
        native_px_per_mm = avg_h / CARD_W_MM
    else:
        native_px_per_mm = avg_w / CARD_W_MM

    px_per_mm = target_px_per_mm or max(8.0, min(20.0, round(native_px_per_mm, 2)))
    dst_card = np.array(
        [
            [0.0, 0.0],
            [CARD_W_MM * px_per_mm, 0.0],
            [CARD_W_MM * px_per_mm, CARD_H_MM * px_per_mm],
            [0.0, CARD_H_MM * px_per_mm],
        ],
        dtype=np.float32,
    )
    H = cv2.getPerspectiveTransform(quad, dst_card)

    # Transform original image corners to compute full bounding canvas (clamped to sane size)
    h, w = frame_bgr.shape[:2]
    img_corners = np.array([[[0, 0]], [[w, 0]], [[w, h]], [[0, h]]], dtype=np.float32)
    warped_corners = cv2.perspectiveTransform(img_corners, H).reshape(-1, 2)
    min_x, min_y = warped_corners.min(axis=0)
    max_x, max_y = warped_corners.max(axis=0)

    out_w = int(math.ceil(max_x - min_x))
    out_h = int(math.ceil(max_y - min_y))
    # Cap output canvas to 2600px max edge while keeping exact px_per_mm adjusted
    max_dim = max(out_w, out_h)
    if max_dim > 2600:
        scale_down = 2600.0 / max_dim
        px_per_mm *= scale_down
        S = np.array([[scale_down, 0, 0], [0, scale_down, 0], [0, 0, 1]], dtype=np.float64)
        H = S @ H
        warped_corners = cv2.perspectiveTransform(img_corners, H).reshape(-1, 2)
        min_x, min_y = warped_corners.min(axis=0)
        max_x, max_y = warped_corners.max(axis=0)
        out_w = int(math.ceil(max_x - min_x))
        out_h = int(math.ceil(max_y - min_y))

    T = np.array([[1.0, 0.0, -min_x], [0.0, 1.0, -min_y], [0.0, 0.0, 1.0]], dtype=np.float64)
    H_shift = T @ H
    out_size = (max(1, out_w), max(1, out_h))
    rectified = cv2.warpPerspective(
        frame_bgr, H_shift, out_size, flags=cv2.INTER_CUBIC, borderValue=(18, 20, 24)
    )
    valid_mask = cv2.warpPerspective(
        np.full((h, w), 255, dtype=np.uint8), H_shift, out_size, flags=cv2.INTER_NEAREST, borderValue=0
    )
    ref_poly = cv2.perspectiveTransform(quad.reshape(-1, 1, 2), H_shift).reshape(-1, 2)
    return rectified, valid_mask, px_per_mm, ref_poly


def _detect_quarter(frame_bgr: np.ndarray) -> Optional[tuple[tuple[float, float], tuple[float, float], float]]:
    """Detect a Canadian quarter (23.88 mm circular coin) via contour ellipse + HoughCircles."""
    h, w = frame_bgr.shape[:2]
    gray = cv2.cvtColor(frame_bgr, cv2.COLOR_BGR2GRAY)
    blur = cv2.GaussianBlur(gray, (5, 5), 1.2)

    min_r = max(14, int(min(h, w) * 0.025))
    max_r = int(min(h, w) * 0.22)

    # 1. Try contour-based ellipse fit for accurate tilt measurement
    edges = cv2.Canny(blur, 40, 130)
    kernel = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (3, 3))
    closed = cv2.morphologyEx(edges, cv2.MORPH_CLOSE, kernel, iterations=2)
    contours, _ = cv2.findContours(closed, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_NONE)

    best_ell: Optional[tuple[tuple[float, float], tuple[float, float], float]] = None
    best_score = -1.0

    for cnt in contours:
        if len(cnt) < 25:
            continue
        area = cv2.contourArea(cnt)
        if area < math.pi * (min_r ** 2) or area > math.pi * (max_r ** 2):
            continue
        peri = cv2.arcLength(cnt, True)
        if peri <= 0:
            continue
        circularity = 4.0 * math.pi * area / (peri * peri)
        if circularity < 0.78:
            continue
        ell = cv2.fitEllipse(cnt)
        (cx, cy), (d1, d2), angle = ell
        major = max(d1, d2)
        minor = min(d1, d2)
        if minor <= 0 or (major / minor) > 1.25:
            continue
        ell_area = math.pi * 0.25 * d1 * d2
        fit_ratio = min(area, ell_area) / max(area, ell_area, 1e-6)
        if fit_ratio < 0.90:
            continue
        score = circularity * fit_ratio
        if score > best_score:
            best_score = score
            best_ell = ((float(cx), float(cy)), (float(d1), float(d2)), float(angle))

    if best_ell is not None:
        return best_ell

    # 2. Fallback to HoughCircles
    circles = cv2.HoughCircles(
        blur,
        cv2.HOUGH_GRADIENT,
        dp=1.2,
        minDist=min_r * 2,
        param1=100,
        param2=38,
        minRadius=min_r,
        maxRadius=max_r,
    )
    if circles is not None and len(circles[0]) > 0:
        cx, cy, r = circles[0][0]
        return ((float(cx), float(cy)), (float(2 * r), float(2 * r)), 0.0)
    return None


def _rectify_with_quarter(
    frame_bgr: np.ndarray,
    ellipse: tuple[tuple[float, float], tuple[float, float], float],
) -> tuple[np.ndarray, np.ndarray, float, tuple[float, float, float]]:
    """Rectify mild camera tilt so an elliptical coin becomes a true circle of 23.88 mm."""
    (cx, cy), (d1, d2), angle_deg = ellipse
    major = max(d1, d2)
    minor = min(d1, d2)
    ratio = major / max(minor, 1e-6)
    h, w = frame_bgr.shape[:2]

    # If tilt is noticeable (>1.5%), stretch along the minor axis to restore circularity
    if ratio > 1.015:
        # In OpenCV fitEllipse, d1 is along angle_deg, d2 is perpendicular
        theta = math.radians(angle_deg if d1 < d2 else angle_deg + 90.0)
        c, s = math.cos(theta), math.sin(theta)
        R = np.array([[c, s], [-s, c]], dtype=np.float64)
        S = np.array([[ratio, 0.0], [0.0, 1.0]], dtype=np.float64)
        A = R.T @ S @ R
        center = np.array([cx, cy], dtype=np.float64)
        t = center - A @ center
        M = np.hstack([A, t.reshape(2, 1)])
        rectified = cv2.warpAffine(
            frame_bgr, M, (w, h), flags=cv2.INTER_CUBIC, borderValue=(18, 20, 24)
        )
        valid_mask = cv2.warpAffine(
            np.full((h, w), 255, dtype=np.uint8), M, (w, h), flags=cv2.INTER_NEAREST, borderValue=0
        )
    else:
        rectified = frame_bgr.copy()
        valid_mask = np.full((h, w), 255, dtype=np.uint8)

    px_per_mm = major / QUARTER_DIAM_MM
    return rectified, valid_mask, px_per_mm, (cx, cy, major * 0.5)


def _segment_parts(
    rectified_bgr: np.ndarray,
    valid_mask: np.ndarray,
    px_per_mm: float,
    ref_mask: np.ndarray,
    max_parts: int = 6,
) -> list[dict[str, Any]]:
    """Segment physical parts outside the reference mask and compute millimeter dimensions."""
    h, w = rectified_bgr.shape[:2]
    gray = cv2.cvtColor(rectified_bgr, cv2.COLOR_BGR2GRAY)
    blur = cv2.GaussianBlur(gray, (5, 5), 0)

    # Erode valid_mask slightly so warp border interpolation artifacts are excluded
    margin = max(6, int(round(2.0 * px_per_mm)))
    erode_k = cv2.getStructuringElement(cv2.MORPH_RECT, (margin * 2 + 1, margin * 2 + 1))
    inner_valid = cv2.erode(valid_mask, erode_k)

    # Estimate desk background luminance from valid non-reference pixels
    bg_region = (inner_valid > 0) & (ref_mask == 0)
    bg_pixels = blur[bg_region]
    bg_luma = float(np.median(bg_pixels)) if bg_pixels.size > 0 else float(np.median(blur))

    # Deviation from background luminance (only inside valid region)
    diff_bg = cv2.absdiff(blur, np.full_like(blur, int(round(bg_luma))))
    diff_bg[~bg_region] = 0
    valid_diffs = diff_bg[bg_region]
    # Use Otsu on valid diffs, floored at 22 to reject subtle lighting gradients
    otsu_val, _ = cv2.threshold(valid_diffs, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
    thresh = max(22.0, float(otsu_val))
    _, mask = cv2.threshold(diff_bg, thresh, 255, cv2.THRESH_BINARY)

    kernel = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (3, 3))
    mask = cv2.morphologyEx(mask, cv2.MORPH_CLOSE, kernel, iterations=1)
    mask = cv2.morphologyEx(mask, cv2.MORPH_OPEN, kernel, iterations=1)
    mask[~bg_region] = 0

    contours, hierarchy = cv2.findContours(mask, cv2.RETR_CCOMP, cv2.CHAIN_APPROX_SIMPLE)
    if not contours or hierarchy is None:
        return []

    min_area_px = max(25.0, (2.5 * px_per_mm) ** 2)  # ignore < ~6.25 mm^2 specks
    max_area_px = 0.55 * float(h * w)

    parts: list[dict[str, Any]] = []
    hier = hierarchy[0]
    for i, cnt in enumerate(contours):
        # Only top-level external contours (parent == -1)
        if hier[i][3] != -1:
            continue
        area_px = cv2.contourArea(cnt)
        if area_px < min_area_px or area_px > max_area_px:
            continue

        rect = cv2.minAreaRect(cnt)
        (rcx, rcy), (rw, rh), rangle = rect
        major_px = max(rw, rh)
        minor_px = min(rw, rh)
        bx, by, bw, bh = cv2.boundingRect(cnt)
        peri_px = cv2.arcLength(cnt, True)

        # Check inner holes / slots (child contours)
        holes: list[dict[str, Any]] = []
        child_idx = hier[i][2]
        while child_idx != -1:
            h_area = cv2.contourArea(contours[child_idx])
            if h_area >= max(10.0, (1.0 * px_per_mm) ** 2):
                h_rect = cv2.minAreaRect(contours[child_idx])
                (_, _), (hw, hh), _ = h_rect
                holes.append(
                    {
                        "length_mm": round(max(hw, hh) / px_per_mm, 2),
                        "width_mm": round(min(hw, hh) / px_per_mm, 2),
                        "area_mm2": round(h_area / (px_per_mm ** 2), 2),
                    }
                )
            child_idx = hier[child_idx][0]

        box_pts = cv2.boxPoints(rect)
        parts.append(
            {
                "area_px": area_px,
                "box_pts": box_pts,
                "length_mm": round(major_px / px_per_mm, 2),
                "width_mm": round(minor_px / px_per_mm, 2),
                "bbox_mm": {
                    "x": round(bx / px_per_mm, 2),
                    "y": round(by / px_per_mm, 2),
                    "w": round(bw / px_per_mm, 2),
                    "h": round(bh / px_per_mm, 2),
                },
                "centroid_mm": {
                    "x": round(rcx / px_per_mm, 2),
                    "y": round(rcy / px_per_mm, 2),
                },
                "area_mm2": round(area_px / (px_per_mm ** 2), 2),
                "perimeter_mm": round(peri_px / px_per_mm, 2),
                "angle_deg": round(float(rangle), 1),
                "holes": holes,
            }
        )

    parts.sort(key=lambda p: p["area_px"], reverse=True)
    return parts[:max_parts]


def _draw_metric_overlay(
    rectified_bgr: np.ndarray,
    px_per_mm: float,
    ref_kind: str,
    ref_poly: Optional[np.ndarray],
    ref_circle: Optional[tuple[float, float, float]],
    parts: list[dict[str, Any]],
) -> np.ndarray:
    """Draw 10mm metric grid, 50mm scale bar, reference outline, and part mm callouts."""
    vis = rectified_bgr.copy()
    h, w = vis.shape[:2]

    # Subtle 10 mm grid overlay
    step_10mm = 10.0 * px_per_mm
    if step_10mm >= 20.0:
        grid_layer = vis.copy()
        x = 0.0
        while x < w:
            cv2.line(grid_layer, (int(round(x)), 0), (int(round(x)), h), (90, 100, 115), 1)
            x += step_10mm
        y = 0.0
        while y < h:
            cv2.line(grid_layer, (0, int(round(y))), (w, int(round(y))), (90, 100, 115), 1)
            y += step_10mm
        cv2.addWeighted(grid_layer, 0.28, vis, 0.72, 0, vis)

    # Reference outline in cyan
    if ref_poly is not None:
        pts = ref_poly.astype(np.int32).reshape((-1, 1, 2))
        cv2.polylines(vis, [pts], True, (240, 210, 40), 2, cv2.LINE_AA)
        lx, ly = int(ref_poly[0][0]), max(22, int(ref_poly[0][1]) - 8)
        cv2.putText(
            vis,
            f"REF: CREDIT CARD ({CARD_W_MM:.2f} x {CARD_H_MM:.2f} mm)",
            (lx, ly),
            cv2.FONT_HERSHEY_SIMPLEX,
            0.55,
            (240, 210, 40),
            2,
            cv2.LINE_AA,
        )
    elif ref_circle is not None:
        cx, cy, r = ref_circle
        cv2.circle(vis, (int(round(cx)), int(round(cy))), int(round(r)), (240, 210, 40), 2, cv2.LINE_AA)
        cv2.putText(
            vis,
            f"REF: CA QUARTER ({QUARTER_DIAM_MM:.2f} mm)",
            (max(8, int(cx - r)), max(22, int(cy - r - 8))),
            cv2.FONT_HERSHEY_SIMPLEX,
            0.55,
            (240, 210, 40),
            2,
            cv2.LINE_AA,
        )

    # Part bounding boxes & dimension labels in bright green/amber
    for idx, part in enumerate(parts, start=1):
        box = part["box_pts"].astype(np.int32).reshape((-1, 1, 2))
        cv2.polylines(vis, [box], True, (80, 255, 140), 2, cv2.LINE_AA)
        cx = int(round(part["centroid_mm"]["x"] * px_per_mm))
        cy = int(round(part["centroid_mm"]["y"] * px_per_mm))
        label = f"P{idx}: {part['length_mm']:.1f} x {part['width_mm']:.1f} mm"
        if part["holes"]:
            h0 = part["holes"][0]
            label += f" (hole {h0['length_mm']:.1f}x{h0['width_mm']:.1f})"
        (tw, th), _ = cv2.getTextSize(label, cv2.FONT_HERSHEY_SIMPLEX, 0.52, 2)
        tx = max(6, min(w - tw - 10, cx - tw // 2))
        ty = max(th + 10, min(h - 10, cy - 8))
        cv2.rectangle(vis, (tx - 4, ty - th - 4), (tx + tw + 4, ty + 4), (12, 14, 18), -1)
        cv2.putText(vis, label, (tx, ty), cv2.FONT_HERSHEY_SIMPLEX, 0.52, (95, 255, 155), 2, cv2.LINE_AA)

    # 50 mm scale bar bottom-left
    bar_mm = 50.0 if (50.0 * px_per_mm) < (w * 0.45) else 20.0
    bar_px = int(round(bar_mm * px_per_mm))
    bx0, by0 = 18, h - 22
    cv2.rectangle(vis, (bx0 - 8, by0 - 28), (bx0 + max(bar_px, 180) + 12, by0 + 12), (12, 14, 18), -1)
    cv2.line(vis, (bx0, by0), (bx0 + bar_px, by0), (245, 248, 255), 3)
    cv2.line(vis, (bx0, by0 - 6), (bx0, by0 + 4), (245, 248, 255), 2)
    cv2.line(vis, (bx0 + bar_px, by0 - 6), (bx0 + bar_px, by0 + 4), (245, 248, 255), 2)
    cv2.putText(
        vis,
        f"{bar_mm:.0f} mm  ({px_per_mm:.2f} px/mm, grid=10mm)",
        (bx0, by0 - 10),
        cv2.FONT_HERSHEY_SIMPLEX,
        0.48,
        (235, 240, 248),
        1,
        cv2.LINE_AA,
    )
    return vis


def measure_image(
    frame_bgr: np.ndarray,
    *,
    ref_mode: str = "auto",
    label: str = "",
    source: str = "measure",
    vision_dir: Path = VISION_DIR,
) -> dict[str, Any]:
    """
    Detect reference (credit card or Canadian quarter), rectify perspective, measure parts in mm,
    and save annotated image + JSON to ~/.entity/vision/.
    """
    ref_mode = ref_mode.lower().strip()
    if ref_mode not in ("auto", "card", "quarter"):
        raise ValueError(f"Unsupported reference mode: {ref_mode!r} (use auto|card|quarter)")

    rectified: Optional[np.ndarray] = None
    valid_mask: Optional[np.ndarray] = None
    px_per_mm: float = 0.0
    ref_kind: str = ""
    ref_poly: Optional[np.ndarray] = None
    ref_circle: Optional[tuple[float, float, float]] = None
    ref_dims_mm: dict[str, float] = {}

    if ref_mode in ("auto", "card"):
        quad = _detect_credit_card(frame_bgr)
        if quad is not None:
            rectified, valid_mask, px_per_mm, ref_poly = _rectify_with_card(frame_bgr, quad)
            ref_kind = "credit_card"
            ref_dims_mm = {"width_mm": CARD_W_MM, "height_mm": CARD_H_MM}

    if rectified is None and ref_mode in ("auto", "quarter"):
        ell = _detect_quarter(frame_bgr)
        if ell is not None:
            rectified, valid_mask, px_per_mm, ref_circle = _rectify_with_quarter(frame_bgr, ell)
            ref_kind = "canadian_quarter"
            ref_dims_mm = {"diameter_mm": QUARTER_DIAM_MM}

    if rectified is None or valid_mask is None or px_per_mm <= 0:
        raise RuntimeError(
            f"Could not detect reference ({ref_mode}). Lay a credit card (85.60x53.98mm) or "
            "Canadian quarter (23.88mm) flat on a contrasting surface with all edges visible."
        )

    # Build reference mask to exclude it from part segmentation
    rh, rw = rectified.shape[:2]
    ref_mask = np.zeros((rh, rw), dtype=np.uint8)
    pad_px = max(4, int(round(1.5 * px_per_mm)))
    if ref_poly is not None:
        cv2.fillConvexPoly(ref_mask, ref_poly.astype(np.int32), 255)
        ref_mask = cv2.dilate(ref_mask, np.ones((pad_px * 2 + 1, pad_px * 2 + 1), np.uint8))
    elif ref_circle is not None:
        cx, cy, r = ref_circle
        cv2.circle(ref_mask, (int(round(cx)), int(round(cy))), int(round(r + pad_px)), 255, -1)

    parts_raw = _segment_parts(rectified, valid_mask, px_per_mm, ref_mask)
    annotated = _draw_metric_overlay(rectified, px_per_mm, ref_kind, ref_poly, ref_circle, parts_raw)

    # Save bundle atomically
    vision_dir.mkdir(parents=True, exist_ok=True)
    now = time.time()
    dt = datetime.datetime.fromtimestamp(now)
    scan_id = f"measure_{dt.strftime('%Y%m%d_%H%M%S')}"
    scan_dir = vision_dir / scan_id
    suffix = 1
    while scan_dir.exists():
        scan_id = f"measure_{dt.strftime('%Y%m%d_%H%M%S')}_{suffix}"
        scan_dir = vision_dir / scan_id
        suffix += 1
    scan_dir.mkdir(parents=True, exist_ok=True)

    raw_path = scan_dir / "raw.jpg"
    rect_path = scan_dir / "rectified.jpg"
    ann_path = scan_dir / "annotated.jpg"
    cv2.imwrite(str(raw_path), frame_bgr, [int(cv2.IMWRITE_JPEG_QUALITY), 92])
    cv2.imwrite(str(rect_path), rectified, [int(cv2.IMWRITE_JPEG_QUALITY), 92])
    cv2.imwrite(str(ann_path), annotated, [int(cv2.IMWRITE_JPEG_QUALITY), 90])

    latest_measure_jpg = vision_dir / "latest_measure.jpg"
    latest_sheet_jpg = vision_dir / "latest_sheet.jpg"
    latest_jpg = vision_dir / "latest.jpg"
    for dst in (latest_measure_jpg, latest_sheet_jpg, latest_jpg):
        tmp = dst.with_suffix(".tmp.jpg")
        cv2.imwrite(str(tmp), annotated, [int(cv2.IMWRITE_JPEG_QUALITY), 90])
        os.replace(tmp, dst)

    clean_parts = [
        {
            "id": f"P{idx}",
            "length_mm": p["length_mm"],
            "width_mm": p["width_mm"],
            "area_mm2": p["area_mm2"],
            "perimeter_mm": p["perimeter_mm"],
            "angle_deg": p["angle_deg"],
            "bbox_mm": p["bbox_mm"],
            "centroid_mm": p["centroid_mm"],
            "holes": p["holes"],
        }
        for idx, p in enumerate(parts_raw, start=1)
    ]

    iso = dt.strftime("%Y-%m-%d %H:%M:%S")
    result: dict[str, Any] = {
        "schema": "entity.vision.measure.v1",
        "scan_id": scan_id,
        "updated_at": round(now, 3),
        "iso": iso,
        "mode": "measure",
        "source": source,
        "label": label,
        "scan_dir": str(scan_dir),
        "latest_sheet": str(latest_sheet_jpg),
        "latest_frame": str(latest_jpg),
        "latest_measure": str(latest_measure_jpg),
        "annotated_image": str(ann_path),
        "rectified_image": str(rect_path),
        "raw_image": str(raw_path),
        "reference": {
            "kind": ref_kind,
            **ref_dims_mm,
            "px_per_mm": round(px_per_mm, 4),
            "mm_per_px": round(1.0 / px_per_mm, 4),
            "perspective_rectified": True,
        },
        "frame_count": 1,
        "grid": "1x1",
        "parts_detected": len(clean_parts),
        "parts": clean_parts,
    }

    for jpath in (scan_dir / "measure.json", vision_dir / "latest_measure.json", vision_dir / "state.json"):
        tmp = jpath.with_suffix(".tmp.json")
        tmp.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        os.replace(tmp, jpath)

    return result
