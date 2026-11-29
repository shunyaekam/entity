# Voice: the best local conversational stack for the face

Researched 2026-11-28. Builds on [../face.md](../face.md), which covers v1 (built and measured) and the earlier candidate list. This doc answers one question: **what should the face become, on the Mac and the iPhone, now and over the next 12–24 months?**

Marks: **[p]** checked in a primary source (repo, model card, paper, vendor page). **[s]** secondary source, vendor claim, or social post only. GitHub stars and last push dates were read from the GitHub API on 2026-11-28.

---

## 1. Answer in one picture

```
            ┌──────────────── face (Swift, same code on Mac + iPhone) ────────────────┐
 mic ─► AEC ─► Silero VAD ─► Smart Turn ─► Parakeet (ANE) ─► you.said ─────────────────┼──► mind (claude -p)
            │      │                                            ▲                     │        │
            │      └─ barge-in: stop TTS, report what was heard  │ talker (later):    │        │ mind.said
            │                                                   │ ack / small answer  │        │ (streamed later)
 spk ◄──────┴──────────── Kokoro / Pocket TTS (ANE) ◄────────────┴── or ask_mind ◄─────┼────────┘
            └──────────────────────────────────────────────────────────────────────────┘
```

**Top pick: stay a cascade, go native Swift on FluidAudio, and grow a "talker" in front of the mind.** That means a fast front that speaks at once and hands real thinking to a slow back. The face already works this way: fast face, slow mind. In 2026 the industry converged on the same split:

- **OpenAI GPT-Live-1** (Jul 2026): a full-duplex voice model that "delegates reasoning and tool use to a backend agent" and keeps talking while the backend works [p].
- **Alibaba qwen-audio-agent** (Apache-2.0, 3.3k★): "the realtime front handles full-duplex voice … the backend Agent takes care of tools, files, and multi-step work" [p].
- **RelayS2S** (paper, Mar 2026): a small duplex model drafts the first ~5 words in 81 ms P90, while a big LLM writes the rest. It keeps 99% of the cascade's quality [p].
- **Retell Tell-1** "answers first and keeps reasoning while it speaks" [s].

So entity's architecture is already the forward-looking one. What is still open is only **which model sits in the fast front**. Today no open model meets all four of these at once:

1. Full duplex
2. Runs real-time on an iPhone
3. Has a tool/delegation channel and follows instructions
4. Permissive license

The cascade does meet them, it is measured, and each part can be swapped. Build the cascade now, and keep the contract ready so a duplex talker can replace the front half later without the mind noticing.

---

## 2. What to build

### 2a. Mac, now (v1.5)

One Swift executable, `entity-face`, that speaks the **same stdin/stdout JSONL** as the Python v1. Everything runs on the ANE through FluidAudio (Apache-2.0, 3.3k★, pushed daily) [p].

| Stage | Choice | Why | Numbers |
|---|---|---|---|
| Audio I/O + echo | `AVAudioEngine` with `setVoiceProcessingEnabled(true)` | Barge-in on speakers, not only headphones. LocalVQE (4.8M, Apache, in FluidAudio, beta) is the fallback [p] | AEC needs ~200 ms to converge [s] |
| Voice activity | Silero VAD (FluidAudio) | Already used in v1 | <1 ms per block |
| Turn end | **Smart Turn v3.2** (BSD-2, 8 MB int8, 1.7k★) [p], plus Parakeet EOU 120M for live partials [p] | Reads intonation, so a clearly finished turn ends at ~150 ms and a pause mid-thought waits longer. v1's fixed 320 ms costs ~150–300 ms on every turn | ~12 ms CPU [p] |
| Speech-to-text | **Parakeet TDT v3** on ANE (or Parakeet Ultra: slightly better WER, same speed) [p] | Best accuracy for its speed, 25 languages, CC-BY-4.0 | ~190× real time on M4 Pro [p]; 0.19 s for a clip vs 0.50 s for parakeet-mlx [s] |
| Text-to-speech | **Kokoro ANE v3** for the default voice; **Pocket TTS** (MIT, 10.4k★) when a cloned voice is wanted [p] | Kokoro: 36–54 ms per 3–4 s clip on ANE [p]. Pocket TTS streams and clones from 1–30 s of audio [p] | Phonon 31m (Apache, 103 voices, ~20 ms to first audio) is a third option [p/s] |
| Talker | none in step 1 (see 2c) | Less is more: the canned "One sec." already covers the gap | – |

