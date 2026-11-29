"""face: the fast loop. mic -> VAD -> STT -> you.said ; say -> TTS -> speakers ; barge-in.

    uv run face                          # mic in, events to stdout, `say` lines from stdin
    uv run face --inbox events.jsonl --say mind.jsonl
    uv run face --no-mic                 # mouth only: speak `say` lines, never open the mic
    uv run face --test-wav a.wav --test-wav b.wav --out-wav tts.wav --metrics
"""
from __future__ import annotations

import argparse
import json
import os
import queue
import resource
import sys
import tempfile
import threading
import time

import numpy as np

from .parts import BLOCK, SR, Segmenter, Sink, Speaker, Stt, Tts, Vad, event, parse_say


def log(msg: str):
    print(f"face: {msg}", file=sys.stderr, flush=True)


def load_wav(path: str) -> np.ndarray:
    import soundfile as sf

    a, sr = sf.read(path, dtype="float32", always_2d=True)
    a = a.mean(axis=1)
    if sr != SR:  # linear resample is enough for speech into a 16 kHz model
        n = int(len(a) * SR / sr)
        a = np.interp(np.linspace(0, len(a) - 1, n), np.arange(len(a)), a).astype(np.float32)
    return a


def wav_blocks(paths: list[str], pace: bool, truth: dict, gap_s=2.5):
    """Feed files as if they came from the mic: 32 ms blocks, real-time paced.

    truth["end"] is set to the wall time at which the last voiced sample of
    each file was fed: the ground-truth end of speech for latency numbers.
    """
    silence = np.zeros(int(gap_s * SR), np.float32)
    parts, starts, ends, n = [], set(), set(), 0
    for p in paths:
        w = load_wav(p)
        voiced = np.flatnonzero(np.abs(w) > 0.01)
        last = n + SR // 2 + (voiced[-1] if len(voiced) else 0)
        ends.add(last // BLOCK)
        if len(voiced):
            starts.add((n + SR // 2 + voiced[0]) // BLOCK)
        parts += [silence[: SR // 2], w, silence]
        n += SR // 2 + len(w) + len(silence)
    audio = np.concatenate(parts)
    t0 = time.perf_counter()
    for i in range(0, len(audio) - BLOCK + 1, BLOCK):
        if pace:
            wait = t0 + i / SR - time.perf_counter()
            if wait > 0:
                time.sleep(wait)
        if i // BLOCK in starts:
            truth["start"] = time.perf_counter()
        if i // BLOCK in ends:
            truth["end"] = time.perf_counter()  # a mic hands over a block when it ends
        yield audio[i : i + BLOCK]


def mic_blocks():
    import sounddevice as sd

    q: queue.Queue = queue.Queue()
    with sd.InputStream(samplerate=SR, channels=1, dtype="float32", blocksize=BLOCK, callback=lambda d, *_: q.put(d[:, 0].copy())):
        log("listening (Ctrl-C to stop)")
        while True:
            yield q.get()


class Out:
    """you.said lines go to stdout, or are appended to an inbox file."""

    def __init__(self, inbox: str | None):
        self.f = open(inbox, "a", buffering=1) if inbox else sys.stdout
        self.lock = threading.Lock()

    def write(self, line: str):
        with self.lock:
            self.f.write(line + "\n")
            self.f.flush()


def no_mic_blocks():
    """No ear: the mic is never opened; the mouth still speaks."""
    log("mic off (--no-mic): speaking only")
    while True:
        time.sleep(3600)
        yield from ()


def read_says(src, speaker: Speaker, state: dict):
    for line in src:
        text = parse_say(line)
        if text:
            state["last_say"] = time.perf_counter()
            speaker.say(text)


def tail(path: str):
    with open(path, "a+") as f:
        f.seek(0, os.SEEK_END)
        while True:
            line = f.readline()
            if line:
                yield line
            else:
                time.sleep(0.05)


def main():
    ap = argparse.ArgumentParser(prog="face", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--inbox", help="append you.said events to this JSONL file (default: stdout)")
    ap.add_argument("--say", help="read say lines from this file (tailed); default: stdin")
    ap.add_argument("--no-mic", action="store_true", help="never open the mic; only speak say lines")
    ap.add_argument("--test-wav", action="append", help="run on these audio files instead of the mic")
    ap.add_argument("--out-wav", help="write speech to this WAV instead of the speakers (default in --test-wav mode)")
    ap.add_argument("--say-first", help="--test-wav: start saying this before the audio, to test barge-in")
    ap.add_argument("--fast", action="store_true", help="--test-wav: do not pace audio in real time")
    ap.add_argument("--stt", choices=["batch", "stream"], default="batch")
    ap.add_argument("--end-ms", type=int, default=320, help="silence that ends a turn (default 320)")
    ap.add_argument("--barge-on", type=float, default=0.7, help="VAD threshold to start speech while speaking")
    ap.add_argument("--ack-after", type=float, default=1.2, help="say --ack if the mind is silent this long (0 = off)")
    ap.add_argument("--ack", default="One sec.")
    ap.add_argument("--voice", default="af_heart")
    ap.add_argument("--node", default=os.environ.get("ENTITY_NODE", "mac"))
    ap.add_argument("--metrics", action="store_true", help="print a JSON summary to stderr at the end")
    a = ap.parse_args()

    test = bool(a.test_wav)
    out_wav = a.out_wav or (os.path.join(tempfile.gettempdir(), "face-tts.wav") if test else None)
    t = time.perf_counter()
    out = Out(a.inbox)
    state = {"last_say": 0.0, "heard": 0.0, "acked": True}
    stats = {"stt_total_ms": [], "stt_compute_ms": [], "said": []}
    jobs: queue.Queue = queue.Queue()
    ready = threading.Event()

    def stt_worker():
        # MLX streams belong to one thread, so the model is built and used here.
        stt = Stt(a.stt)
        ready.set()
        barge = False
        while True:
            kind, x = jobs.get()
            try:
                if kind == "start":
                    stt.begin()
                    barge = x
                elif kind == "audio":
                    stt.feed(x)
                elif kind == "end":
                    t_end_speech, t_detect, dur = x
                    text = stt.finish()
                    now = time.perf_counter()
                    total, compute = (now - t_end_speech) * 1000, (now - t_detect) * 1000
                    if text:
                        body = {"text": text, "audio_ms": round(dur * 1000), "latency_ms": round(total)}
                        if barge:
                            body["barge_in"] = True
                        out.write(event("you.said", body, a.node))
                        state.update(heard=now, acked=False)
                    stats["stt_total_ms"].append(total)
                    stats["stt_compute_ms"].append(compute)
                    stats["said"].append(text)
                    log(f"heard {text!r}  end-of-speech->text {total:.0f} ms (stt {compute:.0f} ms)")
            except Exception as e:  # never let one bad turn kill the ear
                log(f"stt error: {e!r}")
            finally:
                jobs.task_done()

    threading.Thread(target=stt_worker, daemon=True).start()
    vad, seg = Vad(), Segmenter(end_ms=a.end_ms)
    tts = Tts(a.voice)
    sink = Sink(out_wav)
    speaker = Speaker(tts, sink, log)
    if a.ack_after:
        speaker.prepare(a.ack)
    ready.wait()
    log(f"ready in {time.perf_counter() - t:.1f} s  (stt={a.stt}, tts -> {out_wav or 'speakers'})")

    src = tail(a.say) if a.say else (sys.stdin if not (test and sys.stdin.isatty()) else [])

    def says():
        read_says(src, speaker, state)
        if src is sys.stdin and not test:  # the parent (entity run) is gone: so is the face
            log("stdin closed, exiting")
            os._exit(0)

    threading.Thread(target=says, daemon=True).start()


    def acker():  # the fast loop's "one sec" while the slow mind thinks
        while True:
            time.sleep(0.05)
            if not state["acked"] and time.perf_counter() - state["heard"] > a.ack_after:
                state["acked"] = True
                if state["last_say"] < state["heard"] and not speaker.speaking():
                    speaker.say(a.ack)

    if a.ack_after:
        threading.Thread(target=acker, daemon=True).start()

    if test and a.say_first:
        speaker.say(a.say_first)
        time.sleep(0.4)

    truth: dict = {}
    blocks = wav_blocks(a.test_wav, not a.fast, truth) if test else (no_mic_blocks() if a.no_mic else mic_blocks())
    vad_ms, t_start, barge_ms = [], 0.0, []
    try:
        for b in blocks:
            t0 = time.perf_counter()
            p = vad(b)
            vad_ms.append((time.perf_counter() - t0) * 1000)
            talking = speaker.speaking()
            r = seg.push(b, p, on=a.barge_on if talking else None)
            if not r:
                continue
            kind, x = r
            if kind == "start":
                t_start = time.perf_counter()
                barge = talking and speaker.stop()
                if barge:
                    ts = truth.get("start")
                    ms = (t_start - ts) * 1000 if ts and t_start - ts < 2 else (len(x) and seg.start_n * BLOCK / SR * 1000)
                    barge_ms.append(ms)
                    log(f"barge-in: stopped speaking {ms:.0f} ms after speech began")
                jobs.put(("start", barge))
                for pb in x:
                    jobs.put(("audio", pb))
            elif kind == "speech":
                jobs.put(("audio", x))
            else:  # end: the last x blocks were silence
                now = time.perf_counter()
                # end of speech: ground truth from the file, else the last voiced VAD block
                te = truth.get("end")
                t_end = te if te and te > t_start else now - x * BLOCK / SR
                jobs.put(("end", (t_end, now, t_end - t_start)))
    except KeyboardInterrupt:
        pass

    # let the last turn finish (and any speech drain) before reporting
    deadline = time.perf_counter() + 10
    while time.perf_counter() < deadline and (jobs.unfinished_tasks or speaker.speaking()):
        time.sleep(0.05)
    time.sleep(0.3)
    sink.save()

    if a.metrics:
        import mlx.core as mx

        peak = getattr(mx, "get_peak_memory", None) or mx.metal.get_peak_memory
        med = lambda v: round(float(np.median(v)), 1) if v else None
        m = {
            "utterances": len(stats["said"]),
            "said": stats["said"],
            "stt": a.stt,
            "end_ms": a.end_ms,
            "stt_end_of_speech_to_text_ms": [round(v) for v in stats["stt_total_ms"]],
            "stt_compute_ms": [round(v) for v in stats["stt_compute_ms"]],
            "stt_compute_ms_median": med(stats["stt_compute_ms"]),
            "tts_first_audio_ms": [round(v) for v in speaker.ttfa],
            "vad_ms_per_block_median": med(vad_ms),
            "barge_in_ms": [round(v) for v in barge_ms],
            "peak_rss_mb": round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 2**20),
            "peak_mlx_mb": round(peak() / 2**20),
            "tts_wav": out_wav,
        }
        print(json.dumps(m, indent=1), file=sys.stderr)


if __name__ == "__main__":
    main()
