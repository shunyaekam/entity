#!/usr/bin/env python3
"""
Brutal Multi-Voice Simultaneous Overlap Stress Benchmark (Isolated Offline).

Uses Aryan's REAL MacBook room-mic recordings (~/.cache/entity-sv-bench/room_real/):
  - enroll_room_1.wav (23.1s desk enrollment)
  - test_pos_desk.wav (23.2s desk speech)
  - test_pos_far.wav  (18.7s far-field speech)
  - test_neg_media.wav (28.4s real YouTube/TV room audio)
Plus unseen LibriSpeech human speakers from ~/.cache/entity-sv-bench/dataset/manifest.json.

Evaluates:
  1. ReDimNet2-B6 + AS-Norm (whole-turn baseline)
  2. ReDimNet2-B6 + AS-Norm + 0.8s sliding sub-window (max / top-2 mean)
  3. VoiceFilter-Lite (wq2012/voicefilter-lite causal ONNX) -> ReDimNet2-B6 + AS-Norm
  4. REAL-TSE BSRNN (ferdinandl007/REAL-TSE-BSRNN-CoreML)  -> ReDimNet2-B6 + AS-Norm

Across:
  - solo_desk, solo_far (verifies zero degradation on solo speech)
  - 1v1_media  (Aryan + real room media at -5, 0, +5, +10 dB SIR)
  - 1v1_human  (Aryan + unseen human speaker at -5, 0, +5, +10 dB SIR)
  - 2v1_cocktail (Aryan + real room media + unseen human at -5, 0, +5, +10 dB SIR)
  - Negatives: solo room media, solo unseen humans, and 2-speaker non-Aryan mixtures.

ZERO production files are modified.
"""

from __future__ import annotations

import json
import math
import sys
import time
from pathlib import Path
from typing import Any

import coremltools as ct
import numpy as np
import scipy.signal as sps
import soundfile as sf

CACHE_ROOT = Path.home() / ".cache/entity-sv-bench"
MODELS_DIR = CACHE_ROOT / "models"
ROOM_DIR = CACHE_ROOT / "room_real"
DATASET_DIR = CACHE_ROOT / "dataset"
SR = 16000

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_dataset import SileroVad, normalize_rms  # noqa: E402
from run_bench import (  # noqa: E402
    ReDimNet2B6CoreMLEmbedder,
    eval_binary_metrics,
    l2_norm,
)

sys.path.insert(0, str(MODELS_DIR / "wespeaker-resnet293-lm-coreml"))
import fbank as ws_fbank  # noqa: E402


# ------------------------------------------------------------------
# REAL-TSE BSRNN CoreML Wrapper (exact contract from README)
# ------------------------------------------------------------------