Expected result: end of speech → `you.said` falls from ~450 ms to **~200–250 ms** (Smart Turn + ANE STT), mouth stays ~50–120 ms, peak memory **~1 GB** instead of 2.9 GB, and echo cancellation works on speakers. These are estimates from the component numbers above. Re-measure with v1's harness before claiming them.

### 2b. iPhone, now

**The same Swift package, built for iOS 18+.** The phone becomes a full ear-and-mouth node, and its events reach the core over iroh.

- Model footprint fits a phone: Parakeet Redux ~220 MB or v3 int8, Kokoro ~80–330 MB, Silero 2 MB, Smart Turn 8 MB [p].
- 8 GB iPhones (15 Pro class) run Apple Intelligence, so the Foundation Models talker (2c) is available there too. They cannot hold a 7B duplex model next to an app.
- iPhone 16 Pro, measured by speech-swift [p]:
  - Parakeet-EOU streaming: RTF 0.04
  - Kokoro: RTF 0.08
- Shell: Tauri v2 on iOS can host a native Swift plugin, so the face is that plugin, with the shell UI on top.
- Use an `AVAudioSession` with background audio so listening survives the screen locking.
- **Zero-download fallback**: Apple **SpeechAnalyzer/SpeechTranscriber** (iOS 26+). It is free, on-device and has no model to ship, but it is less accurate and slower than Parakeet:
  - Argmax measured 14.0 vs 11.8 WER, and 70× vs 359× throughput, on macOS [p].
  - Another test found 2.12% WER on LibriSpeech clean, which beats Whisper Small [s].

  Use it only when the app must stay tiny.
- On a phone the mind's latency also includes the network. That makes the talker (2c) more valuable on the phone than on the Mac.

### 2c. The talker (next, both devices)

A small model in the face that decides, within ~300 ms, among:

- backchannel ("mm")
- a short acknowledgement that matches what was said ("Looking at your photos from June…") instead of the canned "One sec."
- a tiny local answer ("stop", "louder", "what time is it")
- `ask_mind(text)`

Candidates, smallest first:

1. **Apple Foundation Models, on-device** (AFM 3 Core, ~3B) [p/s]
   - Already on every Apple Intelligence Mac and iPhone, so there is nothing to download.
   - Swift API with guided generation and **tool calling** [p].
   - `ask_mind` is just a Tool.
   - This is the cheapest talker by far.
2. **LFM2.5/LFM3 text models** (1–2.6B, MLX/llama.cpp) [s], or **Gemma 4 E2B/E4B**. Gemma takes **audio input directly** (≤30 s clips, ~300M audio encoder) [p], so the talker could hear tone as well as text.
3. **LFM3-Audio-2B** [p]
   - One audio LM that does speech in, speech out and function calls.
   - TTFT as low as 50 ms (vendor).
   - 4-bit MLX, already in FluidAudio for ASR/TTS.
   - Drawbacks: turn-based (not duplex), English-only voice chat, LFM Open License (commercial limits), and it scored 58.5 on Liquid's own tool-calling eval vs Gemma 4 E4B's 72.4.

Then add **streaming from the mind**:
- Run `claude -p --output-format stream-json`.
- The face speaks the first sentence while the mind is still writing. Kokoro and Pocket TTS both start in under 100 ms per sentence.
- This removes most of the dead air without any new model.

### 2d. 12–24 month path

