#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = [
#   "mlx-vlm>=0.1.20",
#   "opencv-python-headless>=4.10",
#   "pillow>=10.4",
#   "numpy>=1.26",
#   "torch>=2.4",
#   "torchvision>=0.19",
#   "timm>=1.0",
#   "open-clip-torch>=2.26",
#   "lpips>=0.1.4",
# ]
# ///
"""
vision_rd_bench.py — Semantic Rate-Distortion Vision Benchmark Harness (v1)

Evaluates local Apple Silicon MLX VLM encoders on the Generative Reconstruction Oracle:
    Frame x -> Local Encoder E(x) -> Compressed Representation z (R tokens)
            -> Deterministic Prompt Compiler Phi(z)
            -> Local Image Generator G(Phi(z)) -> Reconstructed Frame x_hat
            -> Composite Distortion D(x, x_hat) [DINOv2, CLIP, LPIPS, Lighting]

Zero external APIs ($0). Supports:
  - Existing images / directories (defaults to ~/.entity/vision/latest.jpg)
  - Live webcam sequence capture (--capture-n N --capture-interval S)
  - Pluggable local decoders:
      * mflux  : FLUX.1-schnell 4-bit MLX via `mflux-generate` CLI (recommended)
      * cmd    : arbitrary local shell command template
      * none   : encoder-only dry run (rate, latency, schema validity, RSS)

Examples:
  # Fast encoder-only benchmark on current webcam snapshot
  uv run scripts/vision_rd_bench.py --decoder none

  # Full Generative Reconstruction Oracle with local FLUX.1-schnell (4-bit MLX)
  uv run scripts/vision_rd_bench.py \
      --capture-n 6 --capture-interval 3.0 \
      --models mlx-community/Qwen2.5-VL-3B-Instruct-4bit mlx-community/SmolVLM2-256M-Video-Instruct-mlx \
      --schemas prose srd_sg1 \
      --decoder mflux --mflux-steps 2 --mflux-size 512
"""
from __future__ import annotations

import argparse
import datetime
import json
import math
import os
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import time
import zlib
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Optional

import cv2
import numpy as np
from PIL import Image, ImageDraw

HOME = Path.home()
DEFAULT_IMAGE = HOME / ".entity" / "vision" / "latest.jpg"
DEFAULT_OUT = HOME / ".entity" / "vision" / "rd_bench"

# ---------------------------------------------------------------------------
# Prompt Schemas (Rate-Distortion Representations)
# ---------------------------------------------------------------------------

SCHEMA_PROMPTS: dict[str, tuple[str, int]] = {
    "prose": (
        "Describe this exact still image in concise factual prose detailed enough for an "
        "artist to recreate the exact layout, lighting, objects, and whether any person is present. "
        "Never invent people or motion.",
        160,
    ),
    "json_v0": (
        "Output a structured JSON visual specification with keys camera, lighting, objects "
        "(each with normalized 0-1000 bbox [x1,y1,x2,y2], color, material, state), and people "
        "('None' if empty). Never invent people.",
        260,
    ),
    "srd_sg1": (
        "Encode this still image in ultra-compact SRD-SG1 scene grammar (NO markdown, NO prose, "
        "NO extra commentary). Use exact 00-99 normalized coordinates x1,y1,x2,y2:\n"
        "CAM pitch:<deg> fov:<narrow|med|wide> dark:<0.00-1.00>\n"
        "LIT <zone:L|R|C|T|B|BL|BR>:<intensity-color>@<xx,yy> ...\n"
        "O1 <class> <x1,y1,x2,y2> <color-material> <state-or-shape>\n"
        "O2 ...\n"
        "P NONE   (or P1 <x1,y1,x2,y2> <pose> <clothing> ONLY if a person is clearly visible)\n"
        "List every visible major object/surface/fixture accurately. Never repeat placeholder boxes.",
        110,
    ),
}

DELTA_SRD_PROMPT = (
    "Previous scene state (SRD-SG1):\n{baseline}\n\n"
    "Compare the new image to the previous state. Emit ONLY SRD-SG1 delta lines:\n"
    "  +O<id> <class> <x1,y1,x2,y2> <color-mat> <state>  (added)\n"
    "  -O<id>                                            (removed)\n"
    "  ~O<id> <field:val>                                (moved/changed)\n"
    "  LIT <changed lighting>                            (if lighting changed)\n"
    "  +P1 / -P1 / ~P1                                   (person change)\n"
    "If nothing meaningfully changed, output exactly: NO_CHANGE"
)


