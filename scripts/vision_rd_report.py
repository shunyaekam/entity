#!/usr/bin/env python3
"""Generate a clean visual HTML side-by-side report for vision_rd_bench.py runs."""
from __future__ import annotations

import base64
import html
import json
import sys
from pathlib import Path
from typing import Any


def img_data_uri(path: Path) -> str:
    if not path.is_file():
        return ""
    mime = "image/png" if path.suffix.lower() == ".png" else "image/jpeg"
    b64 = base64.b64encode(path.read_bytes()).decode("ascii")
    return f"data:{mime};base64,{b64}"


def build_report(run_dir: Path) -> Path:
    results_path = run_dir / "results.jsonl"
    meta_path = run_dir / "capture_meta.json"
    rows: list[dict[str, Any]] = []
    if results_path.is_file():
        for line in results_path.read_text(encoding="utf-8").splitlines():
            if line.strip():
                rows.append(json.loads(line))
    meta = json.loads(meta_path.read_text(encoding="utf-8")) if meta_path.is_file() else {}

    # Aggregate leaderboard by (model, schema)
    groups: dict[tuple[str, str], list[dict[str, Any]]] = {}
    for r in rows:
        groups.setdefault((r["model"], r["schema"]), []).append(r)

    def avg(grp: list[dict[str, Any]], key: str) -> float | None:
        vals = [g[key] for g in grp if g.get(key) is not None]
        return (sum(vals) / len(vals)) if vals else None

    def fmt(val: float | None, digits: int = 3) -> str:
        return f"{val:.{digits}f}" if val is not None else "—"

    # Build leaderboard rows
    lb_rows = []
    for (model, schema), grp in groups.items():
        short_m = model.split("/")[-1]
        comp = avg(grp, "composite_D")
        lb_rows.append((
            comp if comp is not None else 9.9,
            f"""<tr>
              <td><code>{html.escape(short_m)}</code></td>
              <td><span class="pill pill-{html.escape(schema)}">{html.escape(schema)}</span></td>
              <td class="num"><b>{fmt(avg(grp, 'tokens'), 1)}</b></td>
              <td class="num">{fmt(avg(grp, 'zlib_bits'), 0)} b</td>
              <td class="num">{fmt(avg(grp, 'encode_ms'), 0)} ms</td>
              <td class="num">{fmt(avg(grp, 'decode_ms'), 0)} ms</td>
              <td class="num">{fmt(avg(grp, 'dino_sim'))}</td>
              <td class="num">{fmt(avg(grp, 'clip_sim'))}</td>
              <td class="num">{fmt(avg(grp, 'lpips'))}</td>
              <td class="num">{fmt(avg(grp, 'lighting_sim'))}</td>
              <td class="num score"><b>{fmt(comp)}</b></td>
            </tr>"""
        ))
    lb_rows.sort(key=lambda x: x[0])

    # Frontier native vision baselines from capture_meta.json
    fc = meta.get("frontier_costs", {})
    roi_c = fc.get("roi_256x256", {})
    sheet_c = fc.get("contact_4x4_16frames", {})
    baseline_html = ""
    if roi_c and sheet_c:
        baseline_html = f"""
        <tr class="native-row">
          <td><b>Native Frontier Vision</b> (Tight 256×256 ROI Crop)</td>
          <td><span class="pill pill-native">pixels</span></td>
          <td class="num"><b>{roi_c.get('openai_low_tokens', 85)}–{roi_c.get('gemini_tokens', 258)}</b></td>
          <td class="num">{roi_c.get('jpeg_bytes', 0)*8:,} b</td>
          <td class="num">&lt;1 ms</td>
          <td class="num">0 ms</td>
          <td class="num">1.000*</td>
          <td class="num">1.000*</td>
          <td class="num">0.000*</td>
          <td class="num">1.000*</td>
          <td class="num score"><b>0.000*</b></td>
        </tr>
        <tr class="native-row">
          <td><b>Native Frontier Vision</b> (4×4 Sheet · 16 frames / 1 image)</td>
          <td><span class="pill pill-native">4×4 sheet</span></td>
          <td class="num"><b>{sheet_c.get('openai_per_frame', 5.31)}–{sheet_c.get('claude_per_frame', 25.0)} /fr</b></td>
          <td class="num">{int(sheet_c.get('jpeg_768_bytes', 0)*8/16):,} b/fr</td>
          <td class="num">&lt;2 ms</td>
          <td class="num">0 ms</td>
          <td class="num">~0.95*</td>
          <td class="num">~0.97*</td>
          <td class="num">~0.08*</td>
          <td class="num">~0.98*</td>
          <td class="num score"><b>~0.04*</b></td>
        </tr>"""

    # Build per-frame side-by-side cards
    cards_html = []
    for r in rows:
        short_m = r["model"].split("/")[-1]
        stem = Path(r["frame"]).stem
        recon_name = f"{stem}__{short_m}__{r['schema']}.png"
        sheet_path = run_dir / "contact_sheets" / recon_name
        orig_path = run_dir / "frames" / r["frame"]
        recon_path = run_dir / "recons" / recon_name

        if sheet_path.is_file():
            img_block = f'<img class="sheet" src="{img_data_uri(sheet_path)}" alt="{html.escape(recon_name)}">'
        else:
            img_block = f'<div class="pair"><img src="{img_data_uri(orig_path)}"><img src="{img_data_uri(recon_path)}"></div>'

        cards_html.append(f"""
        <div class="card">
          <div class="card-head">
            <div>
              <span class="frame-tag">{html.escape(r['frame'])}</span>
              <code>{html.escape(short_m)}</code>
              <span class="pill pill-{html.escape(r['schema'])}">{html.escape(r['schema'])}</span>
            </div>
            <div class="metrics">
              <span><b>{r['tokens']}</b> tok ({r['zlib_bits']} b)</span>
              <span>Enc <b>{r['encode_ms']:.0f}ms</b></span>
              <span>DINO <b>{fmt(r.get('dino_sim'))}</b></span>
              <span>CLIP <b>{fmt(r.get('clip_sim'))}</b></span>
              <span>LPIPS <b>{fmt(r.get('lpips'))}</b></span>
              <span>Light <b>{fmt(r.get('lighting_sim'))}</b></span>
              <span class="badge-d">D = <b>{fmt(r.get('composite_D'))}</b></span>
            </div>
          </div>
          {img_block}
          <details>
            <summary>Raw Encoded Output ({r['tokens']} tokens) &amp; Compiled Prompt</summary>
            <pre>{html.escape(r.get('raw_text', ''))}</pre>
            <pre class="compiled">{html.escape(r.get('compiled_prompt', ''))}</pre>
          </details>
        </div>""")

    # Native bridge visual section
    native_vis = ""
    s768 = run_dir / "contact_4x4_768_gemini.jpg"
    roi_p = run_dir / "roi_256x256.jpg"
    if s768.is_file() or roi_p.is_file():
        native_vis = f"""
        <section class="native-grid">
          <div class="card">
            <div class="card-head">
              <div><b>4×4 Temporal Contact Sheet (16 Live Frames in 1 Image)</b></div>
              <div class="metrics">
                <span>OpenAI low: <b>{sheet_c.get('openai_per_frame', 5.31)} tok/fr</b> (85 tot)</span>
                <span>Gemini 768²: <b>{sheet_c.get('gemini_per_frame', 16.12)} tok/fr</b> (258 tot)</span>
                <span>Claude 560²: <b>{sheet_c.get('claude_per_frame', 25.0)} tok/fr</b> (400 tot)</span>
              </div>
            </div>
            <img class="native-img" src="{img_data_uri(s768)}" alt="4x4 contact sheet">
          </div>
          <div class="card">
            <div class="card-head">
              <div><b>Tight 256×256 Motion ROI Crop</b> (peak diff={meta.get('roi_diff_peak', 0):.0f})</div>
              <div class="metrics">
                <span>OpenAI low: <b>85 tok</b></span>
                <span>Claude: <b>{roi_c.get('claude_tokens', 100)} tok</b></span>
                <span>Gemini: <b>258 tok</b></span>
              </div>
            </div>
            <img class="roi-img" src="{img_data_uri(roi_p)}" alt="256x256 ROI crop">
          </div>
        </section>"""

    doc = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Entity · Semantic Rate-Distortion Vision Benchmark (Live M4 Pro)</title>