| When | Step | Gate to take it |
|---|---|---|
| Q1 2027 | v1.5 Swift face on Mac + iPhone (2a, 2b) | Same JSONL contract. v1 test harness shows ≤250 ms ear and barge-in on speakers |
| Q1–Q2 2027 | Talker via Foundation Models + mind streaming (2c) | Fewer "One sec." fillers; time to first real word from the mind falls by half |
| 2027 (bench, Mac only) | Try duplex models as the talker, behind the same contract: **NemotronLabs VoiceChat 11B** (INT5 MLX in speech-swift, with MCP tools) and **Haru-4B** (MLX macOS app) | Must hold real time next to the mind's work, stay under ~8 GB, call `ask_mind` reliably (>90% on our own test set), and not hallucinate facts in its own voice |
| late 2027–2028 | **Duplex talker on the phone** | When an open model is ≤4B, runs on ANE/MLX in real time on an iPhone Pro, has a separate text/tool channel, follows a persona prompt, and has a permissive license. The nearest today: Haru-4B (Apache, duplex, but a base model with no tools), LFM3-Audio (tools, small, but turn-based), VoiceChat (duplex + tools, but 11B and research-only) |
| watch | Apple exposing AFM Core Advanced speech in/out (20B MoE, 1–4B active, "understands and generates speech", top devices only) [s] | If Apple ships a speech-native on-device model with tools, it becomes the talker on iPhone for free |

**Prediction** (opinion, from the trend): within ~12 months someone will fine-tune a Haru- or LFM-class 2–4B duplex model with a delegation channel. GPT-Live-1 showed that the pattern sells, and NVIDIA showed that a tool head on a duplex model works (VoiceChat). When that model appears, entity swaps the front half and keeps everything else.

---

## 3. Comparison table

D = full duplex, C = cascade part, A = audio LM (turn-based). Stars/push from the GitHub API.

### Fast-front candidates (speech in → speech out)

| Model | What | Size | Type | Tools / delegation | Mac | iPhone | License | Maturity | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| **Cascade on FluidAudio** (Silero + Smart Turn + Parakeet + Kokoro/Pocket) | Swift SDK, CoreML/ANE | ~1 GB total | C | Anything: the mind gets text | ~0.3–0.4 s voice-to-voice est. | Yes, iOS 18+ [p] | Apache / MIT / CC-BY / BSD | 3.3k★, pushed daily; apps shipping [p] | **Build now** |
| NVIDIA PersonaPlex 7B (Jan 2026) | Moshi fine-tune, voice + role prompt | 7B; 5.3 GB at 4-bit MLX [s] | D | none | RTF 0.87–0.94 on M2 Max (community Swift/MLX) [s] | No evidence | NVIDIA Open Model License, commercial OK [p] | 12.4k★; HN called it a proof of concept [s] | Natural turn-taking, but no tools and English only |
| NemotronLabs VoiceChat 11B (Aug 2026) | Nemotron Nano backbone + streaming TTS + **tool-call head** | 11B | D | Yes: separate tool channel; ≤5 tools; 82.5% tool selection, 33% pass@1 on FDB-v3 [s] | INT5/INT8 MLX in speech-swift, MCP tools [p]; speed unknown | Too big | Research/eval only [s] | NVIDIA NIM; no paper [s] | **Best bench test on the Mac** for the duplex+tools pattern |
| Haru-4B, higurashi (Nov 2026) | Qwen3.5-4B duplex, 133 ms frames, continuous latents | 4–5B | D | none; base model | MLX + native macOS app [p]; "~65 ms on a MacBook" [s] | Plausible size, unproven | **Apache-2.0** [p] | 822★; #1 HF trending [s] | Watch: the right size and license, needs an instruct/tool fine-tune |
| Kyutai Moshi | The original open duplex model | 7B | D | none (builders hit a wall adding tools [s]) | `moshi_mlx -q 4` [p] | moshi-swift is experimental [p] | CC-BY weights, Apache code | 11.6k★, last push Sep 2026 | Superseded by PersonaPlex/Haru |
| MiniCPM-o 4.5 | Omni (vision + audio) duplex | 9B | D | limited | llama.cpp-omni, 16 GB Mac at Q4 [p] | <12 GB claim, unproven [s] | Apache code (check weights) | 27k★ repo family | Heavy; vision not needed here |
| LFM3-Audio-2B, Liquid (Oct 2026) | Audio LM: ASR + TTS + chat + tools | 2B | A | **Function calls** [p] | 4-bit MLX, GGUF, ONNX [p] | LFM2.5-Audio runs on a Samsung phone [s] | LFM Open License v1.0 (commercial limits) | New; in FluidAudio [p] | Talker candidate if the license fits |
| Qwen3-Omni / Qwen3.5-Omni | Big omni models | 30B-A3B / API | A/D | yes | No MLX speech-out path [s] | No | Apache (3-Omni); 3.5 weights unclear [s] | – | Too big for local |
| Gemma 4 E2B/E4B | LLM with audio **input** | 2–4B eff. | A (text out) | yes | MLX/llama.cpp | Built for phones [p] | Gemma terms | – | Talker that hears; pair with TTS |
| Apple AFM 3 Core (+ Advanced) | OS model via Foundation Models | 3B (+20B MoE) | text (speech on Advanced, not yet exposed) | **Tool calling** [p] | Built in | Built in | Apple | Shipping | **Cheapest talker** |
| GPT-Live-1 (OpenAI, cloud) | Duplex front + backend delegation | – | D | Delegates to a backend model | cloud | cloud | proprietary | #1 on the AA S2S index [s] | Reference design only: not local |
| RelayS2S (paper) | 0.5B duplex drafter + LLM verifier | 0.5B | D + C | prefix handoff | – | – | code public, no license | 17★ | Idea to copy: speculative first words |

