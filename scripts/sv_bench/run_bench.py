#!/usr/bin/env python3
"""
Head-to-head isolated speaker verification benchmark on M4 Pro.

Evaluates 4 backbones x 3 scoring methods on the exact same frozen dataset:
  Models:
    1. campplus_v2           (exact FluidAudio CoreML CPU+GPU, current production model)
    2. wespeaker_resnet293   (saalse/wespeaker-resnet293-lm-coreml, CoreML ANE, 3s)
    3. redimnet2_b6_coreml   (aufklarer/ReDimNet2-B6-CoreML, CoreML GPU, 6s)
    4. redimnet2_plus        (lab260/redimnet2-plus, PyTorch MPS, native length)

  Scoring methods:
    1. current_max_clip      max(0.4 * centroid + 0.6 * best_clip, best_clip - 0.04)
    2. centroid_cosine       pure L2-normalized centroid cosine
    3. as_norm               zero-training adaptive S-Norm (top-50 cohort mean/std)

ZERO production files are modified.
"""

from __future__ import annotations

import argparse
import copy
import json
import sys
import time
from pathlib import Path
from typing import Any

import coremltools as ct
import numpy as np
import soundfile as sf
import torch

CACHE_ROOT = Path.home() / ".cache/entity-sv-bench"
MODELS_DIR = CACHE_ROOT / "models"
DATASET_DIR = CACHE_ROOT / "dataset"
CAMP_DIR = Path.home() / "Library/Application Support/FluidAudio/Models/campplus"
SR = 16000

sys.path.insert(0, str(MODELS_DIR / "wespeaker-resnet293-lm-coreml"))
import fbank as ws_fbank  # noqa: E402

sys.path.insert(0, str(CACHE_ROOT / "redimnet2-plus-repo"))
from asv.models.redimnet2 import ReDimNet2Encoder  # noqa: E402


def l2_norm(v: np.ndarray) -> np.ndarray:
    v = np.asarray(v, dtype=np.float32).ravel()
    n = float(np.linalg.norm(v))
    return v / max(n, 1e-9)