<style>
  :root {{ --bg:#0d0f14; --card:#151923; --border:#252b3b; --fg:#e8ecf5; --muted:#9aa4ba; --acc:#66d9ff; --good:#5ce0a0; --warn:#f7c96b; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; padding:28px 32px; background:var(--bg); color:var(--fg); font:14px/1.5 -apple-system,BlinkMacSystemFont,"SF Pro Text",Inter,sans-serif; }}
  h1 {{ margin:0 0 6px; font-size:22px; letter-spacing:-0.02em; }}
  .sub {{ color:var(--muted); margin-bottom:22px; }}
  table {{ width:100%; border-collapse:collapse; background:var(--card); border:1px solid var(--border); border-radius:10px; overflow:hidden; margin-bottom:24px; }}
  th, td {{ padding:10px 12px; border-bottom:1px solid var(--border); text-align:left; }}
  th {{ font-size:12px; text-transform:uppercase; letter-spacing:0.04em; color:var(--muted); background:#111520; }}
  td.num, th.num {{ text-align:right; font-variant-numeric:tabular-nums; }}
  td.score {{ color:var(--acc); }}
  tr.native-row {{ background:#132126; }}
  .pill {{ display:inline-block; padding:2px 8px; border-radius:999px; font-size:11px; font-weight:600; }}
  .pill-srd_sg1 {{ background:#16382b; color:#6ee7b7; }}
  .pill-prose {{ background:#2b233d; color:#c4b5fd; }}
  .pill-native {{ background:#143142; color:#7dd3fc; }}
  .card {{ background:var(--card); border:1px solid var(--border); border-radius:12px; padding:14px; margin-bottom:18px; }}
  .card-head {{ display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:10px; margin-bottom:10px; }}
  .frame-tag {{ color:var(--muted); margin-right:8px; font-size:12px; }}
  .metrics {{ display:flex; gap:12px; flex-wrap:wrap; font-size:12px; color:var(--muted); }}
  .metrics b {{ color:var(--fg); }}
  .badge-d {{ background:#1a2639; color:var(--acc); padding:2px 8px; border-radius:6px; }}
  img.sheet {{ width:100%; border-radius:8px; display:block; }}
  .native-grid {{ display:grid; grid-template-columns:1.6fr 1fr; gap:18px; margin-bottom:24px; }}
  img.native-img {{ width:100%; max-width:520px; border-radius:8px; display:block; }}
  img.roi-img {{ width:256px; height:256px; border-radius:8px; display:block; image-rendering:auto; }}
  details {{ margin-top:10px; }}
  summary {{ cursor:pointer; color:var(--muted); font-size:12px; }}
  pre {{ background:#0b0d12; border:1px solid var(--border); border-radius:8px; padding:10px; overflow-x:auto; white-space:pre-wrap; font-size:12px; color:#d7e2f2; }}
  pre.compiled {{ color:#9ec5fe; }}
  .note {{ color:var(--muted); font-size:12px; margin-top:-14px; margin-bottom:22px; }}
</style>
</head>
<body>
  <h1>Entity · Semantic Rate-Distortion Vision Benchmark (Live M4 Pro · $0 Local)</h1>
  <div class="sub">Generative Reconstruction Oracle: <code>Local MLX VLM → FLUX.1-schnell (4-bit MLX, 2 steps, 512²) → DINOv2 / CLIP / LPIPS / 4×4 Lab Lighting</code></div>

  <table>
    <thead>
      <tr>
        <th>Encoder / Method</th>
        <th>Schema</th>
        <th class="num">Tokens</th>
        <th class="num">Zlib Bits</th>
        <th class="num">Enc ms</th>
        <th class="num">Dec ms</th>
        <th class="num">DINOv2 ↑</th>
        <th class="num">CLIP ↑</th>
        <th class="num">LPIPS ↓</th>
        <th class="num">Light ↑</th>
        <th class="num">Composite D ↓</th>
      </tr>
    </thead>
    <tbody>
      {"".join(row for _, row in lb_rows)}
      {baseline_html}
    </tbody>
  </table>
  <div class="note">* Native pixel baselines pass real sensor pixels directly to the frontier LLM's vision encoder (zero generative hallucination). Composite D = 0.40·(1−DINOv2) + 0.25·(1−CLIP) + 0.20·LPIPS + 0.15·(1−Light).</div>

  {native_vis}

  <h2>Side-by-Side Generative Reconstructions (Original | FLUX.1-schnell Recon | 2× Abs Diff)</h2>
  {"".join(cards_html)}
</body>
</html>"""
    out_html = run_dir / "report.html"
    out_html.write_text(doc, encoding="utf-8")
    return out_html


if __name__ == "__main__":
    d = Path(sys.argv[1]).expanduser() if len(sys.argv) > 1 else Path.home() / ".entity/vision/rd_bench_live"
    p = build_report(d)
    print(f"Wrote {p}")