### Cascade parts

| Part | Pick | Alternatives checked | Notes |
|---|---|---|---|
| STT | **Parakeet TDT v3 / Ultra** (CC-BY, ANE) | Nemotron 3.5 ASR streaming (~40 languages, now in FluidAudio) [s]; Kyutai STT 1B (semantic VAD, en/fr; repo idle since Jan 2026); Apple SpeechAnalyzer; Voxtral Mini Realtime 4B (Apache) [p]; WhisperKit (now `argmax-oss-swift`, 6.5k★); Moonshine v2 | Parakeet stays the speed/accuracy leader on ANE |
| Turn | **Smart Turn v3.2** | Parakeet EOU (English); Kyutai semantic VAD; LiveKit (non-OSI license) | Turn detection inside the model is the trend (Fish Live 3, ElevenLabs Scribe v3) [s] |
| TTS | **Kokoro ANE v3**; **Pocket TTS** for cloning | Phonon 31m (Apache) [p]; Kyutai TTS 1.6B (streams text in); Qwen3-TTS 0.6B (Apache, Argmax TTSKit); Chatterbox (MIT, watermark); Reverb 297M (cloning, ~3 GB) [s]; ZONOS3-Mini (MoE 100M active) [s]; **Voxtral TTS 4B: CC-BY-NC** [p]; Sesame CSM-1B (idle since May 2025); Orpheus, Dia, F5, Fish, CosyVoice, Higgs (bigger, GPU-first, or non-commercial) | Small, ANE-native and permissive wins |
| AEC | **VoiceProcessingIO** | LocalVQE (beta); WebRTC AEC3 | Required for barge-in on speakers |
| Swift runtimes | **FluidAudio** | speech-swift (Apache, 1.3k★, also runs PersonaPlex/VoiceChat on MLX); mlx-audio (now `Neywa-Labs/mlx-audio`, MIT, 8.3k★, Python); Pipecat (17.5k★, server-shaped) | FluidAudio for production; speech-swift for duplex experiments |

Not re-checked this round: GLM-4-Voice, Step-Audio, Llama-Omni, Freeze-Omni, VITA-Audio, Ultravox. These are mostly 2024–25 GPU research models, superseded on-device by the rows above. Sesame has released nothing new since CSM-1B (Mar 2025).

---

## 4. Architecture fit: the face↔mind JSONL contract

Today's contract (from face.md):
- **Out**: `{"kind":"you.said","source":"face","body":{text, audio_ms, latency_ms, barge_in?}}`
- **In**: `mind.said` / `{"say":…}` / plain text

