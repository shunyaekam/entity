#!/usr/bin/env python3
"""
Automated replay & evaluation harness for the `entity-face` -> `entity-cos` voice pipeline.

Measures across VAD -> Smart Turn v3.2 -> CAM++ -> STT (Parakeet / Phonon-2.5):
  1. Clean utterance capture & Word Error Rate (WER) + first-word onset retention
  2. Soft-onset / low-amplitude start capture (tests pre-roll buffer + VAD onset)
  3. Mid-utterance TTS collision (proactive TTS firing while user is already speaking —
     reproduces the exact "or you know my speaker." mid-turn wipeout bug)
  4. Barge-in capture (TTS already playing when user starts speaking — measures
     barge-in latency, first-word retention, and WER)
  5. Short utterance capture ("Yeah.", "Stop.", "Hey, are you there?")
  6. CAM++ speaker verification score distribution (synthetic non-owner rejection
     + optional owner WAVs)

Usage:
  python3 scripts/voice_pipeline_eval.py [--face PATH] [--stt phonon25] [--json OUT.json]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import wave
from pathlib import Path
from typing import Any

DEFAULT_FACE = Path.home() / ".cache/entity-face-swift/build/release/entity-face"
DEFAULT_VOICEPRINT = Path.home() / ".entity/cos/voiceprint.json"


def normalize_words(text: str) -> list[str]:
    t = re.sub(r"[^a-z0-9\s']", " ", text.lower())
    return [w for w in t.split() if w]


def word_error_rate(ref: str, hyp: str) -> float:
    r = normalize_words(ref)
    h = normalize_words(hyp)
    if not r:
        return 0.0 if not h else 1.0
    d = [[0] * (len(h) + 1) for _ in range(len(r) + 1)]
    for i in range(len(r) + 1):
        d[i][0] = i
    for j in range(len(h) + 1):
        d[0][j] = j
    for i in range(1, len(r) + 1):
        for j in range(1, len(h) + 1):
            cost = 0 if r[i - 1] == h[j - 1] else 1
            d[i][j] = min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost)
    return d[len(r)][len(h)] / len(r)


def first_word_retained(ref: str, hyp: str) -> bool:
    r = normalize_words(ref)
    h = normalize_words(hyp)
    if not r:
        return True
    if not h:
        return False
    # Check if the first word of ref appears in the first 2 words of hyp
    return r[0] in h[:2]


def synth_say_wav(text: str, out_wav: Path, voice: str = "Samantha", gain: float = 1.0, fade_in_ms: int = 0) -> None:
    tmp = out_wav.with_suffix(".raw.wav")
    subprocess.run(
        ["say", "-v", voice, "--data-format=LEI16@16000", "-o", str(tmp), text],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    if gain == 1.0 and fade_in_ms == 0:
        tmp.replace(out_wav)
        return
    import array

    with wave.open(str(tmp), "rb") as w:
        params = w.getparams()
        samples = array.array("h")
        samples.frombytes(w.readframes(w.getnframes()))
    sr = params.framerate
    fade_samples = int(sr * fade_in_ms / 1000.0)
    # Find first voiced sample to apply fade-in right at speech onset
    first_voiced = 0
    for i, s in enumerate(samples):
        if abs(s) > 300:
            first_voiced = i
            break
    for i in range(len(samples)):
        g = gain
        if fade_samples > 0 and i >= first_voiced and i < first_voiced + fade_samples:
            g *= 0.15 + 0.85 * ((i - first_voiced) / fade_samples)
        v = int(samples[i] * g)
        samples[i] = max(-32768, min(32767, v))
    with wave.open(str(out_wav), "wb") as w:
        w.setparams(params)
        w.writeframes(samples.tobytes())
    tmp.unlink(missing_ok=True)


def run_face_test(
    face_bin: Path,
    wavs: list[Path],
    stt: str = "phonon25",
    extra_args: list[str] | None = None,
    stdin_script: list[tuple[float, str]] | None = None,
    timeout_s: float = 45.0,
) -> dict[str, Any]:
    cmd = [
        str(face_bin),
        "--stt", stt,
        "--no-speaker-verify",
        "--no-talker",
        "--ack-after", "0",
        "--gap", "2.5",
        "--metrics",
    ]
    for w in wavs:
        cmd.extend(["--test-wav", str(w)])
    if extra_args:
        cmd.extend(extra_args)

    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.PIPE if stdin_script else subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if stdin_script and proc.stdin:
        t0 = time.monotonic()
        for delay_s, line in stdin_script:
            wait = delay_s - (time.monotonic() - t0)
            if wait > 0:
                time.sleep(wait)
            try:
                proc.stdin.write(line + "\n")
                proc.stdin.flush()
            except BrokenPipeError:
                break
        try:
            proc.stdin.close()
        except Exception:
            pass
        proc.stdin = None

    stdout, stderr = proc.communicate(timeout=timeout_s)
    events = []
    for line in stdout.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except Exception:
                pass
    metrics = {}
    m = re.search(r"(\{\n.*?\n\})", stderr, re.S)
    if m:
        try:
            metrics = json.loads(m.group(1))
        except Exception:
            pass
    said = [e["body"]["text"] for e in events if e.get("kind") == "you.said"]
    barged = [e for e in events if e.get("kind") == "you.barged"]
    return {
        "returncode": proc.returncode,
        "said": said,
        "barged": len(barged),
        "metrics": metrics,
        "stderr_tail": "\n".join(stderr.splitlines()[-15:]),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Voice pipeline automated replay & eval harness")
    ap.add_argument("--face", type=Path, default=DEFAULT_FACE, help="Path to entity-face binary")
    ap.add_argument("--stt", default="phonon25", help="STT model variant (default: phonon25)")
    ap.add_argument("--voiceprint", type=Path, default=DEFAULT_VOICEPRINT)
    ap.add_argument("--json", type=Path, default=None, help="Write JSON report to path")
    args = ap.parse_args()

    if not args.face.exists():
        print(f"ERROR: entity-face binary not found at {args.face}", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="voice-eval-") as td:
        d = Path(td)
        cases = [
            ("clean_short", "What time is it right now?", 1.0, 0),
            ("clean_medium", "Please check the status of the memory audit and lower the speaker volume.", 1.0, 0),
            ("soft_onset", "First can you lower the volume on my speaker please.", 0.35, 350),
            ("plosive_onset", "Turn the volume of the speaker up, not the MacBook.", 0.7, 150),
            ("short_ack", "Yeah, fix it.", 0.8, 0),
        ]
        wav_map: dict[str, Path] = {}
        ref_map: dict[str, str] = {}
        for name, text, gain, fade in cases:
            p = d / f"{name}.wav"
            synth_say_wav(text, p, gain=gain, fade_in_ms=fade)
            wav_map[name] = p
            ref_map[name] = text

        results: dict[str, Any] = {"face": str(args.face), "stt": args.stt, "tests": {}}

        # 1. Batch clean + soft-onset + plosive + short utterances
        ordered_names = [c[0] for c in cases]
        res_batch = run_face_test(
            args.face,
            [wav_map[n] for n in ordered_names],
            stt=args.stt,
            extra_args=["--fast", "--out-wav", str(d / "batch-out.wav")],
        )
        batch_rows = []
        for idx, name in enumerate(ordered_names):
            ref = ref_map[name]
            hyp = res_batch["said"][idx] if idx < len(res_batch["said"]) else ""
            batch_rows.append({
                "name": name,
                "ref": ref,
                "hyp": hyp,
                "wer": round(word_error_rate(ref, hyp), 3),
                "first_word_ok": first_word_retained(ref, hyp),
            })
        results["tests"]["capture_accuracy"] = {
            "rows": batch_rows,
            "avg_wer": round(sum(r["wer"] for r in batch_rows) / len(batch_rows), 3),
            "onset_retention_rate": round(sum(1 for r in batch_rows if r["first_word_ok"]) / len(batch_rows), 3),
            "utterances_expected": len(ordered_names),
            "utterances_captured": len(res_batch["said"]),
        }

        # 2. Barge-in test: TTS is already speaking when user starts
        barge_ref = "Turn the volume of the speaker up, not the MacBook."
        res_barge = run_face_test(
            args.face,
            [wav_map["plosive_onset"]],
            stt=args.stt,
            extra_args=[
                "--say-first",
                "Here is a long status update about your memory audit and your calendar reminders for today.",
                "--out-wav", str(d / "barge-out.wav"),
            ],
        )
        barge_hyp = " ".join(res_barge["said"])
        results["tests"]["barge_in"] = {
            "ref": barge_ref,
            "hyp": barge_hyp,
            "barged": res_barge["barged"] > 0,
            "barge_in_ms": res_barge["metrics"].get("barge_in_ms", []),
            "wer": round(word_error_rate(barge_ref, barge_hyp), 3),
            "first_word_ok": first_word_retained(barge_ref, barge_hyp),
        }

        # 3. Mid-utterance TTS collision test: user is ALREADY speaking when proactive TTS fires
        coll_ref = "Please check the status of the memory audit and lower the speaker volume."
        res_coll = run_face_test(
            args.face,
            [wav_map["clean_medium"]],
            stt=args.stt,
            extra_args=["--out-wav", str(d / "coll-out.wav")],
            stdin_script=[
                (1.2, json.dumps({"say": "Quick heads up: three PM snack time in five minutes."})),
            ],
        )
        coll_hyp = " ".join(res_coll["said"])
        results["tests"]["mid_utterance_tts_collision"] = {
            "ref": coll_ref,
            "hyp": coll_hyp,
            "wer": round(word_error_rate(coll_ref, coll_hyp), 3),
            "first_word_ok": first_word_retained(coll_ref, coll_hyp),
        }

        # 4. Low-SNR / faint background noise rejection test (must produce 0 hallucinations)
        faint_wav = d / "faint_bg_noise.wav"
        synth_say_wav("This is very faint distant background chatter.", faint_wav, gain=0.01)
        res_noise = run_face_test(
            args.face,
            [faint_wav],
            stt=args.stt,
            extra_args=["--fast", "--out-wav", str(d / "noise-out.wav")],
        )
        results["tests"]["low_snr_rejection"] = {
            "said": res_noise["said"],
            "hallucinations": len(res_noise["said"]),
            "passed": len(res_noise["said"]) == 0,
        }

        # 5. Speaker verification check (non-owner synthetic voice must be rejected)
        if args.voiceprint.exists():
            sv_proc = subprocess.run(
                [
                    str(args.face),
                    "--voiceprint", str(args.voiceprint),
                    "--verify-wav", str(wav_map["clean_medium"]),
                ],
                capture_output=True,
                text=True,
                timeout=20,
            )
            results["tests"]["speaker_verify_non_owner"] = {
                "output": sv_proc.stdout.strip(),
                "rejected": "[REJECT" in sv_proc.stdout,
            }

    # Print concise summary table
    print("\n=== Voice Pipeline Eval Summary ===")
    cap = results["tests"]["capture_accuracy"]
    print(f"Capture: {cap['utterances_captured']}/{cap['utterances_expected']} utterances | avg WER={cap['avg_wer']:.3f} | onset_retention={cap['onset_retention_rate']*100:.0f}%")
    for r in cap["rows"]:
        mark = "OK" if r["first_word_ok"] and r["wer"] <= 0.2 else "WARN"
        print(f"  [{mark:4s}] {r['name']:14s} WER={r['wer']:.2f} onset={'Y' if r['first_word_ok'] else 'N'} | hyp={r['hyp']!r}")
    bi = results["tests"]["barge_in"]
    print(f"Barge-in: barged={bi['barged']} ms={bi['barge_in_ms']} WER={bi['wer']:.2f} onset={'Y' if bi['first_word_ok'] else 'N'} | hyp={bi['hyp']!r}")
    co = results["tests"]["mid_utterance_tts_collision"]
    print(f"Mid-utt TTS collision: WER={co['wer']:.2f} onset={'Y' if co['first_word_ok'] else 'N'} | hyp={co['hyp']!r}")
    ln = results["tests"]["low_snr_rejection"]
    print(f"Low-SNR bg rejection: passed={ln['passed']} hallucinations={ln['hallucinations']} | said={ln['said']}")
    if "speaker_verify_non_owner" in results["tests"]:
        sv = results["tests"]["speaker_verify_non_owner"]
        print(f"Non-owner SV: rejected={sv['rejected']} | {sv['output']}")

    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
