# Face: local real-time voice

The face is the ear and the mouth. It runs on the Mac, and no audio leaves the machine.

```
 mic ─► VAD ─► STT ─► you.said ───────────► kernel / mind (claude -p, seconds)
  ▲      │                                        │
  │      └─ user starts talking ─► stop TTS       │ mind.said / say
  │                                               ▼
 user ◄── speakers ◄── TTS ◄── "One sec." (if the mind is slow) ◄── say lines
```

The design is **fast face, slow mind**. The face does only what must happen in under 500 ms:
- notice speech
- end the turn
- transcribe
- stop talking when interrupted
- fill silence

The thinking happens in the mind.

**Two faces, one contract.** The native face (v1.5, `apps/face-swift`, binary `entity-face`, built 2026-11-29) is the default on macOS whenever it is built; the Python face (v1, `face/`) is the fallback. Both read say lines on stdin and write `you.said` events on stdout. See §0 for v1.5, §1 for v1.

Researched 2026-11-28. Marks used below:
- **[p]**: checked in a primary source (repo, model card or paper).
- **[s]**: secondary source or vendor claim only.

## 0. v1.5: the native face (Swift + FluidAudio, built 2026-11-29)

```
 mic ─► VoiceProcessingIO (echo cancel) ─► Silero VAD (32 ms) ─► Smart Turn v3.2 ─► Parakeet TDT v3 (ANE) ─► you.said
                         ▲                         │ speech while talking (VAD ≥ 0.7, 96 ms)
                         │                         ▼
 speakers ◄──────────────┴──── stop ◄──── barge-in, or {"hush":true} on stdin
 speakers ◄── Kokoro 82M ANE v3, one sentence at a time ◄── say lines ◄── or the talker's ack / "One sec."
```