Keep it. Four small additions cover everything above. Each needs a `decisions.md` entry and a `proto` change before it is built.

| Line | Direction | Purpose |
|---|---|---|
| `you.said` + `body.heard` | out | On barge-in, the part of the face's speech the user actually heard. The mind must not assume an interrupted sentence was delivered |
| `face.said` (new kind) | out | Words the face spoke on its own (ack, backchannel, local answer), so the mind's view of the conversation stays true |
| `{"say":…, "id":…, "more":true}` | in | Streamed chunks of one utterance. The face speaks each finished sentence at once; `more:false` closes it |
| `{"hush":true}` | in | The mind cancels speech (for example, a newer event made the answer stale) |

How each future front plugs in, with nothing behind the face changing:

- **Talker (Foundation Models or a small LLM)**: its `ask_mind(text)` tool emits `you.said` with `body.via:"talker"` and the raw transcript. Its own words are emitted as `face.said`.
- **Duplex model** (VoiceChat / Haru-class): the model's text channel is the transcript. Its tool head calls `ask_mind`, which becomes `you.said`. The mind's `mind.said` is injected as text for the model to voice: VoiceChat has a separate tool/text channel for this; Unmute and Moshi-style models accept injected text.
- **Barge-in** stays the face's job in every version. A user interruption never waits on the mind.

The face remains a separate process that shares only `proto`, as the design principles require.

---

## 5. Risks

| Risk | Why it matters | Mitigation |
|---|---|---|
| Duplex models talk well and think badly | PersonaPlex scores 4.29/5 task adherence; Haru is a base model "not a reliable source of facts" [p]; VoiceChat has 33% tool pass@1 [s] | Duplex models only ever *talk*; facts and actions come from the mind |
| Echo on speakers | Without AEC the face hears itself and cuts itself off | VoiceProcessingIO first; LocalVQE as a fallback |
| Licenses | NVIDIA VoiceChat is research-only; LFM license has commercial limits; Voxtral TTS is NC; Chatterbox watermarks output; CC-BY needs attribution | Default stack is MIT/Apache/BSD/CC-BY only. Mark anything else as bench-only |
| iPhone memory and heat | iOS kills apps that use too much memory; a 7B 4-bit model (~5 GB) on a 12 GB phone is borderline [s]; always-on listening drains the battery | Phone runs the ~1 GB cascade; VAD gates the heavy models; no 7B on the phone |
| Mind latency | `claude -p` takes ~1–2 s to start plus thinking time (decisions.md) | Talker acks + streaming `say` chunks |
| Platform churn | Apple's Core AI (WWDC 2026) succeeds Core ML, so model formats may move [p/s] | FluidAudio absorbs it; models are converted, not trained |
| Small-vendor dependency | FluidAudio is one small company; Kyutai's speech repos have slowed since Gradium spun out (Moshi/Unmute last pushed Sep 2026) | Apache SDK, open models; the JSONL contract lets the face be swapped |
| Voice cloning | Pocket TTS / Haru imitate any voice from seconds of audio | Clone only the owner's voice, with consent; log it like any outward act |

---

## 6. Sources

**Industry pattern (talker + backend)**
- GPT-Live-1: https://openai.com/index/introducing-gpt-live-1-in-the-api/ · https://www.deeplearning.ai/the-batch/one-model-talks-another-one-thinks · https://docs.livekit.io/agents/models/realtime/plugins/gpt-live
- qwen-audio-agent: https://github.com/QwenAudio/qwen-audio-agent · https://x.com/TONGYI_SpeechAI/status/2098339194959741011
- RelayS2S: https://arxiv.org/html/2603.23346v1 · https://github.com/mailong25/relays2s
- AA Speech-to-Speech index post: https://x.com/ArtificialAnlys/status/2099698254414029207
- Weekly voice roundup (Fish Live 3, Tell-1, Scribe v3): https://x.com/i/web/status/2122799732485411168
- "Pipeline is dying" (PersonaPlex on Mac): https://www.implicator.ai/voice-ais-three-model-pipeline-is-dying-its-replacement-fits-on-a-laptop.md