class RealTseBsrnnCoreML:
    """ferdinandl007/REAL-TSE-BSRNN-CoreML: CPU-only FP16 CoreML target speaker extraction."""

    CHUNK = 128_000  # 8s at 16 kHz
    N_FFT = 512
    HOP = 128

    def __init__(self) -> None:
        base = MODELS_DIR / "real-tse-bsrnn-coreml"
        self.spk_model = ct.models.CompiledMLModel(
            str(base / "BSRNNSpeakerEmbedding.mlmodelc"), compute_units=ct.ComputeUnit.CPU_ONLY
        )
        self.sep_model = ct.models.CompiledMLModel(
            str(base / "BSRNNSeparator8s.mlmodelc"), compute_units=ct.ComputeUnit.CPU_ONLY
        )
        self._win = np.hanning(self.N_FFT + 1)[:-1].astype(np.float32)  # periodic Hann
        self.target_emb: np.ndarray | None = None

    def enroll(self, audio: np.ndarray) -> np.ndarray:
        # Kaldi fbank [1, T, 80] with T in [50, 1600] (0.5s to 16s)
        x = audio[: min(len(audio), 15 * SR)]
        fb = ws_fbank.fbank(x)
        fb = fb - fb.mean(axis=0, keepdims=True)
        fb = fb[:1600][None].astype(np.float32)
        out = self.spk_model.predict({"fbank": fb})
        k = list(out.keys())[0]
        emb = np.asarray(out[k], dtype=np.float32).reshape(1, -1)
        self.target_emb = emb
        return emb

    def _stft(self, x: np.ndarray) -> np.ndarray:
        # Centered reflect padding (pad 256 on each side) -> 1001 frames for 128000 samples
        _, _, Z = sps.stft(
            x, fs=SR, window=self._win, nperseg=self.N_FFT,
            noverlap=self.N_FFT - self.HOP, nfft=self.N_FFT,
            boundary="even", padded=False, return_onesided=True,
        )
        # scipy scales STFT by sum(win); undo to match torch.stft unnormalized scale
        Z = Z * float(self._win.sum())
        if Z.shape[1] > 1001:
            Z = Z[:, :1001]
        elif Z.shape[1] < 1001:
            Z = np.pad(Z, ((0, 0), (0, 1001 - Z.shape[1])))
        return np.stack([Z.real, Z.imag], axis=0)[None].astype(np.float32)  # [1, 2, 257, 1001]

    def _istft(self, stft_2ch: np.ndarray, orig_len: int) -> np.ndarray:
        Z = (stft_2ch[0, 0] + 1j * stft_2ch[0, 1]) / float(self._win.sum())
        _, y = sps.istft(
            Z, fs=SR, window=self._win, nperseg=self.N_FFT,
            noverlap=self.N_FFT - self.HOP, nfft=self.N_FFT,
            input_onesided=True, boundary=True,
        )
        return y[:orig_len].astype(np.float32)

    def extract(self, audio: np.ndarray) -> np.ndarray:
        assert self.target_emb is not None
        orig_len = len(audio)
        buf = np.zeros(self.CHUNK, dtype=np.float32)
        n = min(orig_len, self.CHUNK)
        buf[:n] = audio[:n]
        spec = self._stft(buf)
        out = self.sep_model.predict({"spectrum_ri": spec, "speaker_embedding": self.target_emb})
        est = np.asarray(out["estimated_spectrum_ri"], dtype=np.float32)
        return self._istft(est, orig_len)


# ------------------------------------------------------------------
# VoiceFilter-Lite (vflite causal ONNX) Wrapper
# ------------------------------------------------------------------


class VoiceFilterLiteWrapper:
    """wq2012/voicefilter-lite causal streaming Conformer CRM ONNX."""

    def __init__(self, model_name: str = "v1_conformer_wav_causal_perm", quantized: bool = False) -> None:
        from vflite import ONNXVoiceFilterLite  # noqa: E402

        self.runner = ONNXVoiceFilterLite.from_pretrained(
            model_name, quantized=quantized, auto_load_speaker_encoder=True
        )
        self.enroll_path: str | None = None
        self.dvec: np.ndarray | None = None

    def enroll(self, enroll_wav_path: Path) -> None:
        self.enroll_path = str(enroll_wav_path)
        # Precompute enrollment array once
        self.enroll_audio, _ = sf.read(str(enroll_wav_path), dtype="float32")

    def extract(self, audio: np.ndarray) -> np.ndarray:
        res = self.runner.enhance(audio.astype(np.float32), enrolled=[self.enroll_audio])
        if isinstance(res, dict):
            # Pick waveform key (e.g. 'wav' or 'enhanced' or first 1D array)
            y = None
            for k in ("wav", "enhanced", "audio", "waveform"):
                if k in res:
                    y = res[k]
                    break
            if y is None:
                y = next(iter(res.values()))
        else:
            y = res
        return np.asarray(y, dtype=np.float32).ravel()[: len(audio)]


# ------------------------------------------------------------------
# Overlap Mixing Helpers
# ------------------------------------------------------------------


