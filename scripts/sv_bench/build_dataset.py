#!/usr/bin/env python3
"""
Isolated offline dataset builder for `entity-face` speaker verification benchmarking.

Builds a strictly session-disjoint, reproducible dataset in ~/.cache/entity-sv-bench/dataset/:
  1. Enrollment clips (Aryan): 12 clean recent Voice Memos (2025-2026) -> 30-40 voiced chunks
     + room-reverbed versions so we can benchmark both clean and room-matched enrollment.
  2. Held-out Positives (Aryan, strictly disjoint dates/files from enrollment):
     - clean (0.5-1.2s, 1.2-2.0s, 2.0-4.0s)
     - far_field_reverb (synthetic RIR RT60 0.35-0.65s + Mac mic EQ + 12-18 dB ambient noise)
     - barge_in_overlap (far-field Aryan + background human/TV speech at +8 to +12 dB SNR)
  3. AS-Norm Cohort (~200 clips, strictly disjoint speakers from test negatives):
     - First 20 LibriSpeech test-clean speakers + 6 macOS TTS voices
  4. Held-out Hard Negatives (~600+ clips, strictly unseen speakers):
     - Remaining 20 LibriSpeech test-clean speakers (clean + room-reverbed, 0.5-1.2s / 1.2-2.0s / 2.0-4.0s)
     - Unseen macOS TTS voices (incl. en_IN male `Aman`, en_GB `Daniel`, `Fred`, `Samantha`, `Karen`, `Moira`, etc.)
       both clean and room-reverbed
     - Low-SNR far-field TV chatter / room noise

ZERO production files are modified. Everything is written under ~/.cache/entity-sv-bench/.
"""

from __future__ import annotations

import json
import math
import subprocess
import tempfile
from pathlib import Path
from typing import Any

import coremltools as ct
import numpy as np
import scipy.signal as sps
import soundfile as sf

SR = 16000
BLOCK = 512
CACHE_ROOT = Path.home() / ".cache/entity-sv-bench"
DATASET_DIR = CACHE_ROOT / "dataset"
LIBRI_DIR = CACHE_ROOT / "data/LibriSpeech/test-clean"
VM_DIR = Path.home() / "Library/Group Containers/group.com.apple.VoiceMemos.shared/Recordings"
SILERO_VAD_PATH = Path.home() / ".cache/entity-face/silero-vad-coreml/silero-vad-unified-v6.0.0.mlmodelc"


class SileroVad:
    """Exact same Silero VAD v6 CoreML model used by entity-face (read-only)."""

    def __init__(self, path: Path = SILERO_VAD_PATH):
        self.model = ct.models.CompiledMLModel(str(path), compute_units=ct.ComputeUnit.CPU_ONLY)

    def voiced_mask(self, audio: np.ndarray, thresh: float = 0.5) -> np.ndarray:
        """Return boolean mask per 512-sample block."""
        n_blocks = len(audio) // BLOCK
        if n_blocks == 0:
            return np.zeros(0, dtype=bool)
        h = np.zeros((1, 128), dtype=np.float32)
        c = np.zeros((1, 128), dtype=np.float32)
        ctx = np.zeros(64, dtype=np.float32)
        mask = np.zeros(n_blocks, dtype=bool)
        for i in range(n_blocks):
            blk = audio[i * BLOCK : (i + 1) * BLOCK].astype(np.float32)
            inp = np.concatenate([ctx, blk])[None, :]
            out = self.model.predict({"audio_input": inp, "hidden_state": h, "cell_state": c})
            p = float(out["vad_output"].ravel()[0])
            h = out["new_hidden_state"].astype(np.float32)
            c = out["new_cell_state"].astype(np.float32)
            ctx = blk[-64:]
            mask[i] = p >= thresh
        return mask

    def extract_voiced(self, audio: np.ndarray, thresh: float = 0.5) -> np.ndarray:
        mask = self.voiced_mask(audio, thresh=thresh)
        if mask.size == 0 or not mask.any():
            return np.zeros(0, dtype=np.float32)
        # Dilate by 2 blocks (64ms) on each side to preserve plosives/onsets
        dilated = mask.copy()
        for shift in (-2, -1, 1, 2):
            if shift < 0:
                dilated[:shift] |= mask[-shift:]
            else:
                dilated[shift:] |= mask[:-shift]
        parts = [audio[i * BLOCK : (i + 1) * BLOCK] for i, keep in enumerate(dilated) if keep]
        return np.concatenate(parts).astype(np.float32) if parts else np.zeros(0, dtype=np.float32)


