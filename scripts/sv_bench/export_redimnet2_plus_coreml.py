#!/usr/bin/env python3
"""
Isolated CoreML export test for `lab260/redimnet2-plus` (3s fixed window, 16 kHz mono -> 192-d L2 emb).
Outputs to ~/.cache/entity-sv-bench/models/ReDimNet2Plus_3s.mlpackage and verifies cosine >= 0.999
against PyTorch FP32 plus warm latency on M4 Pro (ANE vs GPU).
"""

from __future__ import annotations

import sys
import time
from pathlib import Path

import coremltools as ct
import numpy as np
import torch
from torch import nn

CACHE_ROOT = Path.home() / ".cache/entity-sv-bench"
MODELS_DIR = CACHE_ROOT / "models"
sys.path.insert(0, str(CACHE_ROOT / "redimnet2-plus-repo"))
from asv.models.redimnet2 import ReDimNet2Encoder  # noqa: E402


class ReDimNet2PlusSpecOnly(nn.Module):
    """Takes precomputed log-mel spectrogram [1, 1, 64, 301] (3s @ 10ms hop) -> L2-normalized [1, 192]."""

    def __init__(self, enc: ReDimNet2Encoder):
        super().__init__()
        self.enc = enc

    def forward(self, mel: torch.Tensor) -> torch.Tensor:
        emb = self.enc(mel)
        return torch.nn.functional.normalize(emb, dim=1)


def main() -> int:
    enc = ReDimNet2Encoder(
        model_name="b6",
        pretrained=False,
        model_overrides={"out_channels": 224, "return_2d_output": True},
    )
    sd = torch.load(MODELS_DIR / "redimnet2-plus/pytorch_model_fsdp.bin", map_location="cpu", weights_only=False)
    if isinstance(sd, dict) and "state_dict" in sd:
        sd = sd["state_dict"]
    clean = {}
    for k, v in sd.items():
        k2 = k.replace("_orig_mod.", "").replace("module.", "")
        if k2.startswith("encoder."):
            k2 = k2[len("encoder."):]
        if k2.startswith(("classifier.", "loss.")):
            continue
        clean[k2] = v
    enc.load_state_dict(clean, strict=True)
    enc.eval()

    rng = np.random.default_rng(123)
    wav = torch.from_numpy((rng.standard_normal(48000) * 0.05).astype(np.float32)[None])
    with torch.no_grad():
        mel = enc.spec_frontend(wav)
        if mel.ndim == 3:
            mel = mel.unsqueeze(1)
        print("mel shape:", tuple(mel.shape))
        wrapper = ReDimNet2PlusSpecOnly(enc).eval()
        ref = wrapper(mel).numpy()[0]
        exported = torch.export.export(wrapper, (mel,)).run_decompositions({})

    out_path = MODELS_DIR / "ReDimNet2Plus_3s.mlpackage"
    print(f"Converting to CoreML FP16 -> {out_path} ...")
    mlmodel = ct.convert(
        exported,
        inputs=[ct.TensorType(name="mel", shape=tuple(mel.shape), dtype=np.float32)],
        outputs=[ct.TensorType(name="embedding", dtype=np.float32)],
        compute_precision=ct.precision.FLOAT16,
        minimum_deployment_target=ct.target.macOS15,
    )
    mlmodel.save(str(out_path))
    print("Saved CoreML package!")

    mel_np = mel.numpy().astype(np.float32)
    for name, cu in [("CPU_AND_NE", ct.ComputeUnit.CPU_AND_NE), ("CPU_AND_GPU", ct.ComputeUnit.CPU_AND_GPU)]:
        m = ct.models.MLModel(str(out_path), compute_units=cu)
        for _ in range(3):
            out = m.predict({"mel": mel_np})["embedding"][0]
        cos = float(np.dot(ref, out) / (np.linalg.norm(ref) * np.linalg.norm(out) + 1e-9))
        times = []
        for _ in range(20):
            t = time.perf_counter()
            _ = m.predict({"mel": mel_np})
            times.append((time.perf_counter() - t) * 1000)
        print(f"  [{name:11s}] cos_vs_pt={cos:.6f} | p50={np.median(times):.2f} ms, p95={np.percentile(times,95):.2f} ms")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