# ---------------------------------------------------------------------------
# Deterministic Prompt Compiler Phi(z) -> Generative Decoder Prompt
# ---------------------------------------------------------------------------

ZONE_MAP = {
    "L": "left side",
    "R": "right side",
    "C": "center",
    "T": "top",
    "B": "bottom",
    "TL": "top-left",
    "TR": "top-right",
    "BL": "bottom-left",
    "BR": "bottom-right",
}


def _pos_phrase(x1: int, y1: int, x2: int, y2: int) -> str:
    cx, cy = (x1 + x2) / 2.0, (y1 + y2) / 2.0
    w, h = max(1, x2 - x1), max(1, y2 - y1)
    hpos = "far left" if cx < 25 else "left-center" if cx < 45 else "center" if cx < 58 else "right-center" if cx < 78 else "far right"
    vpos = "top" if cy < 28 else "upper-middle" if cy < 45 else "middle" if cy < 62 else "lower" if cy < 80 else "bottom"
    size = "large" if (w * h) > 1800 else "medium" if (w * h) > 500 else "small"
    return f"{size}, positioned at {vpos} {hpos} (box {x1}..{x2}% x {y1}..{y2}%)"


def compile_srd_to_prompt(srd_text: str) -> tuple[str, dict[str, Any]]:
    """Deterministically compile compact SRD-SG1 lines into a rich image-gen prompt.
    Also returns schema diagnostics (valid_lines, unique_boxes, parsed_objects).
    """
    cam_desc = "natural webcam photograph"
    lit_parts: list[str] = []
    obj_parts: list[str] = []
    people_desc = "No people are visible in the frame."
    boxes: list[tuple[int, int, int, int]] = []
    valid_lines = 0

    for raw in srd_text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or line.startswith("```"):
            continue
        if line.startswith("CAM "):
            valid_lines += 1
            pitch_m = re.search(r"pitch:([+-]?\d+)", line)
            fov_m = re.search(r"fov:(\w+)", line)
            dark_m = re.search(r"dark:([0-9.]+)", line)
            pitch = int(pitch_m.group(1)) if pitch_m else 0
            pitch_str = "low-angle upward-tilted" if pitch >= 10 else "high-angle downward" if pitch <= -10 else "eye-level"
            fov_str = f"{fov_m.group(1)}-angle" if fov_m else "medium-angle"
            dark_val = float(dark_m.group(1)) if dark_m else 0.5
            exp_str = "very dimly lit, low-exposure" if dark_val < 0.25 else "dimly lit" if dark_val < 0.45 else "moderately lit" if dark_val < 0.7 else "brightly lit"
            cam_desc = f"A candid {exp_str} {pitch_str} {fov_str} indoor webcam photograph"
        elif line.startswith("LIT "):
            valid_lines += 1
            for tok in line[4:].split():
                if ":" in tok:
                    zone, rest = tok.split(":", 1)
                    zname = ZONE_MAP.get(zone.upper(), zone)
                    desc = rest.split("@")[0].replace("-", " ")
                    lit_parts.append(f"{desc} lighting on the {zname}")
        elif re.match(r"^[+~]?O\d+\s+", line):
            m = re.match(r"^[+~]?O\d+\s+(\S+)\s+(\d{1,3}),(\d{1,3}),(\d{1,3}),(\d{1,3})\s*(.*)$", line)
            if m:
                valid_lines += 1
                cls_name = m.group(1).replace("_", " ").replace("-", " ")
                x1, y1, x2, y2 = (min(99, max(0, int(m.group(i)))) for i in range(2, 6))
                boxes.append((x1, y1, x2, y2))
                attrs = m.group(6).replace("-", " ").strip()
                obj_parts.append(f"a {attrs} {cls_name} ({_pos_phrase(x1, y1, x2, y2)})".replace("  ", " "))
        elif line.startswith("P ") or line.startswith("+P"):
            valid_lines += 1
            if "NONE" in line.upper():
                people_desc = "The room is completely empty with no people present."
            else:
                people_desc = f"Person visible: {line[2:].strip()}."

    if valid_lines == 0:
        # Fallback if model ignored schema
        return srd_text.strip(), {"valid_lines": 0, "num_objects": 0, "unique_boxes": 0, "box_collapse": False}

    parts = [cam_desc + "."]
    if lit_parts:
        parts.append("Lighting: " + "; ".join(lit_parts) + ".")
    if obj_parts:
        parts.append("Visible elements: " + "; ".join(obj_parts) + ".")
    parts.append(people_desc)
    parts.append("Photorealistic raw laptop webcam capture, natural sensor grain, no artistic stylization.")

    unique_boxes = len(set(boxes))
    box_collapse = len(boxes) >= 2 and unique_boxes < len(boxes)
    return " ".join(parts), {
        "valid_lines": valid_lines,
        "num_objects": len(boxes),
        "unique_boxes": unique_boxes,
        "box_collapse": box_collapse,
    }