def decode_16k_mono(path: Path) -> np.ndarray:
    """Decode any audio file (.m4a, .flac, .wav) to 16 kHz mono float32 in [-1, 1]."""
    if path.suffix.lower() in {".wav", ".flac"}:
        x, sr = sf.read(str(path), dtype="float32")
        if x.ndim > 1:
            x = x.mean(axis=1)
        if sr == SR:
            return x
    cmd = [
        "ffmpeg", "-nostdin", "-v", "error", "-i", str(path),
        "-ac", "1", "-ar", str(SR), "-f", "f32le", "pipe:1",
    ]
    res = subprocess.run(cmd, capture_output=True, check=True)
    return np.frombuffer(res.stdout, dtype=np.float32).copy()


def normalize_rms(x: np.ndarray, target_rms: float = 0.08) -> np.ndarray:
    rms = float(np.sqrt(np.mean(x * x) + 1e-12))
    if rms < 1e-5:
        return x
    y = x * (target_rms / rms)
    peak = float(np.max(np.abs(y)))
    if peak > 0.95:
        y = y * (0.95 / peak)
    return y.astype(np.float32)


def make_synthetic_rir(rng: np.random.Generator, rt60: float = 0.45) -> np.ndarray:
    """Realistic exponentially decaying diffuse room impulse response + early reflections."""
    n = int(SR * min(0.8, rt60 * 1.2))
    t = np.arange(n, dtype=np.float64) / SR
    decay = np.exp(-6.907755 * t / max(0.15, rt60))
    rir = rng.standard_normal(n) * decay * 0.25
    # Direct path + 4 early reflections (3-25 ms)
    rir[0] = 1.0
    for _ in range(4):
        d = int(rng.uniform(0.003, 0.025) * SR)
        if d < n:
            rir[d] += rng.uniform(0.2, 0.55) * rng.choice([-1.0, 1.0])
    # Slight high-frequency damping in room tail
    b, a = sps.butter(2, 4200.0 / (SR / 2), btype="low")
    rir = sps.lfilter(b, a, rir)
    rir /= np.sqrt(np.sum(rir * rir) + 1e-12)
    return rir.astype(np.float32)


def apply_far_field_room(
    x: np.ndarray,
    rng: np.random.Generator,
    rt60: float | None = None,
    snr_db: float | None = None,
    aec_tilt: bool = True,
) -> np.ndarray:
    """Simulate far-field MacBook room mic + room reverb + ambient noise + subtle AEC3 EQ."""
    rt60 = rt60 if rt60 is not None else float(rng.uniform(0.35, 0.65))
    snr_db = snr_db if snr_db is not None else float(rng.uniform(11.0, 20.0))
    rir = make_synthetic_rir(rng, rt60=rt60)
    y = sps.fftconvolve(x, rir, mode="full")[: len(x)].astype(np.float32)
    if aec_tilt:
        # High-pass 110 Hz + mild mid-band tilt mimicking WebRTC AEC3 + MacBook array
        b_hp, a_hp = sps.butter(2, 110.0 / (SR / 2), btype="high")
        y = sps.lfilter(b_hp, a_hp, y).astype(np.float32)
    # Colored room ambient noise (pink-ish: low-passed white noise)
    noise = rng.standard_normal(len(y)).astype(np.float32)
    bn, an = sps.butter(1, 900.0 / (SR / 2), btype="low")
    noise = sps.lfilter(bn, an, noise).astype(np.float32)
    sig_p = float(np.mean(y * y) + 1e-12)
    noi_p = float(np.mean(noise * noise) + 1e-12)
    scale = math.sqrt(sig_p / (noi_p * (10.0 ** (snr_db / 10.0))))
    y = y + noise * scale
    return normalize_rms(y, target_rms=float(rng.uniform(0.03, 0.09)))