def mix_at_sir(target: np.ndarray, interferer: np.ndarray, sir_db: float, rng: np.random.Generator) -> np.ndarray:
    """Mix target + interferer so RMS(target) / RMS(interferer) == 10^(sir_db/20)."""
    if len(interferer) < len(target):
        interferer = np.tile(interferer, -(-len(target) // len(interferer)))
    s = int(rng.integers(0, max(1, len(interferer) - len(target) + 1)))
    bg = interferer[s : s + len(target)].astype(np.float32)
    t_rms = float(np.sqrt(np.mean(target * target) + 1e-12))
    b_rms = float(np.sqrt(np.mean(bg * bg) + 1e-12))
    scale = (t_rms / b_rms) * (10.0 ** (-sir_db / 20.0))
    mix = target + bg * scale
    peak = float(np.max(np.abs(mix)))
    if peak > 0.95:
        mix = mix * (0.95 / peak)
    return mix.astype(np.float32)


def as_norm_score(emb: np.ndarray, centroid: np.ndarray, cohort_embs: np.ndarray, mu_e: float, sd_e: float, k: int = 50) -> float:
    c = float(np.dot(emb, centroid))
    t_coh = cohort_embs @ emb
    t_top = np.partition(t_coh, -k)[-k:]
    mu_t, sd_t = float(t_top.mean()), max(float(t_top.std()), 1e-4)
    return 0.5 * ((c - mu_e) / sd_e + (c - mu_t) / sd_t)


def sliding_subwindow_score(
    audio: np.ndarray,
    embedder: ReDimNet2B6CoreMLEmbedder,
    centroid: np.ndarray,
    cohort_embs: np.ndarray,
    mu_e: float,
    sd_e: float,
    win_s: float = 0.8,
    hop_s: float = 0.4,
) -> tuple[float, float]:
    """Return (max_subwindow_as_norm, top2_mean_as_norm) over sliding 0.8s windows."""
    win = int(win_s * SR)
    hop = int(hop_s * SR)
    if len(audio) <= win:
        s = as_norm_score(embedder.embed(audio), centroid, cohort_embs, mu_e, sd_e)
        return s, s
    scores = []
    for start in range(0, len(audio) - win + 1, hop):
        seg = audio[start : start + win]
        if float(np.sqrt(np.mean(seg * seg))) < 0.004:
            continue
        scores.append(as_norm_score(embedder.embed(seg), centroid, cohort_embs, mu_e, sd_e))
    if not scores:
        s = as_norm_score(embedder.embed(audio), centroid, cohort_embs, mu_e, sd_e)
        return s, s
    scores.sort(reverse=True)
    return scores[0], float(np.mean(scores[:2]))


def main() -> int:
    rng = np.random.default_rng(20270101)
    vad = SileroVad()

    # 1. Load real room_real recordings
    enroll_raw, _ = sf.read(str(ROOM_DIR / "enroll_room_1.wav"), dtype="float32")
    desk_raw, _ = sf.read(str(ROOM_DIR / "test_pos_desk.wav"), dtype="float32")
    far_raw, _ = sf.read(str(ROOM_DIR / "test_pos_far.wav"), dtype="float32")
    media_raw, _ = sf.read(str(ROOM_DIR / "test_neg_media.wav"), dtype="float32")

    enroll_voiced = normalize_rms(vad.extract_voiced(enroll_raw, thresh=0.45))
    desk_voiced = normalize_rms(vad.extract_voiced(desk_raw, thresh=0.45))
    far_voiced = normalize_rms(vad.extract_voiced(far_raw, thresh=0.40))
    media_voiced = normalize_rms(vad.extract_voiced(media_raw, thresh=0.45))
    print(f"Real room voiced durations: enroll={len(enroll_voiced)/SR:.1f}s, "
          f"desk={len(desk_voiced)/SR:.1f}s, far={len(far_voiced)/SR:.1f}s, media={len(media_voiced)/SR:.1f}s")

    # Save clean voiced enroll wav for TSE models
    enroll_voiced_wav = CACHE_ROOT / "room_real_enroll_voiced.wav"
    sf.write(str(enroll_voiced_wav), enroll_voiced, SR)

    # Load unseen human negatives & AS-Norm cohort from frozen manifest
    manifest = json.loads((DATASET_DIR / "manifest.json").read_text())
    cohort_paths = [m["path"] for m in manifest if m["split"] == "cohort"]
    human_neg_paths = [
        m["path"] for m in manifest
        if m["split"] == "test" and m["label"] == 0 and m.get("category") == "human_other" and m["condition"] == "far_field"
    ]
    rng.shuffle(human_neg_paths)
    human_pool = [sf.read(p, dtype="float32")[0] for p in human_neg_paths[:40]]
    human_concat = np.concatenate(human_pool)

    # 2. Construct Multi-Voice Overlap Eval Set (2.0s clips so overlap is sustained throughout)
    # 15 clips per condition so total ~240 clips (runs fast even through BSRNN 8s chunks!)
    CLIP_DUR = int(2.2 * SR)
    N_PER_COND = 8
    cases: list[dict[str, Any]] = []

    def sample_seg(arr: np.ndarray, dur: int = CLIP_DUR) -> np.ndarray:
        if len(arr) <= dur:
            return normalize_rms(np.tile(arr, -(-dur // len(arr)))[:dur])
        s = int(rng.integers(0, len(arr) - dur + 1))
        return normalize_rms(arr[s : s + dur])

    # Solo positives
    for _ in range(N_PER_COND):
        cases.append({"label": 1, "group": "solo_desk", "sir": 99, "audio": sample_seg(desk_voiced)})
        cases.append({"label": 1, "group": "solo_far", "sir": 99, "audio": sample_seg(far_voiced)})

    # Simultaneous overlap positives: 1v1_media, 1v1_human, 2v1_cocktail across -5, 0, +5, +10 dB SIR
    for sir in (-5, 0, 5, 10):
        for i in range(N_PER_COND):
            src = desk_voiced if (i % 2 == 0) else far_voiced
            tgt = sample_seg(src)
            # 1v1 media
            cases.append({"label": 1, "group": f"1v1_media_{sir:+d}dB", "sir": sir, "audio": mix_at_sir(tgt, media_voiced, sir, rng)})
            # 1v1 human
            cases.append({"label": 1, "group": f"1v1_human_{sir:+d}dB", "sir": sir, "audio": mix_at_sir(tgt, human_concat, sir, rng)})
            # 2v1 cocktail (media + unseen human combined as interferer)
            bg2 = mix_at_sir(sample_seg(media_voiced), human_concat, 0.0, rng)
            cases.append({"label": 1, "group": f"2v1_cocktail_{sir:+d}dB", "sir": sir, "audio": mix_at_sir(tgt, bg2, sir, rng)})

    # Negatives: solo room media, solo unseen human, and 2-speaker non-Aryan mixtures
    for _ in range(28):
        cases.append({"label": 0, "group": "neg_media", "sir": -99, "audio": sample_seg(media_voiced)})
    for _ in range(28):
        cases.append({"label": 0, "group": "neg_human", "sir": -99, "audio": sample_seg(human_concat)})
    for _ in range(28):
        bg2 = mix_at_sir(sample_seg(media_voiced), human_concat, float(rng.uniform(-3, 3)), rng)
        cases.append({"label": 0, "group": "neg_2spk_mix", "sir": -99, "audio": bg2})

    n_pos = sum(c["label"] == 1 for c in cases)
    n_neg = sum(c["label"] == 0 for c in cases)
    print(f"Built overlap benchmark: {len(cases)} clips ({n_pos} pos, {n_neg} neg)")

    # 3. Initialize ReDimNet2-B6 + room-mic enrollment + AS-Norm cohort
    rd = ReDimNet2B6CoreMLEmbedder()
    enroll_wins = [enroll_voiced[s : s + 3 * SR] for s in range(0, max(1, len(enroll_voiced) - 3 * SR + 1), int(1.5 * SR))]
    enroll_embs = np.stack([rd.embed(w) for w in enroll_wins])
    centroid = l2_norm(enroll_embs.mean(axis=0))
    cohort_embs = np.stack([rd.embed(sf.read(p, dtype="float32")[0]) for p in cohort_paths])
    e_coh = cohort_embs @ centroid
    e_top = np.partition(e_coh, -50)[-50:]
    mu_e, sd_e = float(e_top.mean()), max(float(e_top.std()), 1e-4)

    # 4. Initialize TSE models (gracefully report if either fails)
    vfl = None
    try:
        print("Loading VoiceFilter-Lite (v1_conformer_wav_causal_perm, FP32 ONNX)...")
        vfl = VoiceFilterLiteWrapper("v1_conformer_wav_causal_perm", quantized=False)
        vfl.enroll(enroll_voiced_wav)
        _ = vfl.extract(cases[0]["audio"])  # warmup
        print("  VoiceFilter-Lite ready!")
    except Exception as e:
        print(f"  VoiceFilter-Lite init failed: {e}")

    bsrnn = None
    try:
        print("Loading REAL-TSE BSRNN (CoreML CPU FP16)...")
        bsrnn = RealTseBsrnnCoreML()
        bsrnn.enroll(enroll_voiced)
        _ = bsrnn.extract(cases[0]["audio"])  # warmup
        print("  REAL-TSE BSRNN ready!")
    except Exception as e:
        print(f"  REAL-TSE BSRNN init failed: {e}")

    # 5. Run all methods
    scores: dict[str, list[float]] = {
        "rd2_whole": [],
        "rd2_slide_max": [],
        "rd2_slide_top2": [],
    }
    latencies: dict[str, list[float]] = {"rd2_whole": [], "rd2_slide": []}
    if vfl is not None:
        scores["vflite_then_rd2"] = []
        latencies["vflite_only"] = []
    if bsrnn is not None:
        scores["bsrnn_then_rd2"] = []
        latencies["bsrnn_only"] = []

    for idx, c in enumerate(cases):
        x = c["audio"]
        # (1) Whole-turn ReDimNet2-B6 + AS-Norm
        t0 = time.perf_counter()
        s_whole = as_norm_score(rd.embed(x), centroid, cohort_embs, mu_e, sd_e)
        latencies["rd2_whole"].append((time.perf_counter() - t0) * 1000.0)
        scores["rd2_whole"].append(s_whole)

        # (2) 0.8s sliding sub-windows
        t0 = time.perf_counter()
        s_max, s_top2 = sliding_subwindow_score(x, rd, centroid, cohort_embs, mu_e, sd_e, win_s=0.8, hop_s=0.4)
        latencies["rd2_slide"].append((time.perf_counter() - t0) * 1000.0)
        scores["rd2_slide_max"].append(s_max)
        scores["rd2_slide_top2"].append(s_top2)

        # (3) VoiceFilter-Lite -> ReDimNet2-B6
        if vfl is not None:
            t0 = time.perf_counter()
            y_vfl = vfl.extract(x)
            latencies["vflite_only"].append((time.perf_counter() - t0) * 1000.0)
            scores["vflite_then_rd2"].append(as_norm_score(rd.embed(y_vfl), centroid, cohort_embs, mu_e, sd_e))

        # (4) REAL-TSE BSRNN -> ReDimNet2-B6
        if bsrnn is not None:
            t0 = time.perf_counter()
            y_bs = bsrnn.extract(x)
            latencies["bsrnn_only"].append((time.perf_counter() - t0) * 1000.0)
            scores["bsrnn_then_rd2"].append(as_norm_score(rd.embed(y_bs), centroid, cohort_embs, mu_e, sd_e))

        if (idx + 1) % 50 == 0 or idx + 1 == len(cases):
            print(f"  processed {idx+1}/{len(cases)} clips...")

    # 6. Compute & print detailed metrics per group and SIR
    y_all = np.array([c["label"] for c in cases], dtype=np.int32)
    groups = [
        "solo_desk", "solo_far",
        "1v1_media_+10dB", "1v1_media_+5dB", "1v1_media_+0dB", "1v1_media_-5dB",
        "1v1_human_+10dB", "1v1_human_+5dB", "1v1_human_+0dB", "1v1_human_-5dB",
        "2v1_cocktail_+10dB", "2v1_cocktail_+5dB", "2v1_cocktail_+0dB", "2v1_cocktail_-5dB",
    ]
    report: dict[str, Any] = {"latencies_ms": {}, "methods": {}}
    print("\n=== LATENCIES (for 2.2s utterance on M4 Pro) ===")
    for k, v in latencies.items():
        p50, p95 = round(float(np.median(v)), 2), round(float(np.percentile(v, 95)), 2)
        rtf = round(p50 / 2200.0, 3)
        report["latencies_ms"][k] = {"p50_ms": p50, "p95_ms": p95, "rtf": rtf}
        print(f"  {k:16s}: p50={p50:7.2f} ms | p95={p95:7.2f} ms | RTF={rtf:.3f}")

    for m_name, s_list in scores.items():
        s_arr = np.array(s_list, dtype=np.float32)
        m_dict: dict[str, Any] = {"overall": eval_binary_metrics(y_all, s_arr), "by_group": {}}
        print(f"\n==================== {m_name} ====================")
        ov = m_dict["overall"]
        print(f"  OVERALL: EER={ov['eer_pct']:5.2f}% | FRR@1%FAR={ov['frr_at_1far_pct']:5.2f}% | AUC={ov['auc']:.5f}")
        for g in groups:
            mask = np.array([(c["group"] == g) or (c["label"] == 0) for c in cases])
            gm = eval_binary_metrics(y_all[mask], s_arr[mask])
            m_dict["by_group"][g] = gm
            print(f"    {g:20s}: EER={gm['eer_pct']:5.2f}% | FRR@1%FAR={gm['frr_at_1far_pct']:5.2f}% | AUC={gm['auc']:.4f}")
        report["methods"][m_name] = m_dict

    out_p = CACHE_ROOT / "overlap_bench_results.json"
    out_p.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"\nSaved full overlap benchmark report to {out_p}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