def compile_representation(schema: str, text: str) -> tuple[str, dict[str, Any]]:
    if schema == "srd_sg1":
        return compile_srd_to_prompt(text)
    if schema == "json_v0":
        # Strip fences/whitespace and pass compact factual prompt
        cleaned = re.sub(r"```json|```", "", text).strip()
        return f"Photorealistic raw indoor webcam photograph matching this exact JSON spec: {cleaned}", {
            "valid_lines": 1 if "{" in cleaned else 0,
            "num_objects": cleaned.count("bbox"),
            "unique_boxes": -1,
            "box_collapse": False,
        }
    return f"Photorealistic raw indoor webcam photograph: {text.strip()}", {
        "valid_lines": 1,
        "num_objects": -1,
        "unique_boxes": -1,
        "box_collapse": False,
    }


# ---------------------------------------------------------------------------
# Local MLX VLM Encoder Wrapper
# ---------------------------------------------------------------------------

class LocalMlxEncoder:
    def __init__(self, model_id: str, max_edge: int = 512) -> None:
        self.model_id = model_id
        self.max_edge = max_edge
        self._model: Any = None
        self._processor: Any = None
        self._config: Any = None

    def load(self) -> float:
        if self._model is not None:
            return 0.0
        t0 = time.monotonic()
        from mlx_vlm import load as mlx_load
        from mlx_vlm.utils import load_config
        from transformers import AutoImageProcessor

        self._config = load_config(self.model_id)
        self._model, self._processor = mlx_load(self.model_id)
        if hasattr(self._processor, "image_processor"):
            try:
                self._processor.image_processor = AutoImageProcessor.from_pretrained(
                    self.model_id, use_fast=False
                )
            except Exception:
                pass
        return (time.monotonic() - t0) * 1000.0

    def count_tokens(self, text: str) -> int:
        tok = getattr(self._processor, "tokenizer", None)
        if tok is not None:
            try:
                return len(tok.encode(text, add_special_tokens=False))
            except Exception:
                pass
        return max(1, int(round(len(text) / 3.8)))

    def encode(self, image_path: Path, prompt: str, max_tokens: int) -> tuple[str, float, int]:
        self.load()
        from mlx_vlm import generate
        from mlx_vlm.prompt_utils import apply_chat_template

        img = Image.open(image_path).convert("RGB")
        img.thumbnail((self.max_edge, self.max_edge), Image.Resampling.LANCZOS)

        formatted = apply_chat_template(self._processor, self._config, prompt, num_images=1)
        t0 = time.monotonic()
        with tempfile.NamedTemporaryFile(suffix=".jpg", delete=True) as tmp:
            img.save(tmp.name, format="JPEG", quality=88)
            out = generate(
                self._model,
                self._processor,
                formatted,
                [tmp.name],
                max_tokens=max_tokens,
                temp=0.0,
                verbose=False,
            )
        latency_ms = (time.monotonic() - t0) * 1000.0
        text = out.text if hasattr(out, "text") else str(out)
        text = text.strip()
        n_tokens = getattr(out, "generation_tokens", None) or self.count_tokens(text)
        return text, latency_ms, int(n_tokens)


# ---------------------------------------------------------------------------
# Local Generative Reconstruction Oracle (Decoders)
# ---------------------------------------------------------------------------

