#!/usr/bin/env python3
"""Optional local Apple Silicon MLX LoRA Dream trainer.
Exports accepted draft-edit pairs from ~/.entity/dreams/edits.jsonl into MLX chat SFT format
and runs a lightweight LoRA adapter update so a local System 1 model matches your real voice.

Usage:
  python3 scripts/dream_lora_mlx.py --model mlx-community/Qwen2.5-3B-Instruct-4bit --iters 60
"""
import argparse, json, pathlib, subprocess, sys

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", default=str(pathlib.Path.home() / ".entity"))
    ap.add_argument("--model", default="mlx-community/Qwen2.5-3B-Instruct-4bit")
    ap.add_argument("--iters", type=int, default=60)
    ap.add_argument("--export-only", action="store_true")
    args = ap.parse_args()

    root = pathlib.Path(args.data)
    edits_path = root / "dreams/edits.jsonl"
    if not edits_path.is_file():
        print("No draft edits yet at", edits_path)
        return 0

    rows = []
    for line in edits_path.read_text().splitlines():
        if not line.strip():
            continue
        try:
            rec = json.loads(line)
        except Exception:
            continue
        orig, edited = rec.get("original", "").strip(), rec.get("edited", "").strip()
        if edited and edited != orig:
            rows.append({
                "messages": [
                    {"role": "system", "content": "Rewrite or draft messages in the user's natural personal voice."},
                    {"role": "user", "content": f"Original draft:\n{orig}\n\nRewrite this in my style."},
                    {"role": "assistant", "content": edited},
                ]
            })

    if not rows:
        print("No changed draft edits to train on.")
        return 0

    out_dir = root / "dreams/lora_data"
    out_dir.mkdir(parents=True, exist_ok=True)
    train_file = out_dir / "train.jsonl"
    valid_file = out_dir / "valid.jsonl"
    train_file.write_text("\n".join(json.dumps(r) for r in rows) + "\n")
    valid_file.write_text(json.dumps(rows[-1]) + "\n")
    print(f"Exported {len(rows)} personal voice examples -> {train_file}")
    if args.export_only:
        return 0

    adapter_dir = root / "dreams/adapter"
    cmd = [
        sys.executable, "-m", "mlx_lm.lora",
        "--model", args.model,
        "--train",
        "--data", str(out_dir),
        "--iters", str(args.iters),
        "--adapter-path", str(adapter_dir),
    ]
    print("Running:", " ".join(cmd))
    return subprocess.call(cmd)

if __name__ == "__main__":
    raise SystemExit(main())