| Stage | What | Where it runs |
|---|---|---|
| Audio I/O | one `AVAudioEngine`; with the mic on, `setVoiceProcessingEnabled(true)` on the input, so the speakers' own sound is cancelled from the mic; other apps are not ducked | CoreAudio |
| VAD | Silero v6 CoreML, 512-sample frames (`silero-vad-unified-v6.0.0`, called directly: FluidAudio's `VadManager` only does 256 ms hops) | CPU, 0.3 ms per frame |
| Turn end | after 160 ms of silence, Smart Turn v3.2 (CoreML, BSD-2, `aufklarer/Smart-Turn-v3.2-CoreML`) reads the last 8 s of the turn; P > 0.5 ends it, else it asks again every 128 ms; 1000 ms of silence ends it regardless. `--no-smart-turn` = v1's fixed 320 ms | ANE, ~3–4 ms |
| STT | Parakeet TDT 0.6B v3, int8 encoder, FluidAudio `AsrManager`, once per turn; a tiny warm-up run starts when the user starts talking | ANE |
| TTS | Kokoro 82M ANE v3 (`KokoroAneManager`, voice `af_heart`), first sentence alone; while a reply is due (≤30 s after a turn) a 2 s keep-warm synth stops the ANE path going cold | ANE + GPU tail (`--tts-cpu` for the CPU tail) |
| Talker | Apple Foundation Models (on-device ~3B), if Apple Intelligence is on: writes a 2–6 word present-tense ack ("Checking the clock.") for each turn; spoken after `--ack-after` (1.2 s) only if the mind is still silent and the ack is ready, else the pre-made "One sec." Off with `--no-talker`; absent below macOS 26 | ANE/GPU |

**Measured 2026-11-29** on the M4 Pro (macOS 26.6), synthetic `say -o` speech fed in real time in 32 ms blocks, speech written to a WAV played in simulated real time (`apps/face-swift/test/roundtrip.sh` and `--metrics`):

| Metric | v1.5 | v1 (Python) |
|---|---|---|
| End of speech → `you.said` (Smart Turn) | **206–247 ms**, median ~215 (first turn after start up to 509 ms) | 426–519 ms |
| End of speech → `you.said` (`--no-smart-turn`, 320 ms) | 368–405 ms | 426–519 ms |
| Parakeet compute per turn | **44–92 ms** (up to ~280 ms when the talker or TTS runs at the same moment) | 64–134 ms |
| Smart Turn per check | 3–4 ms | – |
| `mind.said` → first audio | **46–72 ms** warm; 0.5–1.0 s if the ANE went cold (≥6–10 s idle), which the keep-warm prevents; 180–480 ms when the talker is generating at the same moment | 113–190 ms |
| Barge-in: speech starts → playback stopped | **94 ms** (3 VAD frames of speech) | 96 ms |
| `{"hush":true}` → playback stopped | <1 ms in the process (plus the device's output buffer) | – |
| Talker ack (Foundation Models) | 270–1100 ms, one cold outlier 2.6 s; ~1 in 6 rejected by the filter → "One sec." | – |
| Peak memory (phys footprint) | **300–360 MB** | 2.9 GB |
| Models on disk | 0.86 GB in `~/.cache/entity-face` (Parakeet 469 MB, Kokoro 387 MB, Smart Turn 16 MB, Silero 1 MB) | 2.6 GB |
| Start-up (models cached) | 1.5–4.7 s | 1.3–2.0 s |

Round trip checked by the test: audio → `you.said` → stub mind → `mind.said` → speech WAV → transcribed back by the same face: "Okay. I heard, what time is it? Okay. I heard, can you move the photos from last summer into the shared album?"

Known limits:
- **Echo cancellation is built but not yet verified live**: the tests never open the mic or the speakers (no recording of the owner). First live run: `entity run --mic` on speakers, talk over a long answer.
- **Smart Turn splits turns at a comma pause that sounds finished**: "Remind me tomorrow morning to call the plumber, / and also check…" and "Wait. / Stop, actually, never mind." became two `you.said` each (the fixed 320 ms window kept them whole). The mind gets both lines; if it hurts, raise `--turn-check-ms` or use `--no-smart-turn`.
- The talker shares the Neural Engine: while it writes, Parakeet and Kokoro slow down (see above). Its text is never a fact or a promise (prompt + filter), and it is not reported to the mind yet (`face.said` is a planned contract line).
- `you.said` on a barge-in carries `heard`: the sentences of the interrupted reply that had fully played.

## 1. Measured on this Mac (M4 Pro, 24 GB), v1 prototype

Setup:
- Four test utterances made with `say -o`, 0.7 s to 6.2 s long.
- Audio fed in real time in 32 ms blocks, exactly as the mic would deliver it.
- "End of speech" is the last voiced sample in the file (ground truth).

| Metric | Result | Notes |
|---|---|---|
| End of speech → `you.said`, 320 ms turn-end silence (default) | **426–519 ms** (median ≈ 450) | 320 ms is the silence wait; Parakeet compute is **64–134 ms** |
| End of speech → `you.said`, 200 ms turn-end silence | **269–384 ms** | Cuts "Wait, stop. / Actually, never mind." into two turns |
| STT accuracy on the 4 test utterances | 4/4 exact (punctuation included) | Synthetic voice, so optimistic |
| TTS time to first audio (Kokoro int8, CPU) | **113–190 ms** (short sentence 86–125 ms) | First sentence is synthesized alone; the rest follow while it plays |
| "One sec." acknowledgement | 0 ms | Synthesized once at startup |
| Barge-in: user starts talking → TTS stops | **96 ms** | 3 VAD blocks of speech are needed to trigger |
| Silero VAD | 0.3–0.6 ms per 32 ms block | One CPU thread |
| Startup (models warm) | 1.3–2.0 s | |
| Peak memory | **2.9 GB** footprint (1.2 GB RSS + MLX peak 2.1 GB) | The peak comes from loading Parakeet's fp32 weights |
| Disk | 2.5 GB Parakeet v3 (already in the HF cache) + 132 MB (Kokoro + Silero) + 420 MB venv | An int8 Parakeet build would be about 0.75 GB [s] |

Two variants measured worse:
- `--stt stream` (Parakeet local-attention streaming) took 160–300 ms compute at end of speech, slower than batch. Short turns are cheap to re-encode whole, so **batch is the default**.
- ONNX Runtime pays about 0.6 s on the first synthesis in each new thread, so the speaker thread warms itself up.

Ignoring the mind, voice-to-voice is about 450 ms (ear) + 120 ms (mouth) ≈ **0.6 s**. That is enough for "One sec." or a backchannel. The real answer arrives whenever `claude -p` finishes.

## 2. Speech-to-text

| Model | Size | License | Streaming | Quality / speed | Apple Silicon path |
|---|---|---|---|---|---|
| **Parakeet TDT 0.6B v3** (NVIDIA, Aug 2025) | 0.6B (MLX bf16 1.25 GB, fp32 2.5 GB) | CC-BY-4.0 [p] | Chunked; parakeet-mlx has local-attention streaming [p] | Open ASR avg WER 6.34%, 25 European languages, auto language ID [p] | **parakeet-mlx** (Apache-2.0, Python) [p]; **FluidAudio** CoreML/ANE, about 190x real time on M4 Pro [p] |
| Parakeet TDT 0.6B v2 | 0.6B | CC-BY-4.0 [p] | as v3 | WER 6.05%, English only [p] | same |
| Nemotron 3.5 ASR Streaming 0.6B (Jun 2026) | 0.6B | OpenMDW-1.1 [p] | Native cache-aware streaming, 80–1120 ms chunks [p] | FLEURS 10.4% at 80 ms, 8.8% at 1.12 s; punctuation built in [p] | mlx-audio [p]; community CoreML int8 [s] |
| Kyutai STT 1B en/fr | 1B | CC-BY-4.0 weights, MIT/Apache code [p] | Native, 0.5 s delay, **semantic VAD built in** [p] | English and French | `moshi_mlx` with a mic script [p]; Swift (moshi-swift) [p] |
| Moonshine v2 (Feb 2026) | 34M / 123M / 245M | permissive (check card) [p] | Native sliding-window | WER 12.0 / 7.8 / 6.7%; **response latency on M3: 50 / 148 / 258 ms** [p] | ONNX, `moonshine-voice` [s] |
| Voxtral Mini 4B Realtime (Mistral, Feb 2026) | 4B (8.9 GB bf16) | Apache-2.0 [p] | Native, 80–1200 ms delay | WER 7.7, 13 languages [p] | Community MLX (voxmlx, mlx-audio), untested [p] |
| Whisper large-v3-turbo | 809M | MIT [p] | No (offline model) | 99 languages | mlx-whisper, whisper.cpp (Metal + CoreML encoder), WhisperKit [p] |
| Canary-Qwen 2.5B | 2.5B | CC-BY-4.0 [p] | No | Best Open ASR WER 5.63% [p] | MLX unverified |

Head-to-head on an M4 24 GB laptop (third party, one clip) [s] ([mac-whisper-speedtest](https://github.com/anvanvan/mac-whisper-speedtest)):

| Runtime | Time |
|---|---|
| FluidAudio Parakeet | 0.19 s |
| parakeet-mlx | 0.50 s |
| mlx-whisper turbo | 1.02 s |
| whisper.cpp turbo q5 | 1.23 s |
| WhisperKit large-v3 | 2.22 s |

**Pick: Parakeet v3.** It is the most accurate model in this speed class, multilingual, and permissively licensed. Use parakeet-mlx in Python now and FluidAudio (Swift/CoreML) later.

## 3. Voice activity and turn detection

| Model | Size | License | Speed | Role |
|---|---|---|---|---|
| **Silero VAD v6** | 2.3 MB ONNX | MIT [p] | <1 ms per 32 ms block (0.5 ms measured) | Is someone speaking? |
| TEN VAD | 0.7 MB | Apache-2.0 with extra conditions [p] | RTF 0.016 on M1 [p] | Claims faster speech-end detection than Silero [p, vendor] |
| **Pipecat Smart Turn v3** | 8 MB int8, about 8M params | BSD-2 [p] | about 12 ms on CPU [p] | Is the turn *over*? Reads the audio for intonation, 23 languages |
| LiveKit turn detector | 396 MB (Qwen2.5-0.5B) | LiveKit Model License (not OSI) [s] | 50–160 ms [s] | Reads the text of the turn |
| Kyutai semantic VAD | inside STT 1B | CC-BY-4.0 [p] | streaming | Same idea, bundled with the STT |

v1 uses Silero with a fixed 320 ms silence window. Adding Smart Turn v3 would allow about 150 ms when the turn is clearly finished and a longer wait when the user pauses mid-thought. The 320 → 200 ms row in section 1 shows the gain, and the split turn there shows the risk.

## 4. Text-to-speech

| Model | Params | License | Time to first audio | Apple Silicon path |
|---|---|---|---|---|
| **Kokoro-82M v1.0** | 82M | Apache-2.0 [p] | **86–190 ms measured** (int8 ONNX, CPU); 36–54 ms on ANE via FluidAudio [p] | kokoro-onnx, mlx-audio, FluidAudio |
| **Kyutai Pocket TTS** (2026) | about 100M | MIT code; voice licenses vary [s] | about 200 ms; 6x real time on 2 cores of an M4 Air CPU [p]; voice cloning [p] | Python CPU, Rust, community MLX, FluidAudio |
| Kyutai TTS 1.6B en/fr | 1.8B | CC-BY-4.0 [p] | Streams *text in*: starts after the first words [p] | `moshi_mlx` with `--quantize 8` [p] |
| Qwen3-TTS 0.6B / 1.7B (Jan 2026) | 0.6B / 1.7B | Apache-2.0 [p] | 97 / 101 ms first packet (GPU) [s] | mlx-audio [p]; Argmax TTSKit (CoreML) [p] |
| Chatterbox Turbo (Resemble) | 350M | MIT; PerTh watermark on every output [s] | about 75 ms (GPU, vendor) [s] | mlx-audio [p] |
| Sesame CSM-1B | 1B | Apache-2.0 (Llama question open) [s] | not streaming-first | csm-1b-mlx, mlx-audio [s] |
| Orpheus 3B | 3B | unclear (Llama-based) [s] | about 200 ms on GPU [s] | GGUF / MLX community |
| VibeVoice-Realtime 0.5B (Microsoft) | 0.5B | MIT [s] | about 300 ms [s] | PyTorch MPS |
| Marvis TTS 250M | 250M | Apache-2.0 [s] | streaming | MLX |
| Piper | tiny | **GPL-3.0** (new repo) [p] | fast CPU | ONNX |
| F5 / Spark / Fish S1 | 0.3–0.5B | **non-commercial** weights [s] | – | MLX ports |

**Pick: Kokoro.** It is the smallest, Apache-licensed, and measured at ~120 ms to first audio on CPU, which leaves the GPU to the STT and any local LLM. Pocket TTS is the next candidate if voice cloning is wanted. Kyutai TTS 1.6B is the one to use once the mind streams tokens, because it speaks while text is still arriving.

## 5. Full-duplex speech-to-speech

These models listen and talk at the same time, with no VAD or turn logic.

| Model | Size | License | Latency | On a Mac? |
|---|---|---|---|---|
| **Kyutai Moshi** | 7B + Mimi codec | CC-BY-4.0 weights [p] | 160 ms theoretical, 200 ms practical (L4) [p] | **Yes**: `moshi_mlx.local -q 4` (int4 or int8) [p] |
| Kyutai Unmute | cascade: STT 1B + any LLM + TTS 1.6B | MIT [p] | about 450–750 ms TTS on GPU [p] | No, CUDA only [p]; rebuildable from the MLX parts |
| NVIDIA PersonaPlex 7B | Moshi-based, role prompt + voice prompt | NVIDIA Open Model License [p] | not stated | No official MLX build; a port should be possible because it uses Moshi's architecture |
| NVIDIA NemotronLabs VoiceChat 11B (Aug 2026) | Nemotron Nano 9B backbone + streaming TTS + tool-call head | OpenMDW research/eval [s] | 448 ms turn-taking, 480 ms barge-in [s] | Listed in mlx-audio as full-duplex [p]; Mac performance unverified |
| MiniCPM-o 4.5 | 9B | see model card | – | llama.cpp-omni fork, 16 GB Mac [s] |
| Qwen3-Omni 30B-A3B | MoE | Apache-2.0 [s] | TTFP about 0.93 s on A100 [s] | No MLX speech-output path [s] |
| Sesame conversational model | – | not released (only CSM-1B is open) | – | – |

Full-duplex models are fast and natural, but they think poorly and are hard to steer. In entity they belong at the face, not the mind.

## 6. Echo cancellation and frameworks

**Echo cancellation**
- **Apple Voice Processing I/O** (`AVAudioInputNode.setVoiceProcessingEnabled(true)`, i.e. `kAudioUnitSubType_VoiceProcessingIO`) gives echo cancellation, noise suppression and AGC ([docs](https://developer.apple.com/documentation/avfaudio/avaudioionode/setvoiceprocessingenabled(_:)), [WWDC19 510](https://developer.apple.com/videos/play/wwdc2019/510/)).
  - macOS 14 added `voiceProcessingOtherAudioDuckingConfiguration` to stop it ducking other audio ([WWDC23 10235](https://developer.apple.com/videos/play/wwdc2023/10235/)).
  - Known pitfalls: the mic can come back as 5 channels, and the canceller needs about 200 ms to converge [s].
  - PortAudio (and so Python `sounddevice`) cannot reach it, so it needs a small Swift helper.
- Alternatives: WebRTC AEC3 through LiveKit's `rtc.AudioProcessingModule` [s], or FluidAudio's LocalVQE (beta) [p].
- v1 has no echo cancellation. While the face is speaking it raises the barge-in threshold (`--barge-on 0.7`). **Use headphones** until v1.5.

**Frameworks**

| Framework | What it gives | Why not in v1 |
|---|---|---|
| Pipecat | Pipelines, Smart Turn, MLX Whisper and Kokoro services; [macos-local-voice-agents](https://github.com/kwindla/macos-local-voice-agents) claims under 800 ms voice-to-voice [p] | Built around a browser WebRTC transport and an in-loop LLM. entity's loop is events in and events out |
| LiveKit Agents | Turn detector, APM echo cancellation, room transport | Server/room model; the turn-detector license is not OSI |
| FluidAudio (Swift) | Parakeet + Silero + Kokoro/Pocket TTS + echo cancellation, all on CoreML/ANE [p] | **The v1.5 target**: a native Swift face |
| mlx-audio (MIT) | Most MLX STT/TTS/speech-to-speech models behind one API and server [p] | Heavy dependency set; useful for trying v2 models |

## 7. Recommendation

**v1 (built, `face/`)**

| Part | Choice |
|---|---|
| VAD | Silero VAD v6 |
| Turn end | 320 ms silence |
| STT | Parakeet TDT 0.6B v3, parakeet-mlx, run once per turn |
| TTS | Kokoro-82M int8 via kokoro-onnx, one sentence at a time |
| Echo | none: headphones, raised barge-in threshold |

Licenses: MIT, CC-BY-4.0 and Apache-2.0 only. Measured: about 450 ms to text, about 120 ms to first audio, 96 ms barge-in, 2.9 GB peak.

**v1.5 (a native face, same models)**: built 2026-11-29, see §0.
- Rewrite the face as a Swift helper on FluidAudio: CoreML/ANE Parakeet, Silero and Kokoro, plus `VoiceProcessingIO` echo cancellation, so barge-in works on speakers.
- Add Smart Turn v3 so turns can end at about 150 ms.
- Keep exactly the same stdin/stdout JSONL contract, so the rest of entity does not notice.
- Ship the Parakeet int8 build to cut memory to about 1 GB.

**v2 (full-duplex)**
- **Step 1, Unmute on MLX.** Run Kyutai STT 1B (streaming, semantic VAD) and Kyutai TTS 1.6B (speaks streamed text) from `moshi_mlx`. The face can then start speaking the mind's tokens as they stream, rather than waiting for whole `say` lines.
- **Step 2, a full-duplex model as the face.** Run a Moshi-class model (Moshi int4 via MLX now; PersonaPlex or NemotronLabs VoiceChat once their MLX ports are proven) with a role prompt. It handles backchannels, interruptions and small talk at about 200 ms. It hands anything substantive to the mind through a tool call such as `ask_mind(text)`, which becomes `you.said`. The mind's `say` text is injected for the model to voice.
- **Gate before switching:** Moshi int4 must hold up for real-time performance and stay under 8 GB on the M4 Pro, alongside the mind's other work.

## 8. Running it

**Native face (v1.5)**, macOS 15+ (talker: macOS 26 + Apple Intelligence):

```sh
cd apps/face-swift
swift build -c release --scratch-path ~/.cache/entity-face-swift/build   # build dir outside iCloud; entity run looks here
F=~/.cache/entity-face-swift/build/release/entity-face
$F --fetch                       # models into ~/.cache/entity-face (0.86 GB, once)
test/roundtrip.sh                # audio → you.said → stub mind → mind.said → WAV, barge-in, hush; prints latencies
$F --test-wav testdata/long.wav --out-wav /tmp/face.wav --metrics </dev/null
$F --no-mic                      # mouth only
$F                               # live: mic with echo cancellation (asks for mic permission once)
$F --transcribe some.wav         # what Parakeet hears in a file
```

Flags: `--node`, `--voice af_heart`, `--ack-after 1.2` (0 = off), `--ack`, `--no-talker`, `--no-smart-turn`, `--turn-check-ms 160`, `--end-ms 1000`, `--barge-on 0.7`, `--tts-cpu`; test only: `--test-wav` (repeat), `--gap 2.5`, `--out-wav`, `--say-first`, `--fast`, `--metrics`. `entity run --voice` picks it automatically (or `ENTITY_FACE_BIN=<path>`; `ENTITY_FACE=python` forces v1); if it dies at start-up, `entity run` falls back to the Python face.

**Python face (v1)**:

```sh
cd face
uv sync                          # pinned by uv.lock; Python 3.12
uv run python -m face.models     # fetch models into ~/.cache (one time)
./make_test_wavs.sh              # test speech via `say -o` into testdata/

# no mic: feed WAVs, write speech to a file, print metrics
(sleep 4; echo '{"say":"Sure. I moved the photos."}') | \
  uv run face --test-wav testdata/short.wav --test-wav testdata/long.wav \
              --out-wav /tmp/face.wav --metrics

# live (asks for mic permission); events appended to an inbox, say lines tailed from a file
uv run face --inbox ~/entity/inbox.jsonl --say ~/entity/say.jsonl

# mouth only: never opens the mic, speaks say lines (what `entity run --voice` uses without --mic)
uv run face --no-mic

# in the loop: entity run starts the face itself (stdin = say lines, stdout = you.said events)
entity run --voice          # speaks every mind.said
entity run --mic            # also listens
```

- **Output:** one `proto::Event` per line: `{"kind":"you.said","source":"face","body":{"text":…,"audio_ms":…,"latency_ms":…,"barge_in":true?}}`. These lines parse with `entity-proto`.
- **Input:** a `mind.said` Event, `{"say":…}`, `{"text":…}`, or plain text. The native face also takes `{"hush":true}` (or a `face.hush` Event): stop speaking now.
- **Native face only:** a barge-in `you.said` also has `body.heard`, the sentences of the interrupted reply that fully played.
- **Other flags:** `--stt stream`, `--end-ms`, `--ack-after` (0 = off), `--voice`, `--node`.

## Sources

- STT
  - Parakeet: https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3 · https://github.com/senstella/parakeet-mlx · https://github.com/FluidInference/FluidAudio
  - Nemotron: https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b
  - Kyutai: https://github.com/kyutai-labs/delayed-streams-modeling
  - Moonshine v2: https://arxiv.org/abs/2602.12241
  - Voxtral: https://huggingface.co/mistralai/voxtral-mini-4b-realtime-2602
  - Whisper: https://github.com/ggml-org/whisper.cpp · https://github.com/argmaxinc/WhisperKit
  - Canary-Qwen: https://huggingface.co/nvidia/canary-qwen-2.5b
- VAD and turn detection: https://github.com/snakers4/silero-vad · https://github.com/TEN-framework/ten-vad · https://github.com/pipecat-ai/smart-turn · https://docs.livekit.io/agents/logic/turns/turn-detector.md
- TTS
  - Kokoro: https://huggingface.co/hexgrad/Kokoro-82M · https://github.com/thewh1teagle/kokoro-onnx
  - Kyutai: https://github.com/kyutai-labs/pocket-tts · https://huggingface.co/kyutai/tts-1.6b-en_fr
  - Qwen3-TTS: https://github.com/QwenLM/Qwen3-TTS
  - Others: https://huggingface.co/ResembleAI/chatterbox-turbo · https://huggingface.co/microsoft/VibeVoice-Realtime-0.5B · https://github.com/OHF-Voice/piper1-gpl · https://github.com/Blaizzy/mlx-audio
- Full-duplex: https://github.com/kyutai-labs/moshi · https://github.com/kyutai-labs/unmute · https://github.com/NVIDIA/PersonaPlex · https://huggingface.co/nvidia/NVIDIA-NemotronLabs-VoiceChat-11B · https://github.com/tc-mb/llama.cpp-omni
- Echo cancellation: Apple docs and WWDC links above · https://docs.livekit.io/reference/python/livekit/rtc/apm.html