def reconstruct_image(
    decoder: str,
    prompt: str,
    out_path: Path,
    seed: int = 42,
    mflux_steps: int = 2,
    mflux_size: int = 512,
    mflux_model: str = "schnell",
    decoder_cmd: Optional[str] = None,
) -> tuple[Optional[Path], float]:
    """Generate x_hat locally ($0 API). Returns (path_or_None, latency_ms)."""
    if decoder == "none":
        return None, 0.0

    t0 = time.monotonic()
    out_path.parent.mkdir(parents=True, exist_ok=True)

    if decoder == "mflux":
        exe = shutil.which("mflux-generate")
        if not exe:
            raise RuntimeError(
                "mflux-generate not found. Install locally with: uv tool install mflux"
            )
        cmd = [
            exe,
            "--model", mflux_model,
            "--quantize", "4",
            "--steps", str(mflux_steps),
            "--seed", str(seed),
            "--width", str(mflux_size),
            "--height", str(mflux_size),
            "--prompt", prompt,
            "--output", str(out_path),
        ]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        return out_path, (time.monotonic() - t0) * 1000.0

    if decoder == "cmd":
        if not decoder_cmd:
            raise RuntimeError("--decoder-cmd is required when --decoder cmd")
        rendered = decoder_cmd.format(prompt=prompt, output=str(out_path), seed=seed)
        subprocess.run(rendered, shell=True, check=True)
        return out_path, (time.monotonic() - t0) * 1000.0

    raise ValueError(f"Unknown decoder: {decoder}")


# ---------------------------------------------------------------------------
# Distortion Metrics: DINOv2 + CLIP + LPIPS + Spatial Lighting Fidelity
# ---------------------------------------------------------------------------

class DistortionScorer:
    """Lazy-loaded local perceptual & semantic distortion evaluator."""

    def __init__(self, device: Optional[str] = None) -> None:
        import torch

        if device:
            self.device = device
        elif torch.backends.mps.is_available():
            self.device = "mps"
        else:
            self.device = "cpu"
        self._dino = None
        self._dino_tf = None
        self._clip = None
        self._clip_tf = None
        self._lpips = None

    def _load_models(self) -> None:
        if self._dino is not None:
            return
        import lpips
        import open_clip
        import timm
        from timm.data import resolve_data_config
        from timm.data.transforms_factory import create_transform

        self._dino = timm.create_model("vit_small_patch14_dinov2.lvd142m", pretrained=True, num_classes=0)
        self._dino.eval().to(self.device)
        cfg = resolve_data_config(self._dino.pretrained_cfg)
        self._dino_tf = create_transform(**cfg, is_training=False)

        self._clip, _, self._clip_tf = open_clip.create_model_and_transforms(
            "ViT-B-32", pretrained="laion2b_s34b_b79k", device=self.device
        )
        self._clip.eval()

        # LPIPS 0.1.4 bundles a legacy pre-1.6 pickle checkpoint; allow weights_only=False for its init
        import torch
        _orig_load = torch.load
        try:
            torch.load = lambda *a, **kw: _orig_load(*a, **{**kw, "weights_only": False})
            self._lpips = lpips.LPIPS(net="alex").eval().to("cpu")
        finally:
            torch.load = _orig_load

    @staticmethod
    def lighting_similarity(img_a: Image.Image, img_b: Image.Image) -> float:
        """Spatial 4x4 grid Lab luminance + chromaticity similarity in [0, 1]."""
        a = cv2.cvtColor(np.array(img_a.resize((128, 128))), cv2.COLOR_RGB2LAB).astype(np.float32)
        b = cv2.cvtColor(np.array(img_b.resize((128, 128))), cv2.COLOR_RGB2LAB).astype(np.float32)
        # Pool into 4x4 spatial cells (32x32 each)
        a_grid = a.reshape(4, 32, 4, 32, 3).mean(axis=(1, 3))
        b_grid = b.reshape(4, 32, 4, 32, 3).mean(axis=(1, 3))
        # Normalized L1 distance in Lab space (max ~100 for L, ~128 for a/b)
        diff = np.abs(a_grid - b_grid)
        norm_err = (diff[..., 0].mean() / 100.0) * 0.6 + (diff[..., 1:].mean() / 128.0) * 0.4
        return float(max(0.0, 1.0 - norm_err))

    def score(self, orig_path: Path, recon_path: Path) -> dict[str, float]:
        import torch
        import torchvision.transforms.functional as TF

        self._load_models()
        img_x = Image.open(orig_path).convert("RGB")
        img_xh = Image.open(recon_path).convert("RGB")

        with torch.no_grad():
            # DINOv2 cosine similarity
            dx = self._dino_tf(img_x).unsqueeze(0).to(self.device)
            dxh = self._dino_tf(img_xh).unsqueeze(0).to(self.device)
            fx = self._dino(dx)
            fxh = self._dino(dxh)
            dino_sim = float(torch.nn.functional.cosine_similarity(fx, fxh).item())

            # CLIP cosine similarity
            cx = self._clip_tf(img_x).unsqueeze(0).to(self.device)
            cxh = self._clip_tf(img_xh).unsqueeze(0).to(self.device)
            ex = self._clip.encode_image(cx)
            exh = self._clip.encode_image(cxh)
            clip_sim = float(torch.nn.functional.cosine_similarity(ex, exh).item())

            # LPIPS (256x256, [-1, 1])
            tx = TF.to_tensor(img_x.resize((256, 256))).unsqueeze(0) * 2.0 - 1.0
            txh = TF.to_tensor(img_xh.resize((256, 256))).unsqueeze(0) * 2.0 - 1.0
            lpips_val = float(self._lpips(tx, txh).item())

        lum_sim = self.lighting_similarity(img_x, img_xh)

        # Composite distortion D in [0, 1] (lower = better fidelity)
        d_dino = max(0.0, 1.0 - dino_sim)
        d_clip = max(0.0, 1.0 - clip_sim)
        d_lpips = min(1.0, max(0.0, lpips_val))
        d_lum = max(0.0, 1.0 - lum_sim)
        composite_d = 0.40 * d_dino + 0.25 * d_clip + 0.20 * d_lpips + 0.15 * d_lum

        return {
            "dino_sim": round(dino_sim, 4),
            "clip_sim": round(clip_sim, 4),
            "lpips": round(lpips_val, 4),
            "lighting_sim": round(lum_sim, 4),
            "composite_D": round(composite_d, 4),
        }