**Duplex and audio LMs**
- PersonaPlex: https://huggingface.co/nvidia/personaplex-7b-v1 · https://github.com/NVIDIA/personaplex · https://huggingface.co/Mayank022/personaplex-edge-q4 · https://blog.ivan.digital/nvidia-personaplex-7b-on-apple-silicon-full-duplex-speech-to-speech-in-native-swift-with-mlx-0aa5276f2e23
- NemotronLabs VoiceChat: https://huggingface.co/nvidia/NVIDIA-NemotronLabs-VoiceChat-11B · https://www.marktechpost.com/2026/08/09/nvidia-releases-nemotronlabs-voicechat-11b-an-open-full-duplex-speech-to-speech-model-with-450-ms-turn-taking-and-live-tool-calling/ · https://dev.to/breachprotocol/nvidias-open-full-duplex-voice-model-wants-an-80gb-gpu-4k58
- Haru-4B: https://huggingface.co/higurashi-ai/Haru-4B · https://github.com/higurashi-ai/Haru
- Moshi / Unmute: https://github.com/kyutai-labs/moshi · https://github.com/kyutai-labs/unmute · https://github.com/kyutai-labs/moshi-swift · Moshi tool-calling wall: https://x.com/raunaqness/status/2102021668474589456
- MiniCPM-o 4.5: https://huggingface.co/openbmb/MiniCPM-o-4_5 · https://github.com/tc-mb/llama.cpp-omni · https://arxiv.org/abs/2604.27393
- Liquid: https://huggingface.co/LiquidAI/LFM3-Audio-2B · https://huggingface.co/LiquidAI/LFM2.5-Audio-1.5B · https://x.com/liquidai/status/2120947652032639254 · on a phone: https://x.com/romankhrupa/status/2120215813496164585
- Qwen3.5-Omni: https://arxiv.org/abs/2604.15804
- Gemma 4 audio: https://huggingface.co/google/gemma-4-E2B · https://ai.google.dev/gemma/docs/capabilities/audio

**Cascade parts and runtimes**
- FluidAudio: https://github.com/FluidInference/FluidAudio · Phonon 31m: https://x.com/i/web/status/2112782259916865643 · Pocket TTS small models: https://huggingface.co/FluidInference/pocket-tts-coreml
- speech-swift: https://github.com/soniqo/speech-swift
- mlx-audio: https://github.com/Neywa-Labs/mlx-audio
- Smart Turn: https://github.com/pipecat-ai/smart-turn · https://www.daily.co/blog/smart-turn-v3-2-handling-noisy-environments-and-short-responses/
- Pocket TTS: https://github.com/kyutai-labs/pocket-tts · Kokoro: https://huggingface.co/hexgrad/Kokoro-82M
- Voxtral TTS (CC-BY-NC): https://huggingface.co/mistralai/Voxtral-4B-TTS-2603 · https://mistral.ai/news/voxtral-tts/
- Gradium (Kyutai spin-off): https://techcrunch.com/2025/12/02/paris-based-ai-voice-startup-gradium-nabs-70m-seed
- Sesame CSM: https://github.com/SesameAILabs/csm
- Pocket TTS voice clone report: https://x.com/i/web/status/2124979095498793109

**Apple**
- SpeechAnalyzer: https://developer.apple.com/videos/play/wwdc2025/277/ · Argmax comparison: https://www.argmaxinc.com/blog/apple-and-argmax · https://gigazine.net/gsc_news/en/20260714-apple-speech-analyzer-benchmark/
- WWDC 2026 (Core AI, Foundation Models, AFM 3): https://developer.apple.com/wwdc26/guides/machine-learning/ · https://www.macstories.net/linked/the-third-generation-of-apples-foundation-models-and-afm-core-advanced/ · https://charonhub.deeplearning.ai/large-model-ai-for-apple-devices/ · https://callstack.com/blog/on-device-ai-after-wwdc-2026-whats-new
- Voice processing I/O: https://developer.apple.com/documentation/avfaudio/avaudioionode/setvoiceprocessingenabled(_:)
