"""The four parts of the fast loop: VAD, STT, TTS, and the event line."""
from __future__ import annotations

import json
import os
import re
import secrets
import threading
import time
from datetime import datetime, timezone

import numpy as np

from . import models

SR = 16000  # mic / STT / VAD rate
BLOCK = 512  # 32 ms, the block size Silero wants at 16 kHz


# ---------------------------------------------------------------- events

_B32 = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"


def ulid() -> str:
    n = (int(time.time() * 1000) << 80) | secrets.randbits(80)
    return "".join(_B32[(n >> (5 * i)) & 31] for i in reversed(range(26)))


def event(kind: str, body: dict, node: str) -> str:
    """One proto::Event as a JSON line (see docs/contracts.md)."""
    t = datetime.now(timezone.utc).isoformat(timespec="microseconds").replace("+00:00", "Z")
    return json.dumps(
        {"id": ulid(), "time": t, "node": node, "source": "face", "kind": kind, "body": body},
        ensure_ascii=False,
    )


def parse_say(line: str) -> str | None:
    """Accept a proto Event (mind.said / say), {"say": ...}, {"text": ...} or plain text."""
    line = line.strip()
    if not line:
        return None
    if line[0] != "{":
        return line
    try:
        o = json.loads(line)
    except ValueError:
        return line
    if "kind" in o:  # a proto::Event
        if o["kind"] not in ("mind.said", "say", "face.say"):
            return None
        o = o.get("body") or {}
        if isinstance(o, str):
            return o
    for k in ("say", "text"):
        if isinstance(o.get(k), str):
            return o[k]
    return None


# ---------------------------------------------------------------- VAD


class Vad:
    """Silero VAD v6 (ONNX, 2 MB, <1 ms per 32 ms block on one CPU core)."""

    def __init__(self):
        import onnxruntime as rt

        o = rt.SessionOptions()
        o.intra_op_num_threads = o.inter_op_num_threads = 1
        self.s = rt.InferenceSession(str(models.path("silero_vad.onnx")), o, providers=["CPUExecutionProvider"])
        self.reset()

    def reset(self):
        self.state = np.zeros((2, 1, 128), np.float32)
        self.ctx = np.zeros(64, np.float32)

    def __call__(self, block: np.ndarray) -> float:
        x = np.concatenate([self.ctx, block])[None, :]
        out, self.state = self.s.run(None, {"input": x, "state": self.state, "sr": np.array(SR, np.int64)})
        self.ctx = block[-64:]
        return float(out[0, 0])