# ---------------------------------------------------------------------------
# Visual Contact Sheet & Webcam Capture Helpers
# ---------------------------------------------------------------------------

def save_contact_sheet(orig_path: Path, recon_path: Path, out_path: Path, label: str) -> None:
    sz = (384, 384)
    a = Image.open(orig_path).convert("RGB").resize(sz, Image.Resampling.LANCZOS)
    b = Image.open(recon_path).convert("RGB").resize(sz, Image.Resampling.LANCZOS)
    diff_arr = np.abs(np.array(a, dtype=np.int16) - np.array(b, dtype=np.int16)).astype(np.uint8)
    diff_img = Image.fromarray(np.clip(diff_arr * 2, 0, 255).astype(np.uint8))

    sheet = Image.new("RGB", (sz[0] * 3, sz[1] + 36), (18, 18, 22))
    sheet.paste(a, (0, 36))
    sheet.paste(b, (sz[0], 36))
    sheet.paste(diff_img, (sz[0] * 2, 36))
    draw = ImageDraw.Draw(sheet)
    draw.text((10, 10), f"ORIG | RECON | 2x DIFF  —  {label}", fill=(235, 235, 240))
    out_path.parent.mkdir(parents=True, exist_ok=True)
    sheet.save(out_path)


def capture_webcam_frames(out_dir: Path, n: int, interval_s: float, source: str = "0") -> list[Path]:
    out_dir.mkdir(parents=True, exist_ok=True)
    src: Any = int(source) if source.isdigit() else source
    cap = cv2.VideoCapture(src)
    if not cap.isOpened():
        raise RuntimeError(f"Failed to open camera source {source!r}")
    cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
    cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 360)
    for _ in range(3):
        cap.read()
        time.sleep(0.1)

    paths: list[Path] = []
    try:
        for idx in range(n):
            ok, frame = cap.read()
            if not ok or frame is None:
                break
            p = out_dir / f"frame_{idx:03d}.jpg"
            cv2.imwrite(str(p), frame, [int(cv2.IMWRITE_JPEG_QUALITY), 90])
            paths.append(p)
            if idx + 1 < n:
                time.sleep(interval_s)
    finally:
        cap.release()
    return paths


# ---------------------------------------------------------------------------
# Main Benchmark Runner
# ---------------------------------------------------------------------------

@dataclass
class EvalRow:
    frame: str
    model: str
    schema: str
    tokens: int
    zlib_bits: int
    encode_ms: float
    tok_per_s: float
    decode_ms: float
    rss_mb: float
    valid_lines: int
    num_objects: int
    box_collapse: bool
    dino_sim: Optional[float]
    clip_sim: Optional[float]
    lpips: Optional[float]
    lighting_sim: Optional[float]
    composite_D: Optional[float]
    raw_text: str
    compiled_prompt: str