def pad_repeat(x: np.ndarray, target_len: int) -> np.ndarray:
    if len(x) >= target_len:
        # center crop
        s = (len(x) - target_len) // 2
        return x[s : s + target_len].astype(np.float32)
    reps = -(-target_len // max(1, len(x)))
    return np.tile(x, reps)[:target_len].astype(np.float32)


class Embedder:
    name: str

    def embed(self, audio: np.ndarray) -> np.ndarray:
        raise NotImplementedError


class CampPlusV2Embedder(Embedder):
    name = "campplus_v2"

    def __init__(self) -> None:
        self.pre = ct.models.CompiledMLModel(
            str(CAMP_DIR / "CamPlusPreprocessor_v2.mlmodelc"), compute_units=ct.ComputeUnit.CPU_ONLY
        )
        self.model = ct.models.CompiledMLModel(
            str(CAMP_DIR / "CamPlusPlus_v2.mlmodelc"), compute_units=ct.ComputeUnit.CPU_AND_GPU
        )
        # Warmup
        w = np.random.default_rng(0).standard_normal(SR).astype(np.float32) * 0.01
        for _ in range(3):
            self.embed(w)

    def embed(self, audio: np.ndarray) -> np.ndarray:
        x = audio if len(audio) >= 8000 else pad_repeat(audio, 8000)
        feats = self.pre.predict({"waveform": (x * 32768.0).astype(np.float32)[None]})["features"]
        feats = feats - feats.mean(axis=1, keepdims=True)
        emb = self.model.predict({"feats": feats})["embedding"][0]
        return l2_norm(emb)


class WeSpeakerResNet293Embedder(Embedder):
    name = "wespeaker_resnet293"

    def __init__(self) -> None:
        self.model = ct.models.MLModel(
            str(MODELS_DIR / "wespeaker-resnet293-lm-coreml/WeSpeakerResNet293LM.mlpackage"),
            compute_units=ct.ComputeUnit.CPU_AND_NE,
        )
        w = np.random.default_rng(0).standard_normal(48000).astype(np.float32) * 0.01
        for _ in range(3):
            self.embed(w)

    def embed(self, audio: np.ndarray) -> np.ndarray:
        wins = ws_fbank.windows(audio)
        embs = []
        for w in wins:
            fb = ws_fbank.fbank(w)[None]
            e = self.model.predict({"fbank": fb})["embedding"][0]
            embs.append(l2_norm(e))
        return l2_norm(np.mean(embs, axis=0))


class ReDimNet2B6CoreMLEmbedder(Embedder):
    name = "redimnet2_b6_coreml"

    def __init__(self) -> None:
        # CPU_AND_GPU is ~30ms on M4 Pro vs ~133ms on CPU_AND_NE
        self.model = ct.models.CompiledMLModel(
            str(MODELS_DIR / "redimnet2-b6-coreml/ReDimNet2B6.mlmodelc"),
            compute_units=ct.ComputeUnit.CPU_AND_GPU,
        )
        w = np.random.default_rng(0).standard_normal(96000).astype(np.float32) * 0.01
        for _ in range(3):
            self.embed(w)

    def embed(self, audio: np.ndarray) -> np.ndarray:
        w = pad_repeat(audio, 96000)
        e = self.model.predict({"audio": w[None]})["embedding"][0]
        return l2_norm(e)


class ReDimNet2PlusEmbedder(Embedder):
    name = "redimnet2_plus"

    def __init__(self) -> None:
        self.device = "mps" if torch.backends.mps.is_available() else "cpu"
        enc = ReDimNet2Encoder(
            model_name="b6",
            pretrained=False,
            model_overrides={"out_channels": 224, "return_2d_output": True},
        )
        sd = torch.load(
            MODELS_DIR / "redimnet2-plus/pytorch_model_fsdp.bin",
            map_location="cpu",
            weights_only=False,
        )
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
        self.enc = enc.to(self.device)
        w = np.random.default_rng(0).standard_normal(48000).astype(np.float32) * 0.01
        for _ in range(3):
            self.embed(w)

    def embed(self, audio: np.ndarray) -> np.ndarray:
        x = audio if len(audio) >= 8000 else pad_repeat(audio, 8000)
        with torch.no_grad():
            t = torch.from_numpy(x.astype(np.float32)[None]).to(self.device)
            spec = self.enc.spec_frontend(t)
            e = self.enc(spec)
            if self.device == "mps":
                torch.mps.synchronize()
            return l2_norm(e.cpu().numpy()[0])


class ReDimNet2PlusCoreMLEmbedder(Embedder):
    """Our freshly exported 3s fixed-window CoreML FP16 ReDimNet2+ (15.2 ms on M4 Pro GPU)."""

    name = "redimnet2_plus_coreml_3s"

    def __init__(self, spec_frontend: torch.nn.Module) -> None:
        self.spec_frontend = copy.deepcopy(spec_frontend).to("cpu").eval()
        self.model = ct.models.MLModel(
            str(MODELS_DIR / "ReDimNet2Plus_3s.mlpackage"),
            compute_units=ct.ComputeUnit.CPU_AND_GPU,
        )
        w = np.random.default_rng(0).standard_normal(48000).astype(np.float32) * 0.01
        for _ in range(3):
            self.embed(w)

    def embed(self, audio: np.ndarray) -> np.ndarray:
        w = pad_repeat(audio, 48000)
        with torch.no_grad():
            mel = self.spec_frontend(torch.from_numpy(w[None]))
            if mel.ndim == 3:
                mel = mel.unsqueeze(1)
            mel_np = mel.numpy().astype(np.float32)
        e = self.model.predict({"mel": mel_np})["embedding"][0]
        return l2_norm(e)


# ------------------------------------------------------------------
# Scoring & Metrics
# ------------------------------------------------------------------


def compute_scores(
    test_embs: np.ndarray,
    enroll_embs: np.ndarray,
    cohort_embs: np.ndarray,
    top_k_cohort: int = 50,
) -> dict[str, np.ndarray]:
    centroid = l2_norm(enroll_embs.mean(axis=0))
    c_scores = test_embs @ centroid  # (N,)
    clip_sims = test_embs @ enroll_embs.T  # (N, M)
    best_clip = clip_sims.max(axis=1)
    max_clip_blended = np.maximum(0.4 * c_scores + 0.6 * best_clip, best_clip - 0.04)

    # Symmetric AS-Norm (enrollment-side + test-side top-k cohort normalization)
    # 1. Enrollment vs cohort
    e_coh = cohort_embs @ centroid  # (C,)
    k = min(top_k_cohort, len(e_coh))
    e_top = np.partition(e_coh, -k)[-k:]
    mu_e, sd_e = float(e_top.mean()), max(float(e_top.std()), 1e-4)

    # 2. Each test embedding vs cohort
    t_coh = test_embs @ cohort_embs.T  # (N, C)
    t_top = np.partition(t_coh, -k, axis=1)[:, -k:]
    mu_t = t_top.mean(axis=1)
    sd_t = np.maximum(t_top.std(axis=1), 1e-4)

    as_norm = 0.5 * ((c_scores - mu_e) / sd_e + (c_scores - mu_t) / sd_t)
    return {
        "current_max_clip": max_clip_blended,
        "centroid_cosine": c_scores,
        "as_norm": as_norm,
    }


def eval_binary_metrics(y_true: np.ndarray, scores: np.ndarray) -> dict[str, float]:
    pos = scores[y_true == 1]
    neg = scores[y_true == 0]
    if len(pos) == 0 or len(neg) == 0:
        return {"eer": float("nan"), "auc": float("nan"), "frr_at_05far": float("nan"), "frr_at_1far": float("nan")}

    # Exact ROC via sorted thresholds
    order = np.argsort(-scores)
    y_sorted = y_true[order]
    tp = np.cumsum(y_sorted == 1)
    fp = np.cumsum(y_sorted == 0)
    tpr = tp / len(pos)
    fpr = fp / len(neg)
    fnr = 1.0 - tpr

    # ROC-AUC
    auc = float(np.trapezoid(tpr, fpr))

    # EER
    idx = int(np.argmin(np.abs(fpr - fnr)))
    eer = float(0.5 * (fpr[idx] + fnr[idx]))

    # FRR @ 0.5% FAR and FRR @ 1.0% FAR (strict threshold from negative distribution)
    th_05 = float(np.quantile(neg, 0.995))
    th_10 = float(np.quantile(neg, 0.990))
    frr_05 = float(np.mean(pos < th_05))
    frr_10 = float(np.mean(pos < th_10))

    # FAR @ 1.0% FRR
    th_frr1 = float(np.quantile(pos, 0.010))
    far_at_1frr = float(np.mean(neg >= th_frr1))

    return {
        "eer_pct": round(eer * 100.0, 3),
        "auc": round(auc, 5),
        "frr_at_05far_pct": round(frr_05 * 100.0, 2),
        "frr_at_1far_pct": round(frr_10 * 100.0, 2),
        "far_at_1frr_pct": round(far_at_1frr * 100.0, 2),
        "thresh_05far": round(th_05, 4),
        "thresh_1far": round(th_10, 4),
        "n_pos": int(len(pos)),
        "n_neg": int(len(neg)),
    }


def load_room_dir_items(room_dir: Path) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Slice real room-mic WAVs (enroll_room_*.wav, test_pos_*.wav, test_neg_*.wav) via Silero VAD."""
    from build_dataset import SileroVad, normalize_rms  # local import

    vad = SileroVad()
    rng = np.random.default_rng(42)
    enroll_out: list[dict[str, Any]] = []
    test_out: list[dict[str, Any]] = []
    tmp_dir = room_dir / "_sliced"
    tmp_dir.mkdir(parents=True, exist_ok=True)

    for wav_p in sorted(room_dir.glob("*.wav")):
        x, sr = sf.read(str(wav_p), dtype="float32")
        if x.ndim > 1:
            x = x.mean(axis=1)
        voiced = vad.extract_voiced(x, thresh=0.5)
        if len(voiced) < int(0.6 * SR):
            continue
        name = wav_p.stem.lower()
        if name.startswith("enroll"):
            win = int(3.0 * SR)
            hop = int(1.5 * SR)
            for i, s in enumerate(range(0, max(1, len(voiced) - win + 1), hop)):
                seg = normalize_rms(voiced[s : s + win])
                p = tmp_dir / f"{name}_{i:03d}.wav"
                sf.write(str(p), seg, SR)
                enroll_out.append({"path": str(p), "split": "enroll_room", "label": 1, "condition": "room_real", "bucket": "2.0-4.0s"})
        elif name.startswith("test_pos") or name.startswith("test_neg"):
            is_pos = name.startswith("test_pos")
            cond = "far_field" if "far" in name else ("barge_in" if "barge" in name else "clean")
            for bkt, (lo, hi) in [("0.5-1.2s", (0.6, 1.1)), ("1.2-2.0s", (1.3, 1.9)), ("2.0-4.0s", (2.2, 3.5))]:
                for i in range(8):
                    dur = int(rng.uniform(lo, hi) * SR)
                    if len(voiced) < dur:
                        continue
                    s = int(rng.integers(0, len(voiced) - dur + 1))
                    seg = normalize_rms(voiced[s : s + dur])
                    p = tmp_dir / f"{name}_{bkt}_{i:03d}.wav"
                    sf.write(str(p), seg, SR)
                    test_out.append({
                        "path": str(p), "split": "test", "label": 1 if is_pos else 0,
                        "category": "owner_room" if is_pos else "media_room",
                        "speaker": "aryan" if is_pos else name,
                        "source": wav_p.name, "condition": cond, "bucket": bkt,
                        "duration_s": round(len(seg) / SR, 3),
                    })
    return enroll_out, test_out


def main() -> int:
    ap = argparse.ArgumentParser(description="Isolated SV head-to-head benchmark")
    ap.add_argument("--manifest", type=Path, default=DATASET_DIR / "manifest.json")
    ap.add_argument("--enroll-split", default="enroll_room", choices=["enroll_room", "enroll_clean"])
    ap.add_argument("--room-dir", type=Path, default=None, help="Optional real room-mic WAV folder from capture_room_set.py")
    ap.add_argument("--out-json", type=Path, default=CACHE_ROOT / "bench_results.json")
    args = ap.parse_args()

    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    cohort_items = [m for m in manifest if m["split"] == "cohort"]
    if args.room_dir is not None:
        enroll_items, test_items = load_room_dir_items(args.room_dir)
    else:
        enroll_items = [m for m in manifest if m["split"] == args.enroll_split]
        test_items = [m for m in manifest if m["split"] == "test"]
    print(f"Dataset loaded: enroll({args.enroll_split})={len(enroll_items)}, cohort={len(cohort_items)}, test={len(test_items)}")

    # Pre-load all audio into RAM once so latency measures pure model + frontend time
    audio_cache: dict[str, np.ndarray] = {}
    for item in enroll_items + cohort_items + test_items:
        p = item["path"]
        if p not in audio_cache:
            x, _ = sf.read(p, dtype="float32")
            audio_cache[p] = x

    y_true = np.array([m["label"] for m in test_items], dtype=np.int32)

    rd2_plus = ReDimNet2PlusEmbedder()
    embedders: list[Embedder] = [
        CampPlusV2Embedder(),
        WeSpeakerResNet293Embedder(),
        ReDimNet2B6CoreMLEmbedder(),
        rd2_plus,
        ReDimNet2PlusCoreMLEmbedder(rd2_plus.enc.spec_frontend),
    ]

    report: dict[str, Any] = {"enroll_split": args.enroll_split, "models": {}}

    for emb_model in embedders:
        print(f"\n==================== {emb_model.name} ====================")
        t0 = time.perf_counter()
        enroll_embs = np.stack([emb_model.embed(audio_cache[m["path"]]) for m in enroll_items])
        cohort_embs = np.stack([emb_model.embed(audio_cache[m["path"]]) for m in cohort_items])

        test_embs_list = []
        lat_ms = []
        for m in test_items:
            ts = time.perf_counter()
            e = emb_model.embed(audio_cache[m["path"]])
            lat_ms.append((time.perf_counter() - ts) * 1000.0)
            test_embs_list.append(e)
        test_embs = np.stack(test_embs_list)
        p50_ms = round(float(np.median(lat_ms)), 2)
        p95_ms = round(float(np.percentile(lat_ms, 95)), 2)
        print(f"Embedded {len(test_items)} test clips in {time.perf_counter()-t0:.1f}s | latency p50={p50_ms} ms, p95={p95_ms} ms")

        scored = compute_scores(test_embs, enroll_embs, cohort_embs, top_k_cohort=50)
        m_res: dict[str, Any] = {"latency_p50_ms": p50_ms, "latency_p95_ms": p95_ms, "scorers": {}}

        for s_name, s_vals in scored.items():
            overall = eval_binary_metrics(y_true, s_vals)
            by_bucket = {}
            for bkt in ("0.5-1.2s", "1.2-2.0s", "2.0-4.0s"):
                mask = np.array([m.get("bucket") == bkt for m in test_items])
                by_bucket[bkt] = eval_binary_metrics(y_true[mask], s_vals[mask])

            by_cond = {}
            for cond in ("clean", "far_field", "barge_in"):
                # Compare condition positives against ALL negatives (or far_field negatives)
                mask = np.array([(m["label"] == 1 and m["condition"] == cond) or (m["label"] == 0) for m in test_items])
                by_cond[cond] = eval_binary_metrics(y_true[mask], s_vals[mask])

            # Worst failure cases for inspection
            pos_idx = np.where(y_true == 1)[0]
            neg_idx = np.where(y_true == 0)[0]
            worst_pos = [
                {
                    "score": round(float(s_vals[i]), 4),
                    "cond": test_items[i]["condition"],
                    "bucket": test_items[i]["bucket"],
                    "dur_s": test_items[i]["duration_s"],
                    "src": test_items[i].get("source", ""),
                }
                for i in pos_idx[np.argsort(s_vals[pos_idx])[:5]]
            ]
            worst_neg = [
                {
                    "score": round(float(s_vals[i]), 4),
                    "cat": test_items[i].get("category", ""),
                    "spk": test_items[i].get("speaker", ""),
                    "cond": test_items[i]["condition"],
                    "bucket": test_items[i]["bucket"],
                    "dur_s": test_items[i]["duration_s"],
                }
                for i in neg_idx[np.argsort(-s_vals[neg_idx])[:5]]
            ]

            m_res["scorers"][s_name] = {
                "overall": overall,
                "by_bucket": by_bucket,
                "by_condition": by_cond,
                "worst_pos": worst_pos,
                "worst_neg": worst_neg,
            }
            print(
                f"  [{s_name:16s}] EER={overall['eer_pct']:5.2f}% | "
                f"FRR@0.5%FAR={overall['frr_at_05far_pct']:5.2f}% | "
                f"FRR@1%FAR={overall['frr_at_1far_pct']:5.2f}% | "
                f"AUC={overall['auc']:.5f}"
            )
            for bkt in ("0.5-1.2s", "1.2-2.0s", "2.0-4.0s"):
                b = by_bucket[bkt]
                print(
                    f"      {bkt:8s}: EER={b['eer_pct']:5.2f}% | FRR@0.5%FAR={b['frr_at_05far_pct']:5.2f}% | FRR@1%FAR={b['frr_at_1far_pct']:5.2f}%"
                )

        report["models"][emb_model.name] = m_res

    args.out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"\nFull benchmark report saved to {args.out_json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