def mix_barge_in(target: np.ndarray, interferer: np.ndarray, rng: np.random.Generator, snr_db: float = 9.0) -> np.ndarray:
    """Mix far-field target speech with residual background TV/interferer speech."""
    if len(interferer) < len(target):
        interferer = np.tile(interferer, -(-len(target) // len(interferer)))
    start = int(rng.integers(0, max(1, len(interferer) - len(target) + 1)))
    bg = interferer[start : start + len(target)]
    sig_p = float(np.mean(target * target) + 1e-12)
    bg_p = float(np.mean(bg * bg) + 1e-12)
    scale = math.sqrt(sig_p / (bg_p * (10.0 ** (snr_db / 10.0))))
    return normalize_rms(target + bg * scale, target_rms=0.06)


def slice_buckets(voiced: np.ndarray, rng: np.random.Generator, counts: dict[str, int]) -> list[tuple[str, np.ndarray]]:
    """Extract random non-overlapping-ish slices in duration buckets."""
    ranges = {
        "0.5-1.2s": (int(0.55 * SR), int(1.15 * SR)),
        "1.2-2.0s": (int(1.25 * SR), int(1.95 * SR)),
        "2.0-4.0s": (int(2.10 * SR), int(3.80 * SR)),
    }
    out: list[tuple[str, np.ndarray]] = []
    for bucket, n in counts.items():
        lo, hi = ranges[bucket]
        if len(voiced) < lo:
            continue
        for _ in range(n):
            dur = int(rng.integers(lo, min(hi, len(voiced)) + 1))
            s = int(rng.integers(0, max(1, len(voiced) - dur + 1)))
            seg = voiced[s : s + dur]
            if float(np.sqrt(np.mean(seg * seg))) < 0.005:
                continue
            out.append((bucket, normalize_rms(seg)))
    return out


def synth_say(voice: str, text: str) -> np.ndarray | None:
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tf:
        p = Path(tf.name)
    try:
        subprocess.run(
            ["say", "-v", voice, "--data-format=LEI16@16000", "-o", str(p), text],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        x, _ = sf.read(str(p), dtype="float32")
        return x
    except Exception:
        return None
    finally:
        p.unlink(missing_ok=True)


def save_clip(rel_path: str, audio: np.ndarray, meta: dict[str, Any], manifest: list[dict[str, Any]]) -> None:
    full = DATASET_DIR / rel_path
    full.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(full), audio.astype(np.float32), SR)
    entry = dict(meta)
    entry["path"] = str(full)
    entry["duration_s"] = round(len(audio) / SR, 3)
    manifest.append(entry)


def main() -> int:
    rng = np.random.default_rng(20270101)
    DATASET_DIR.mkdir(parents=True, exist_ok=True)
    vad = SileroVad()
    manifest: list[dict[str, Any]] = []

    # ------------------------------------------------------------------
    # 1. Aryan Voice Memos (2025-2026, strictly disjoint by recording date)
    # ------------------------------------------------------------------
    vm_files = sorted(f for f in VM_DIR.glob("*.m4a") if f.name.startswith(("2025", "2026")))
    print(f"Found {len(vm_files)} recent (2025-2026) Voice Memos")

    # Group by date prefix (YYYYMMDD) so enrollment & eval NEVER share the same day/session!
    by_day: dict[str, list[Path]] = {}
    for f in vm_files:
        day = f.name[:8]
        by_day.setdefault(day, []).append(f)
    days = sorted(by_day.keys())
    # Use earliest 35% of days for enrollment, latest 65% of days for held-out test
    split_idx = max(1, int(len(days) * 0.35))
    enroll_days = days[:split_idx]
    eval_days = days[split_idx:]
    print(f"Disjoint date split: {len(enroll_days)} enroll days ({enroll_days[0]}..{enroll_days[-1]}), "
          f"{len(eval_days)} eval days ({eval_days[0]}..{eval_days[-1]})")

    def load_speech_memos(day_list: list[str], max_files: int) -> list[tuple[Path, np.ndarray]]:
        picked: list[tuple[Path, np.ndarray]] = []
        cands = [f for d in day_list for f in by_day[d]]
        rng.shuffle(cands)
        for f in cands:
            if len(picked) >= max_files:
                break
            try:
                raw = decode_16k_mono(f)
                if len(raw) < SR * 4:
                    continue
                voiced = vad.extract_voiced(raw, thresh=0.55)
                # Require >= 4s of speech and >= 35% voiced ratio (filters out pure music/guitar memos)
                if len(voiced) >= SR * 4 and (len(voiced) / max(1, len(raw))) >= 0.35:
                    picked.append((f, normalize_rms(voiced)))
            except Exception:
                continue
        return picked

    enroll_memos = load_speech_memos(enroll_days, max_files=14)
    eval_memos = load_speech_memos(eval_days, max_files=32)
    print(f"Selected speech memos: {len(enroll_memos)} enroll, {len(eval_memos)} held-out eval")

    # Save enrollment clips (both clean and room-reverbed so we can test room-matched enrollment)
    e_idx = 0
    for src_f, voiced in enroll_memos:
        for seg_i in range(3):
            dur = int(rng.uniform(2.5, 3.5) * SR)
            if len(voiced) < dur:
                continue
            s = int(rng.integers(0, len(voiced) - dur + 1))
            seg = normalize_rms(voiced[s : s + dur])
            save_clip(
                f"enroll_clean/aryan_e_{e_idx:03d}.wav", seg,
                {"split": "enroll_clean", "label": 1, "source": src_f.name, "condition": "clean", "bucket": "2.0-4.0s"},
                manifest,
            )
            seg_room = apply_far_field_room(seg, rng)
            save_clip(
                f"enroll_room/aryan_er_{e_idx:03d}.wav", seg_room,
                {"split": "enroll_room", "label": 1, "source": src_f.name, "condition": "far_field", "bucket": "2.0-4.0s"},
                manifest,
            )
            e_idx += 1

    # ------------------------------------------------------------------
    # 2. LibriSpeech test-clean (40 real human speakers: 20 cohort, 20 unseen test)
    # ------------------------------------------------------------------
    if not LIBRI_DIR.exists():
        raise SystemExit(f"LibriSpeech not found at {LIBRI_DIR}")
    spk_dirs = sorted([d for d in LIBRI_DIR.iterdir() if d.is_dir()])
    rng.shuffle(spk_dirs)
    cohort_spks = spk_dirs[:20]
    test_spks = spk_dirs[20:]
    print(f"LibriSpeech speakers: {len(cohort_spks)} AS-Norm cohort, {len(test_spks)} unseen test negatives")

    interferer_pool: list[np.ndarray] = []

    # Build AS-Norm cohort (10 clips per speaker = 200 clips, mix of clean & far-field, varied lengths)
    c_idx = 0
    for spk in cohort_spks:
        flacs = sorted(spk.rglob("*.flac"))
        rng.shuffle(flacs)
        added = 0
        for fl in flacs:
            if added >= 10:
                break
            raw = decode_16k_mono(fl)
            voiced = vad.extract_voiced(raw, thresh=0.5)
            if len(voiced) < int(1.0 * SR):
                continue
            dur = min(len(voiced), int(rng.uniform(1.0, 3.5) * SR))
            s = int(rng.integers(0, max(1, len(voiced) - dur + 1)))
            seg = normalize_rms(voiced[s : s + dur])
            if added % 2 == 1:
                seg = apply_far_field_room(seg, rng)
            save_clip(
                f"cohort/libri_{spk.name}_{c_idx:04d}.wav", seg,
                {"split": "cohort", "label": 0, "speaker": f"libri_{spk.name}", "condition": "mixed", "bucket": "mixed"},
                manifest,
            )
            c_idx += 1
            added += 1

    # Build Test Human Negatives (unseen 20 speakers, clean + far-field across all 3 duration buckets)
    n_idx = 0
    for spk in test_spks:
        flacs = sorted(spk.rglob("*.flac"))
        rng.shuffle(flacs)
        concat_parts = []
        for fl in flacs[:8]:
            raw = decode_16k_mono(fl)
            v = vad.extract_voiced(raw, thresh=0.5)
            if len(v) >= SR:
                concat_parts.append(normalize_rms(v))
        if not concat_parts:
            continue
        spk_voiced = np.concatenate(concat_parts)
        interferer_pool.append(spk_voiced)
        # 2 clean + 2 far-field per bucket per speaker -> ~240 clean + ~240 far-field unseen human negatives
        for cond in ("clean", "far_field"):
            slices = slice_buckets(spk_voiced, rng, {"0.5-1.2s": 2, "1.2-2.0s": 2, "2.0-4.0s": 2})
            for bucket, seg in slices:
                audio = apply_far_field_room(seg, rng) if cond == "far_field" else seg
                save_clip(
                    f"test_neg_human/libri_{spk.name}_{cond}_{n_idx:04d}.wav", audio,
                    {"split": "test", "label": 0, "category": "human_other", "speaker": f"libri_{spk.name}",
                     "condition": cond, "bucket": bucket},
                    manifest,
                )
                n_idx += 1

    # ------------------------------------------------------------------
    # 3. Held-out Aryan Positives (clean, far_field, barge_in_overlap)
    # ------------------------------------------------------------------
    p_idx = 0
    for src_f, voiced in eval_memos:
        for cond in ("clean", "far_field", "barge_in"):
            slices = slice_buckets(voiced, rng, {"0.5-1.2s": 2, "1.2-2.0s": 2, "2.0-4.0s": 2})
            for bucket, seg in slices:
                if cond == "clean":
                    audio = seg
                elif cond == "far_field":
                    audio = apply_far_field_room(seg, rng)
                else:
                    ff = apply_far_field_room(seg, rng)
                    bg = interferer_pool[int(rng.integers(0, len(interferer_pool)))]
                    audio = mix_barge_in(ff, bg, rng, snr_db=float(rng.uniform(7.5, 12.0)))
                save_clip(
                    f"test_pos/aryan_{cond}_{p_idx:04d}.wav", audio,
                    {"split": "test", "label": 1, "category": "owner", "speaker": "aryan",
                     "source": src_f.name, "condition": cond, "bucket": bucket},
                    manifest,
                )
                p_idx += 1

    # ------------------------------------------------------------------
    # 4. TTS / Media Hard Negatives (macOS voices, incl. Indian-English male `Aman`)
    # ------------------------------------------------------------------
    tts_phrases = [
        ("0.5-1.2s", "Yeah, stop."),
        ("0.5-1.2s", "Hey, are you there?"),
        ("0.5-1.2s", "Okay, got it."),
        ("1.2-2.0s", "What happened to the speaker volume?"),
        ("1.2-2.0s", "Today's video is brought to you by our sponsor."),
        ("2.0-4.0s", "Hey everyone, welcome back to the channel. Let's talk about the new chip architecture today."),
        ("2.0-4.0s", "Please check the status of the memory audit and lower the speaker volume right now."),
    ]
    # Split voices: 4 for cohort, 8 for unseen test
    cohort_voices = ["Albert", "Karen", "Moira", "Grandpa (English (US))"]
    test_voices = ["Aman", "Daniel", "Eddy (English (US))", "Fred", "Samantha", "Flo (English (US))", "Junior", "Eddy (English (UK))"]
    for v in cohort_voices:
        for bkt, txt in tts_phrases[:5]:
            x = synth_say(v, txt)
            if x is None or len(x) < int(0.45 * SR):
                continue
            x = normalize_rms(x)
            save_clip(
                f"cohort/tts_{v.replace(' ', '_')}_{c_idx:04d}.wav", apply_far_field_room(x, rng),
                {"split": "cohort", "label": 0, "speaker": f"tts_{v}", "condition": "far_field", "bucket": bkt},
                manifest,
            )
            c_idx += 1

    t_idx = 0
    for v in test_voices:
        for bkt, txt in tts_phrases:
            x = synth_say(v, txt)
            if x is None or len(x) < int(0.45 * SR):
                continue
            x = normalize_rms(x)
            for cond in ("clean", "far_field"):
                audio = apply_far_field_room(x, rng) if cond == "far_field" else x
                save_clip(
                    f"test_neg_tts/tts_{v.replace(' ', '_')}_{cond}_{t_idx:04d}.wav", audio,
                    {"split": "test", "label": 0, "category": "tts_media", "speaker": f"tts_{v}",
                     "condition": cond, "bucket": bkt},
                    manifest,
                )
                t_idx += 1

    # Save manifest
    manifest_path = DATASET_DIR / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    by_split: dict[str, int] = {}
    for m in manifest:
        k = f"{m['split']}:{m.get('category', m['label'])}"
        by_split[k] = by_split.get(k, 0) + 1
    print(f"\nSaved {len(manifest)} clips to {manifest_path}")
    for k, v in sorted(by_split.items()):
        print(f"  {k:28s}: {v}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