def rss_mb() -> float:
    return round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / (1024 * 1024), 1)


def write_markdown_report(rows: list[EvalRow], out_path: Path) -> None:
    lines = [
        "# Semantic Rate-Distortion Vision Benchmark Report",
        f"_Generated: {datetime.datetime.now().strftime('%Y-%m-%d %H:%M:%S')}_",
        "",
        "| Model | Schema | Avg Tok | Zlib Bits | Enc ms | Tok/s | DINOv2 ↑ | CLIP ↑ | LPIPS ↓ | Light ↑ | **Composite D ↓** | Box Collapse |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    # Group by (model, schema)
    groups: dict[tuple[str, str], list[EvalRow]] = {}
    for r in rows:
        groups.setdefault((r.model, r.schema), []).append(r)

    def _avg(vals: list[Optional[float]]) -> str:
        xs = [v for v in vals if v is not None]
        return f"{sum(xs)/len(xs):.3f}" if xs else "—"

    for (model, schema), grp in groups.items():
        short_model = model.split("/")[-1]
        avg_tok = sum(r.tokens for r in grp) / len(grp)
        avg_bits = sum(r.zlib_bits for r in grp) / len(grp)
        avg_ms = sum(r.encode_ms for r in grp) / len(grp)
        avg_tps = sum(r.tok_per_s for r in grp) / len(grp)
        collapses = sum(1 for r in grp if r.box_collapse)
        lines.append(
            f"| `{short_model}` | `{schema}` | {avg_tok:.1f} | {avg_bits:.0f} | {avg_ms:.0f} | {avg_tps:.1f} | "
            f"{_avg([r.dino_sim for r in grp])} | {_avg([r.clip_sim for r in grp])} | "
            f"{_avg([r.lpips for r in grp])} | {_avg([r.lighting_sim for r in grp])} | "
            f"**{_avg([r.composite_D for r in grp])}** | {collapses}/{len(grp)} |"
        )

    lines.append("")
    lines.append("## Sample Outputs")
    for r in rows[:6]:
        lines.append(f"### `{r.model.split('/')[-1]}` · `{r.schema}` · `{r.frame}` ({r.tokens} tok, {r.encode_ms:.0f} ms)")
        lines.append("```text")
        lines.append(r.raw_text)
        lines.append("```")
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    ap = argparse.ArgumentParser(description="Semantic Rate-Distortion Vision Benchmark (v1)")
    ap.add_argument("--images", nargs="*", help="Image file(s) or directory (default: ~/.entity/vision/latest.jpg)")
    ap.add_argument("--capture-n", type=int, default=0, help="Capture N live webcam frames before benchmarking")
    ap.add_argument("--capture-interval", type=float, default=2.0, help="Seconds between webcam captures")
    ap.add_argument("--source", default="0", help="OpenCV camera index or video path")
    ap.add_argument(
        "--models",
        nargs="+",
        default=["mlx-community/Qwen2.5-VL-3B-Instruct-4bit"],
        help="HuggingFace MLX VLM model IDs to compare",
    )
    ap.add_argument(
        "--schemas",
        nargs="+",
        default=["prose", "json_v0", "srd_sg1"],
        choices=list(SCHEMA_PROMPTS.keys()),
        help="Representation schemas to evaluate",
    )
    ap.add_argument("--max-edge", type=int, default=512, help="Max image edge fed to VLM encoder")
    ap.add_argument("--decoder", default="none", choices=["none", "mflux", "cmd"], help="Local image generator oracle")
    ap.add_argument("--mflux-model", default="schnell", help="mflux model name (default: schnell)")
    ap.add_argument("--mflux-steps", type=int, default=2, help="mflux diffusion steps (default: 2)")
    ap.add_argument("--mflux-size", type=int, default=512, help="mflux output square resolution")
    ap.add_argument("--decoder-cmd", default=None, help="Shell template for --decoder cmd ({prompt}, {output}, {seed})")
    ap.add_argument("--seed", type=int, default=42, help="Fixed generator seed")
    ap.add_argument("--out", default=str(DEFAULT_OUT), help="Output directory for results, report, contact sheets")
    args = ap.parse_args()

    out_dir = Path(args.out).expanduser()
    out_dir.mkdir(parents=True, exist_ok=True)

    # Collect frames
    frame_paths: list[Path] = []
    if args.capture_n > 0:
        print(f"[rd-bench] capturing {args.capture_n} live frames from source={args.source} ...", flush=True)
        frame_paths.extend(capture_webcam_frames(out_dir / "frames", args.capture_n, args.capture_interval, args.source))
    elif args.images:
        for item in args.images:
            p = Path(item).expanduser()
            if p.is_dir():
                frame_paths.extend(sorted(x for x in p.iterdir() if x.suffix.lower() in {".jpg", ".jpeg", ".png", ".webp"}))
            elif p.is_file():
                frame_paths.append(p)
    elif DEFAULT_IMAGE.is_file():
        frame_paths.append(DEFAULT_IMAGE)
    else:
        print(f"[rd-bench] no input images found (checked {DEFAULT_IMAGE}). Pass --images or --capture-n.", file=sys.stderr)
        return 1

    scorer = DistortionScorer() if args.decoder != "none" else None
    rows: list[EvalRow] = []
    results_jsonl = out_dir / "results.jsonl"

    for model_id in args.models:
        enc = LocalMlxEncoder(model_id=model_id, max_edge=args.max_edge)
        print(f"[rd-bench] loading {model_id} ...", flush=True)
        load_ms = enc.load()
        print(f"[rd-bench] loaded in {load_ms:.0f} ms (rss={rss_mb()} MB)", flush=True)

        for img_path in frame_paths:
            for schema in args.schemas:
                prompt, max_tok = SCHEMA_PROMPTS[schema]
                raw_text, enc_ms, n_tok = enc.encode(img_path, prompt=prompt, max_tokens=max_tok)
                compiled_prompt, diag = compile_representation(schema, raw_text)
                zlib_bits = len(zlib.compress(raw_text.encode("utf-8"), level=9)) * 8
                tps = round(n_tok / max(0.001, enc_ms / 1000.0), 1)

                recon_name = f"{img_path.stem}__{model_id.split('/')[-1]}__{schema}.png"
                recon_path, dec_ms = reconstruct_image(
                    decoder=args.decoder,
                    prompt=compiled_prompt,
                    out_path=out_dir / "recons" / recon_name,
                    seed=args.seed,
                    mflux_steps=args.mflux_steps,
                    mflux_size=args.mflux_size,
                    mflux_model=args.mflux_model,
                    decoder_cmd=args.decoder_cmd,
                )

                scores: dict[str, Optional[float]] = {
                    "dino_sim": None, "clip_sim": None, "lpips": None,
                    "lighting_sim": None, "composite_D": None,
                }
                if recon_path is not None and scorer is not None:
                    scores = scorer.score(img_path, recon_path)
                    save_contact_sheet(
                        img_path,
                        recon_path,
                        out_dir / "contact_sheets" / recon_name,
                        label=f"{model_id.split('/')[-1]} | {schema} | {n_tok} tok | D={scores['composite_D']}",
                    )

                row = EvalRow(
                    frame=img_path.name,
                    model=model_id,
                    schema=schema,
                    tokens=n_tok,
                    zlib_bits=zlib_bits,
                    encode_ms=round(enc_ms, 1),
                    tok_per_s=tps,
                    decode_ms=round(dec_ms, 1),
                    rss_mb=rss_mb(),
                    valid_lines=int(diag["valid_lines"]),
                    num_objects=int(diag["num_objects"]),
                    box_collapse=bool(diag["box_collapse"]),
                    dino_sim=scores["dino_sim"],
                    clip_sim=scores["clip_sim"],
                    lpips=scores["lpips"],
                    lighting_sim=scores["lighting_sim"],
                    composite_D=scores["composite_D"],
                    raw_text=raw_text,
                    compiled_prompt=compiled_prompt,
                )
                rows.append(row)
                with results_jsonl.open("a", encoding="utf-8") as fh:
                    fh.write(json.dumps(asdict(row), ensure_ascii=False) + "\n")
                print(
                    f"[rd-bench] {img_path.name} | {model_id.split('/')[-1]} | {schema:7s} | "
                    f"tok={n_tok:3d} ({zlib_bits:4d}b) | enc={enc_ms:5.0f}ms ({tps:4.1f} tok/s) | "
                    f"D={scores['composite_D']} | collapse={diag['box_collapse']}",
                    flush=True,
                )

    report_path = out_dir / "report.md"
    write_markdown_report(rows, report_path)
    print(f"[rd-bench] wrote {report_path} and {results_jsonl}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