class Segmenter:
    """Turns VAD probabilities into speech start / end. Hysteresis + hangover."""

    def __init__(self, on=0.5, off=0.35, start_ms=96, end_ms=320, preroll_ms=320):
        self.on, self.off = on, off
        self.start_n = max(1, start_ms * SR // 1000 // BLOCK)
        self.end_n = max(1, end_ms * SR // 1000 // BLOCK)
        self.pre_n = preroll_ms * SR // 1000 // BLOCK
        self.speaking = False
        self.run = 0  # consecutive blocks agreeing with a change
        self.pre: list[np.ndarray] = []

    def push(self, block: np.ndarray, p: float, on: float | None = None):
        """Returns ("start", preroll_blocks) | ("speech", block) | ("end", trailing_silence_blocks) | None."""
        on = self.on if on is None else on
        if not self.speaking:
            self.pre = (self.pre + [block])[-self.pre_n - self.start_n :]
            self.run = self.run + 1 if p >= on else 0
            if self.run >= self.start_n:
                self.speaking, self.run = True, 0
                pre, self.pre = self.pre, []
                return "start", pre
            return None
        self.run = self.run + 1 if p < self.off else 0
        if self.run >= self.end_n:
            self.speaking, n, self.run = False, self.run, 0
            return "end", n
        return "speech", block


# ---------------------------------------------------------------- STT


class Stt:
    """NVIDIA Parakeet TDT 0.6B v3 on MLX (parakeet-mlx).

    mode "stream": audio is fed while the user talks (local attention), so at
    end of speech only the last chunk is left to encode.
    mode "batch": the whole utterance is encoded once at end of speech
    (full attention, best accuracy). Utterances are short, so this is fast too.
    """

    def __init__(self, mode="batch"):
        import mlx.core as mx
        from parakeet_mlx import from_pretrained

        self.mx, self.mode = mx, mode
        self.model = from_pretrained(models.STT_MODEL)
        self.stream = None
        self.buf: list[np.ndarray] = []
        self.pending = 0
        self.warm()

    def warm(self):
        self.begin()
        for _ in range(3):
            self.feed(np.zeros(SR, np.float32) + 1e-4 * np.random.randn(SR).astype(np.float32))
        self.finish()

    def begin(self):
        self.buf, self.pending = [], 0
        if self.mode == "stream":
            self.stream = self.model.transcribe_stream(context_size=(256, 256))
            self.stream.__enter__()

    def feed(self, audio: np.ndarray):
        self.buf.append(audio)
        self.pending += len(audio)
        if self.mode == "stream" and self.pending >= SR // 4:  # encode every 250 ms
            self.stream.add_audio(self.mx.array(np.concatenate(self.buf)))
            self.buf, self.pending = [], 0

    def finish(self) -> str:
        mx = self.mx
        if self.mode == "stream":
            if self.buf:
                self.stream.add_audio(mx.array(np.concatenate(self.buf)))
            text = self.stream.result.text
            self.stream.__exit__(None, None, None)
            self.stream = None
        else:
            from parakeet_mlx.audio import get_logmel

            audio = mx.array(np.concatenate(self.buf)) if self.buf else mx.zeros(SR // 10)
            mel = get_logmel(audio, self.model.preprocessor_config)
            text = self.model.generate(mel)[0].text
        self.buf, self.pending = [], 0
        return text.strip()


# ---------------------------------------------------------------- TTS

TTS_SR = 24000
_SENT = re.compile(r"(?<=[.!?;:])\s+|\n+")


def sentences(text: str) -> list[str]:
    """Split so the first audio comes from a short first piece."""
    out = []
    for s in _SENT.split(text.strip()):
        s = s.strip()
        if not s:
            continue
        # a long first sentence: cut at the first comma to start sooner
        if not out and len(s) > 80 and "," in s[:80]:
            a, b = s.split(",", 1)
            out += [a + ",", b.strip()]
        else:
            out.append(s)
    return out


class Tts:
    """Kokoro-82M (Apache-2.0) via kokoro-onnx, int8, CPU."""

    def __init__(self, voice="af_heart", speed=1.0):
        from kokoro_onnx import Kokoro

        self.k = Kokoro(str(models.path("kokoro-v1.0.int8.onnx")), str(models.path("voices-v1.0.bin")))
        self.voice, self.speed = voice, speed
        self.k.create("Hi.", voice=self.voice, speed=self.speed)  # warm up

    def synth(self, text: str) -> np.ndarray:
        a, sr = self.k.create(text, voice=self.voice, speed=self.speed)
        assert sr == TTS_SR
        return a.astype(np.float32)


class Sink:
    """Where speech goes: the speakers, or a WAV file played in simulated real time.

    Both consume audio at real-time rate, so barge-in cuts a file exactly
    where it would cut the speakers.
    """

    def __init__(self, wav_path: str | None = None):
        self.lock = threading.Lock()
        self.chunks: list[np.ndarray] = []
        self.pos = 0
        self.wav_path = wav_path
        self.written: list[np.ndarray] = []
        if wav_path:
            threading.Thread(target=self._virtual, daemon=True).start()
        else:
            import sounddevice as sd

            self.out = sd.OutputStream(samplerate=TTS_SR, channels=1, dtype="float32", blocksize=480, callback=self._cb)
            self.out.start()

    def put(self, audio: np.ndarray):
        with self.lock:
            self.chunks.append(audio)

    def clear(self):
        with self.lock:
            self.chunks, self.pos = [], 0

    def busy(self) -> bool:
        with self.lock:
            return bool(self.chunks)

    def _take(self, n: int) -> np.ndarray:
        out = np.zeros(n, np.float32)
        i = 0
        with self.lock:
            while i < n and self.chunks:
                c = self.chunks[0][self.pos :]
                k = min(n - i, len(c))
                out[i : i + k] = c[:k]
                i += k
                self.pos += k
                if self.pos >= len(self.chunks[0]):
                    self.chunks.pop(0)
                    self.pos = 0
        return out, i

    def _cb(self, outdata, frames, _t, _s):
        outdata[:, 0] = self._take(frames)[0]

    def _virtual(self):
        n = TTS_SR // 50  # 20 ms
        while True:
            a, got = self._take(n)
            if got:
                self.written.append(a[:got])
            time.sleep(n / TTS_SR)

    def save(self):
        if self.wav_path and self.written:
            import soundfile as sf

            sf.write(self.wav_path, np.concatenate(self.written), TTS_SR)


class Speaker:
    """Speaks `say` lines. stop() is barge-in: drops queued text and audio at once."""

    def __init__(self, tts: Tts, sink: Sink, log):
        self.tts, self.sink, self.log = tts, sink, log
        self.q: list[tuple[str, float]] = []
        self.cv = threading.Condition()
        self.gen = 0
        self.synthesizing = False
        self.ttfa: list[float] = []
        self.cache: dict[str, np.ndarray] = {}
        self.ready = threading.Event()
        threading.Thread(target=self._run, daemon=True).start()
        self.ready.wait()

    def prepare(self, *phrases: str):
        """Pre-synthesize short acks ("one sec") so they play instantly."""
        for p in phrases:
            self.cache[p] = self.tts.synth(p)

    def say(self, text: str):
        with self.cv:
            self.q.append((text, time.perf_counter()))
            self.cv.notify()

    def speaking(self) -> bool:
        return self.synthesizing or self.sink.busy() or bool(self.q)

    def stop(self) -> bool:
        was = self.speaking()
        with self.cv:
            self.gen += 1
            self.q.clear()
        self.sink.clear()
        return was

    def _run(self):
        # The first synth in a new thread costs ~0.6 s (ONNX Runtime per-thread
        # setup), so warm up here, in the thread that will speak.
        self.tts.synth("Hi.")
        self.ready.set()
        while True:
            with self.cv:
                while not self.q:
                    self.cv.wait()
                text, t0 = self.q.pop(0)
                gen = self.gen
                self.synthesizing = True
            first = True
            parts = [text] if text in self.cache else sentences(text)
            for s in parts:
                if gen != self.gen:
                    break
                a = self.cache.get(s)
                if a is None:
                    a = self.tts.synth(s)
                if gen != self.gen:
                    break
                self.sink.put(a)
                if first:
                    ms = (time.perf_counter() - t0) * 1000
                    if s not in self.cache:
                        self.ttfa.append(ms)
                    self.log(f"tts first audio {ms:.0f} ms  ({s[:40]!r})")
                    first = False
            self.synthesizing = False
