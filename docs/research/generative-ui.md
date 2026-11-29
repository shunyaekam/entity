# Real-time generative UI: research notes (2026-11-28)

Part of the entity docs. Start at [../../CLAUDE.md](../../CLAUDE.md). [?] = uncertain or unverified. Every number below is a vendor claim unless marked *measured*. Measured speeds usually come in 30–70% below the claims.

**The question:** can the whole interface be generated live by models, cheaply, instead of hardcoded? The owner's bet is that rendering will end up as diffusion or world models.

**Short answer:** yes, as long as the meaning is generated separately from the pixels. The industry has split into three tiers:

1. **Catalog.** The model emits about 50–350 tokens of structure, and a renderer draws it in milliseconds.
2. **Code.** The model emits 1–5k tokens of HTML, SVG or three.js. This takes seconds to a minute.
3. **Pixels.** A video or world model draws every frame. It needs H100 clusters, takes about 0.5 s per interaction, and cannot yet draw legible text.

entity's Scene contract already sits in tier 1, which is where real-time work is possible. Keep Scene as the language of meaning. Add a tier-2 escape hatch now, and treat tier 3 as a renderer that later plugs in *behind* the Scene. Do not change the Scene into it.

---

## 1. What "Clicky" is

**HeyClicky** ([heyclicky.com](https://www.heyclicky.com/)) is made by **Farza Majeed** (ex-buildspace), YC Spring 2026.

- **The product:** an AI buddy that lives next to your cursor on Mac and Windows. Press a hotkey and it sees your screen, listens to your voice, points at things, clicks (computer use via trycua, since v1.0.12 on May 5 2026), and spawns agents.
- **Where it came from:** an MIT open-source prototype ([github.com/farzaa/clicky](https://github.com/farzaa/clicky): Swift overlay, Claude, ElevenLabs, AssemblyAI streaming). New work has been private since Apr 27 2026. That is the "proprietary" part.
- **Pricing:** Free (a few drawings a day), Pro $20/mo, Max $100/mo.

**The thing the owner remembers is "real-time graphics"** ([launch post, Oct 28 2026, about 11.7k likes](https://x.com/i/web/status/2115593097044426997)): *"Using Sol 6.1 Ultrafast we can generate custom overlays, diagrams, and even interactive 3D scenes right on a user's screen, no chat. It's a new visual interface for AI."*

**The speed is not Clicky's own technology.** It comes from **OpenAI's "Ultrafast" service tier** on GPT-6.1 Sol:
- Launched at DevDay on Sep 29 2026, claimed "up to 8x / about 300 tok/s".
- Costs 6x the standard API rate.
- On subscriptions, only the $500 ChatGPT Pro plan includes it.
- The earlier GPT-5.6 Sol Ultrafast ran on **Cerebras** wafers at up to 750 tok/s ([Cerebras blog](https://cerebras.ai/blog/how-cerebras-serves-gpt-5-6-sol-at-up-to-750-tokens-per-second)). It is reported to be retiring on Dec 7 2026 ([X](https://x.com/i/web/status/2118639305962950931)) [?]. GPT-6.1 Sol Ultrafast is reported to run on NVIDIA.

**What is Clicky's own:**
- The overlay runtime, and a "surprisingly token efficient" drawing format ([Farza](https://x.com/i/web/status/2115612873661849844)). Engineer @4xiom_ built it from a demo where "clicky could draw + animate things in 3d". Clicky now sends out "millions of drawings" ([X](https://x.com/i/web/status/2125349619970560034)).
- The format is not public. "Token efficient" suggests a compact scene DSL or primitives rather than raw three.js [?].
- A user reported a full-motion scene built "in less than 10 seconds" ([X](https://x.com/i/web/status/2115656297349541891)).

**Lesson for entity:** Clicky is exactly the hybrid recommended below. A fast frontier model emits a compact description, and a local runtime draws it as overlays or 3D. Teachy, announced as an open clone, has no repo found yet ([X](https://x.com/i/web/status/2123632709297741913)).

---

## 2. Landscape

### 2.1 Fast tokens (the bottleneck for tiers 1–2)

Latency is roughly the time to the first token (TTFT) plus N tokens divided by tokens per second (tok/s).

| Route | Speed | 50-token Scene | 2k-token view | Cost | Subscription? |
|---|---|---|---|---|---|
| `claude -p` (standard) | about 60–100 tok/s, plus CLI start and TTFT of several seconds [?] | about 3–8 s [?] | about 25–35 s | plan | yes |
| Claude **fast mode** (Opus 5.5 / Fable 5.2), `claude -p --settings '{"fastMode":true}'` | up to 2.5x; *measured* 240–285 tok/s ([X](https://x.com/i/web/status/2110863763297771997)) | about 1–3 s | about 8 s | **usage credits only**, $8/$40 per MTok on Opus 5.5 ([docs](https://code.claude.com/docs/en/fast-mode)) | credits on top of plan |
| OpenAI Ultrafast (GPT-6.x Sol/Astra) | 300 tok/s claimed; *measured* 85–168 ([X](https://x.com/i/web/status/2123025417015865724)) | about 1–2 s | about 7–20 s | 6x API rate ($60/$300 per MTok on Astra) | $500 Pro only |
| Gemini 4 Hydrogen | about 200 tok/s | about 1 s | about 10 s | $1.50/$7.50 per MTok | Gemini app; CLI not confirmed |
| **Cerebras** gpt-oss-120b / Qwen 3.8 27B | 3,000 / 1,850 tok/s | **about 0.1 s plus network** | **about 0.7–1.1 s** | $0.35/$0.75 per MTok | API |
| **Inception Mercury 2.5** (diffusion LLM) | *measured* 770 tok/s, TTFT 2.9 s ([AA](https://artificialanalysis.ai/models/mercury-2-5)) | about 3 s | about 5.5 s | $0.25/$0.75 per MTok | API |
| DiffusionGemma (open, Apache-2.0, Jun 2026) | about 1,000+ tok/s on H100, about 700 on RTX 5090 ([Google](https://blog.google/innovation-and-ai/technology/developers-tools/diffusion-gemma-faster-text-generation/)) | under 0.2 s | about 2–3 s | own GPU | local GPU |
| Groq gpt-oss-120b | *measured* 342 tok/s | about 0.3 s | about 6 s | $0.15/$0.60 per MTok | API |
| **MLX Qwen3-4B on M4 Pro** | about 118 tok/s, TTFT 0.3 s ([llmcheck](https://llmcheck.net/models/qwen-3-4b-on-m4-pro/)) | **about 0.7 s, local** | 17 s | free | local |
| **Apple Foundation Models** (about 3B, guided JSON via `@Generable`) | about 30 tok/s on iPhone 15 Pro; 4K context | about 2 s | impractical | free | on device |

Other fast-token techniques:
- **Diffusion LLMs** are the most interesting long-term route for UI. They write whole blocks in parallel and can edit in place (LLaDA 2.1 "token editing"). That suits "patch the scene" well.
  - LLaDA 2.0: 935 tok/s ([LMSYS](https://lmsys.org/blog/2025-12-19-diffusion-llm)).
  - Gemini Diffusion: *measured* 857 tok/s.
- **Speculative decoding:** EAGLE-3 gives 2–3x in production, and combining methods reaches up to 4.9x ([arXiv 2601.11580](https://arxiv.org/html/2601.11580v1)).

**Cost check:** a 2k-token generated view on Mercury or Cerebras costs about $0.0015. A 50-token Scene costs fractions of a cent anywhere. Money is not the constraint. Latency through the subscription CLI is.

### 2.2 Generative-UI frameworks and protocols (tiers 1–2)

**Catalog: the model emits structure, and the host draws it with its own components.**

- **Google A2UI 1.0** (stable Nov 11 2026; [blog](https://developers.googleblog.com/en/a2ui-10-build-delightful-fast-reliable-agentic-experiences/), [spec](https://a2ui.org/specification/v0.9-a2ui/))
  - JSONL messages (`createSurface` / `updateComponents` / `updateDataModel`).
  - The component list is flat and linked by id, so it streams out of order.
  - Data binds through JSON Pointer paths.
  - Only components the client registered are allowed. 1.0 adds two-way function calls.
  - Renderers: React, Lit, Angular, Flutter, SwiftUI.
  - Users: Gemini Enterprise, Atlassian, Bloomberg.
  - **This is the closest public relative of the Scene contract.**
- **Vercel json-render** (Jan 2026, Apache-2.0, about 13k stars; [GitHub](https://github.com/vercel-labs/json-render))
  - Zod-typed catalog with about 36 shadcn components. "The AI never writes raw code."
- **Thesys C1 → OpenUI Lang** ([README](https://raw.githubusercontent.com/thesysdev/openui/main/README.md))
  - Moved off JSON after a year in production because "latency scaled with tokens, malformed output forced retries".
  - Their DSL encodes a table in 148 tokens, versus 340 for json-render and 357 for C1 JSON.
  - **Lesson: fewer tokens means faster UI. Scene's 50-token budget is the right instinct.**
- **AG-UI (CopilotKit):** the event transport underneath. Adopted by AWS AgentCore, Microsoft Agent Framework and Google ADK.
- **Vercel AI SDK streamUI / RSC:** still experimental and being retired in favour of AI SDK UI. Known for flicker and remounts.

**Sandboxed code: hand-written HTML shipped by a tool.**

- **MCP Apps (SEP-1865, stable Jan 26 2026)** and the **OpenAI Apps SDK** (which implements MCP Apps and exposes host style variables): developers write the HTML ahead of time, so it is not generated live.

**Free-form code generated live.**

- **Google, "Generative UI: LLMs are effective UI generators"** (Leviathan et al., Nov 2025; [blog](https://research.google/blog/generative-ui-a-rich-custom-visual-interactive-user-experience-for-any-prompt/))
  - Gemini 3 Pro writes full HTML, CSS and JS, using tools and post-processors.
  - Raters preferred it close to expert-made sites. It shipped as Gemini "dynamic view" and "visual layout".
  - It **"can sometimes take a minute or more."**
- **Anthropic:**
  - Imagine with Claude (Sep 2025): software generated live.
  - Inline interactive visuals (Mar 2026, all plans): temporary generated visuals inside chat ([blog](https://claude.com/blog/claude-builds-visuals)).
- **OpenAI** dynamic visual explanations (Mar 2026): about 70 fixed concepts, which looks closer to a catalog [?].
- **HeyClicky real-time graphics:** see §1.
- **Simon Willison, Nov 28 2026,** "[Code-driven AI illustrations are more useful than images from dedicated image models](https://simonwillison.net/2026/Nov/28/code-driven-ai-illustrations/)": SVG, HTML, Canvas, WebGPU or Blender output beats bitmaps for diagrams and UI, because the result is editable and the text is real.

**Restyling structured UI:** hosts theme catalog output through design tokens (A2UI hands components to the native design system; ChatGPT has host style variables). **Nobody ships a model that generates the skin live.** That is open space.

### 2.3 Pixels: diffusion and world models (tier 3)

| System | Output | Latency | Hardware | Cost | Open? |
|---|---|---|---|---|---|
| **Runway Solaris** (Aug 31 2026), the first "interface world model" ([Runway](https://runway.com/news/research/introducing-solaris), [arXiv 2609.00776](https://www.alphaxiv.org/abs/2609.00776)) | 720p UI frames, no code underneath | about 0.5 s per interaction | rented GPU clusters | early access | closed |
| NeuralOS (ICLR 2026) ([arXiv](https://arxiv.org/html/2507.08800v2)) | 512×384 desktop at 18 fps | 55 ms per frame | 1 H100 | about $2–3/hr | open |
| Genie 3 / **Genie 4** (Oct 27 2026; [TC](https://techcrunch.com/2026/10/27/googles-genie-4-world-model-adds-audio-more-realistic-worlds-and-real-time-steering/)) | 720p, 20–24 fps worlds, text steering | real time | TPU | AI Ultra / Gemini API, price not published | closed |
| Decart MirageLSD / Lucy Restyle ([pricing](https://docs.platform.decart.ai/getting-started/pricing)) | 720p video-to-video restyle at 20–24 fps | under 40–100 ms | H100 | $36–144/hr | API |
| Odyssey-2 Pro | 720p interactive video at 22 fps | real time | H100 cluster | about $1–2 per user-hour [?] | API |
| Runway Characters | 704×1088 at 24 fps | 147 ms per step | 5×H100 | about $10–16/hr (estimate) | closed |
| Matrix-Game 2.0 / HY-World 1.5 | 25 / 24 fps worlds | real time | 1 GPU | own GPU | MIT / custom licence |
| **SANA-Sprint 0.6B** (one step, ControlNet) | 1024² image | 0.1 s (H100), 0.25 s with ControlNet, 0.31 s (RTX 4090) | 1 GPU | about $0.0001 per frame | open |
| FLUX.2 [klein] 4B | 1024² image | under 0.5 s | about 13 GB GPU | own GPU | Apache-2.0 |
| StreamDiffusion (+ControlNet, Daydream fork) | 512² at 38–91 fps; HD with ControlNet at 15–25 fps | real time | RTX 4090 with TensorRT | own GPU | open |
| CoreML SDXS-512 img2img | 512² at 22.7 fps | real time | **M3 Ultra** | local | open |
| FLUX.1 schnell on **M4 Pro** | 1024² image | 10–50 s | Mac | local | not real time |
| SnapGen++ on **iPhone 16 Pro Max** | 1024² image | about 1.4–1.8 s | phone | local | research only |

GPU rental: H100 about $2–4/hr on specialist clouds, B200 about $3.35–10/hr ([Lambda](https://lambda.ai/pricing)).

**Shared failures across all of these:** text legibility (flagged by Solaris, Genie 4, NeuralOS, and Flipbook, a browser that renders every page as a generated image), long-session drift, and no DOM or accessibility tree.

**Runway's own recommended fix is a hybrid:** an LLM plans the scene, the pixel model renders it, and text-heavy views are drawn separately.

The X framing of the split: "generating code that renders an interface vs generating an interface directly through real-time video" ([X](https://x.com/i/web/status/2125381173308485927); DoubleDiamondHQ episode with Runway's co-founder: [X](https://x.com/i/web/status/2125263171510485241)).

### 2.4 Hybrids already in the wild

- **Solaris:** an LLM writes the plan and prompts, and a world model draws the frames.
- **NeuralOS:** an RNN holds the state, and diffusion draws the pixels.
- **A2UI and json-render:** semantic JSON goes to a native renderer.
- **HeyClicky:** a compact drawing format goes to a local overlay or 3D runtime.

All of them separate **state and meaning** (small, symbolic, checkable) from **appearance** (large, swappable). That is entity's design principle 6 rediscovered.

---

## 3. What is possible when

### Now (cheap, sub-second, on subscription or local)

- **A Scene on a deterministic renderer** (today's Canvas 2D shell). Drawing takes milliseconds.
- **The mind's latency is the problem,** not the drawing: `claude -p` takes seconds per call. Fix it by splitting time scales, which maps onto the core rings FACE 0.2 s / MIND s:
  - **mind** (`claude -p`, seconds): decides *what matters*, and emits a Scene or a Scene patch.
  - **local fast model** (MLX Qwen3-4B or a similar model on the M4 Pro, about 0.7 s for 50 tokens; Apple Foundation Models on iPhone with guided generation into the Scene schema): reacts to touch, hover, depth or "show me that differently" by patching the current Scene without calling the mind. *2026-11-29: measured (§7) and not used for touch: the owner chose no model on the interaction path; touch is a deterministic gesture grammar, see [../interaction.md](../interaction.md).*
  - **renderer** (milliseconds): animates between Scenes so nothing ever pops.
- **Generated views (tier 2) where a thing has no true form in the catalog** (an explanation, a diagram, a 3D model, a small tool):
  - A worker writes HTML, SVG or three.js into a file, and the canvas shows it in a sandboxed frame.
  - This takes seconds to tens of seconds, which is fine because it is not on the interactive path. The caption covers the wait ("Drawing it now.").
  - This is what Clicky and Claude inline visuals do.
- **Restyling:** a model-chosen palette or tokens (`style`) applied by the renderer. Cheap, and nobody else does it.

### In 6–12 months

- **Faster fast tokens:** diffusion LLMs (Mercury, DiffusionGemma) and Cerebras-class tiers reaching subscriptions, so 2k-token generated views in about 1–3 s. Generated views then become interactive rather than "wait for it".
- **A local diffusion skin on the Mac:**
  - Render the Scene to a structure buffer (edges, depth, a mask per thing).
  - Restyle it with a one-step ControlNet model (SANA-Sprint / SDXS class on CoreML) at 512² and about 10–20 fps [?].
  - Then **composite real text, faces and photos on top.**
  - Use it for ambient ground (the galaxy, clusters, the "light field"), not for text.
- **A cloud world model as an optional renderer** (Genie 4 API, Solaris, Decart): an experiment for the "whole-life" depth or explanatory scenes, at about $1–36 per hour of use. Too costly to leave always on.

### End state (2–5 years)

- A world model conditioned on **(Scene graph + things' real content + user input)** renders every frame. The Scene becomes the model's conditioning signal, much like Solaris's LLM-written plan.
- Text and true-form content (a real photo, a real PDF page) are either composited or produced by a model that finally keeps text legible.
- The meaning layer stays symbolic because it must stay **logged, replayable, diffable, swappable and checkable** (principles 6 and 8). A pixel stream cannot be audited, and a Scene can.

---

## 4. Recommended architecture for entity

```
mind (claude -p, seconds) ── Scene / patch (~50 tok, meaning) ──┐
the hand (plain code, same frame) ── hand patch (gestures) ─────┤
worker (any model, seconds) ── view file (HTML/SVG/3D, hashed) ─┤
                                                                ▼
                              renderer stack (swappable, per device)
   L0 deterministic: Canvas2D/WebGPU draws things, edges, light   ← today
   L1 generated views: sandboxed iframe for `view` things         ← next
   L2 diffusion skin: ControlNet restyle of ground, text on top   ← 6–12 mo
   L3 world model: Scene as conditioning → frames                 ← later
```

### Should the Scene contract change?

**Mostly no.** It is already the "compact semantic description" that every successful hybrid uses. Three small additions:

1. **`patch`**: send only the changed things, A2UI-style (things are already keyed by id). Lets the local fast model and the mind stream small updates.
2. **A `view` field on a thing**: `{"id":"ex1","label":"How the GPU splits work","kind":"view","view":"b3:…"}`.
   - The view is a file in the store (HTML/SVG/three.js, addressed by its content hash), drawn sandboxed.
   - This is the code tier, kept *out* of the 50-token budget. The mind names it, and a worker makes it.
   - It counts as a "true form": the explanation *is* the artifact.
3. **Optional `style`**: a few tokens (mood or palette, e.g. `{"tone":"calm","hue":210}`) that any renderer, including a future diffusion skin, may interpret.

**Rejected options:**
- **Have the mind emit code in every Scene:** thousands of tokens and tens of seconds. That breaks real time and makes the screen unauditable.
- **Latent tokens or pixels in the contract:** tied to one model, not swappable, cannot be logged meaningfully. That breaks principle 6.
- **Adopt A2UI wholesale:** it is a widget catalog (buttons, forms), the opposite of "things in their true form". Borrow its streaming ideas (flat id list, patches, data binding) and leave the widgets.

---

## 5. Concrete next build step

**Status (2026-11-29):** steps 1 and 2 are built on branch `genui-view` — measured (§6), `view` things in proto and the shell, `scene.patch`, the mind writes views itself (inline, not via a worker). See [../decisions.md](../decisions.md).

**"Scene patches + generated views", measured.**

1. **Measure first.** Time `claude -p` from event to `scene.set` for a 50-token Scene: cold start, standard mode, and `fastMode` (credits). Write the numbers into `docs/status.md`. This decides whether the local fast model is needed now.
2. **Add `view` things to `proto` and the shell.**
   - A `view` hash points to a stored HTML/SVG file, drawn in a sandboxed iframe (no network, no Tauri IPC) inside the thing's slot, fading in when ready.
   - The mind gets one tool or instruction: "to explain or show something with no true form, spawn a worker that writes a view."
3. **Done when:** saying "show me how attention works" yields a caption within the mind's normal latency, then a generated, interactive diagram appears in the canvas as a `view` thing. It is logged in the event log and replayable with `replay.mjs`. `cargo test --workspace` passes.

After that, add a local MLX scene-patcher for touch and depth reactions (target under 1 s), then experiment with a CoreML one-step ControlNet skin over the depth galaxy.

---

## 6. Measured (2026-11-29)

*Measured* on the owner's Mac (M4 Pro), `claude` 2.1.295 on the subscription (never the API), called the way the mind calls it: `claude -p --strict-mcp-config --tools "" --system-prompt …`, cwd `/tmp`, one fresh process per call, sequential. Wall clock from spawn to exit. 6 runs per cell (5 for `--effort low`). Aliases resolved to `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`; no flag = `claude-opus-5-5[1m]`.

- **(a) scene**: one Scene JSON line, ~260 B (about 70 visible tokens).
- **(b) view**: a self-contained HTML/SVG sleep chart with hover, 1.1–1.5 KB, `--output-format json`.
- **(c) view, streamed**: the same with `--output-format stream-json --verbose --include-partial-messages`; "first" is the first visible `text_delta`.

| Model | (a) scene total | (b) view total | (c) view total | (c) first text | view size / out tokens* |
|---|---|---|---|---|---|
| haiku | 2.6 / 3.9 s | 5.5 / 8.3 s | 7.5 / 8.7 s | 5.1 / 6.0 s | 1.35 KB / 1.1–1.7k |
| **haiku `--effort low`** | **2.0 / 3.0 s** | — | **4.0 / 4.5 s** | **0.83 / 1.0 s** | 1.35 KB / 680 |
| sonnet | 2.8 / 3.2 s | 6.1 / 6.5 s | 6.0 / 6.3 s | 1.2 / 1.5 s | 1.29 KB / 720 |
| sonnet `--effort low` | 2.7 / 2.8 s | — | 5.8 / 6.3 s | 1.3 / 1.5 s | 1.12 KB / 620 |
| opus | 3.2 / 5.0 s | 11.6 / 13.5 s | 8.3 / 10.7 s | 1.3 / 2.6 s | 1.48 KB / 830 |
| default (opus 1M) | 2.6 / 2.8 s | 8.0 / 12.0 s † | 9.0 / 11.1 s † | 1.0 / 3.7 s | 1.45 KB / 780 |

Cells are **median / p90**. \* output tokens include thinking. † 4 of 12 view runs on the default model returned an empty result (success, ~600 tokens out, no text); medians are over the 8 that answered.

**End to end through the real mind** (`entity run --no-senses --no-depth`, full `rules.md` context, headless Chrome on the shell, `you.said` → frame on screen):

| Mind | "Show me my sleep this week as a picture…" → view on screen | "Show it against an 8 hour goal…" → updated view |
|---|---|---|
| sonnet (the default `ENTITY_MIND_MODEL`) | **9.0 s** (1.6 KB view) | **12.7 s** (`scene.patch`, 2.1 KB) |
| haiku | 11.7 s | 4.1 s (sent a whole `scene.set` with the same id, not a patch; same effect on screen) |

**What it means**

- The floor is the CLI plus the first token, about **2 s** for anything. A 5x longer answer (scene → view) costs only about 2x the time. Output length is not the main cost; thinking is (haiku at default effort thinks for 1–1.7k tokens before writing, so its first visible text comes at 5 s; `--effort low` removes that and makes it the fastest at 0.8 s to first text, 4 s for a whole view).
- Streaming does not make a view appear sooner unless the renderer can draw partial HTML. It lets the caption ("Drawing it now.") arrive at about 1 s.
- A view is a **4–12 s** thing on the subscription CLI today. That is fine for "show me" (the caption covers the wait) and too slow for anything on the touch/hover path. A 50-token Scene patch at 2–3 s is still too slow for touch too; the local fast model from §3 is still needed for that.
- Not measured: fast mode (`fastMode`, credits only — not spent without the owner's say), cold first-call after boot, and a persistent CLI session (`--input-format stream-json`) that would skip the ~2 s spawn.

---

## 7. Measured: a small local model as the "fast hand" (2026-11-29)

*Measured* on the owner's Mac (M4 Pro, 24 GB), mlx-lm 0.32.2 / MLX 0.32.5 via `uv`, 4-bit MLX weights, greedy decoding. The task: given the current Scene (fake fixtures, 0.3–1.5 KB, view HTML replaced by `[view]`) and a touch `{"touch": id, "gesture": "tap|hold|drag|throw|pull-back"}`, emit one patch line (`caption`, `focus`, `things[{id, open, sub}]`). The rules plus 3 example turns (~690 tokens) are prefilled once into a KV cache that each touch copies; the reply is prefilled with `{"caption":"` and stops at the first balanced object. 12 cases × 2 runs = 24 per model, after one warm-up. *valid* = parses and only touches known ids with allowed fields; *right* = the gesture's meaning (tap/hold/drag focus the touched thing, throw/pull-back clear it); *caption* = the caption shares a word with the touched thing.

| Model (mlx-community, 4-bit) | Size | Load (cached) | First token med / p90 | **Patch total med / p90** | Valid | Right | Caption |
|---|---|---|---|---|---|---|---|
| **Qwen3.5-0.8B** | 0.65 GB | 0.9 s | 62 / 80 ms | **210 / 234 ms** | 24/24 | 22/24 | 22/24 |
| Llama-3.2-1B-Instruct | 0.71 GB | 1.1 s | 77 / 96 ms | 222 / 270 ms | 22/24 | 18/24 | 18/24 |
| gemma-3-1b-it-qat | 0.77 GB | 1.8 s | 68 / 92 ms | 300 / 440 ms | 4/24 | 0/24 | 4/24 |
| Qwen3-1.7B | 0.98 GB | 0.9 s | 134 / 179 ms | 343 / 392 ms | 24/24 | 22/24 | 24/24 |
| Qwen3.5-2B | 1.75 GB | 1.4 s | 130 / 172 ms | 396 / 479 ms | 20/24 | 18/24 | 18/24 |
| Qwen3-4B-Instruct-2507 | 2.28 GB | 1.5 s | 329 / 443 ms | 845 / 926 ms | 22/24 | 22/24 | 22/24 |

About 35–55 output tokens per patch. Llama-3.2-3B was not measured (stopped when the scope changed).

**What it means.** A local model is 10× faster than `claude -p` (210 ms vs ~2 s) and good enough at the JSON. But 210 ms is 13 frames, its choices are not deterministic in meaning (wrong thing captioned 2/24 times on the best model), and nothing about opening, moving or stacking a thing needs language. The owner's call (2026-11-29): **no model on the interaction path.** The hand is plain code with a fixed grammar ([../interaction.md](../interaction.md)); measured input → drawn **6.5 ms median, 14 ms max** in headless Chrome, every gesture in the first frame. A local model could still return later for the *mind's* side (a fast first caption or a draft view), never for the hand.

---

## Sources

**Clicky**
- [HeyClicky](https://www.heyclicky.com/)
- [YC launch](https://www.ycombinator.com/launches/QNN-this-is-heyclicky-an-ai-buddy-that-lives-next-to-your-computer-cursor)
- [farzaa/clicky](https://github.com/farzaa/clicky)
- [Real-time graphics launch](https://x.com/i/web/status/2115593097044426997)
- ["Token efficient"](https://x.com/i/web/status/2115612873661849844)
- [Origin story](https://x.com/i/web/status/2125349619970560034)
- [How Clicky works (third-party)](https://isaacflath.com/building/how-clicky-works)

**Fast inference**
- [OpenAI Ultrafast](https://community.openai.com/t/build-ultrafast-with-astra-in-codex-and-the-api/1402393)
- [Codex speed](https://learn.chatgpt.com/codex/speed)
- [OpenAI pricing](https://developers.openai.com/api/docs/pricing)
- [Cerebras × GPT-5.6 Sol](https://cerebras.ai/blog/how-cerebras-serves-gpt-5-6-sol-at-up-to-750-tokens-per-second)
- [Ultrafast retirement report](https://x.com/i/web/status/2118639305962950931)
- [Claude fast mode](https://code.claude.com/docs/en/fast-mode)
- [Gemini 4 Hydrogen](https://wccftech.com/googles-flash-class-gemini-4-hydrogen-is-now-the-cheapest-fastest-model-in-vals-ais-top-6-as-sundar-pichai-touts-its-2-5x-faster-response-times/)
- [Mercury 2.5 (Artificial Analysis)](https://artificialanalysis.ai/models/mercury-2-5)
- [DiffusionGemma](https://blog.google/innovation-and-ai/technology/developers-tools/diffusion-gemma-faster-text-generation/)
- [LLaDA 2.0](https://lmsys.org/blog/2025-12-19-diffusion-llm)
- [Cerebras pricing](https://www.morphllm.com/cerebras-pricing)
- [Groq pricing](https://www.morphllm.com/groq-pricing)
- [EAGLE-3](https://arxiv.org/html/2503.01840v3)
- [Adaptive speculative decoding](https://arxiv.org/html/2601.11580v1)
- [Apple Foundation Models updates](https://machinelearning.apple.com/research/apple-foundation-models-2025-updates)
- [Qwen3-4B on M4 Pro](https://llmcheck.net/models/qwen-3-4b-on-m4-pro/)

**Generative UI**
- [A2UI 1.0](https://developers.googleblog.com/en/a2ui-10-build-delightful-fast-reliable-agentic-experiences/)
- [A2UI spec](https://a2ui.org/specification/v0.9-a2ui/)
- [json-render](https://github.com/vercel-labs/json-render)
- [InfoQ on json-render](https://www.infoq.com/news/2026/03/vercel-json-render)
- [OpenUI](https://raw.githubusercontent.com/thesysdev/openui/main/README.md)
- [AG-UI on AWS](https://aws.amazon.com/blogs/machine-learning/build-generative-ui-for-ai-agents-on-amazon-bedrock-agentcore-with-the-ag-ui-protocol/)
- [MCP Apps SEP-1865](https://modelcontextprotocol.io/seps/1865-mcp-apps-interactive-user-interfaces-for-mcp)
- [Apps SDK changelog](https://developers.openai.com/apps-sdk/changelog)
- [Google Generative UI](https://research.google/blog/generative-ui-a-rich-custom-visual-interactive-user-experience-for-any-prompt/)
- [Claude visuals](https://claude.com/blog/claude-builds-visuals)
- [OpenAI visual explanations](https://openai.com/index/new-ways-to-learn-math-and-science-in-chatgpt)
- [Willison on code-driven illustrations](https://simonwillison.net/2026/Nov/28/code-driven-ai-illustrations/)

**Pixels**
- [Runway Solaris](https://runway.com/news/research/introducing-solaris)
- [Solaris paper](https://www.alphaxiv.org/abs/2609.00776)
- [DoubleDiamondHQ episode](https://www.youtube.com/watch?v=xeHmhhadE5U)
- [NeuralOS](https://arxiv.org/html/2507.08800v2)
- [Genie 3](https://deepmind.google/blog/genie-3-a-new-frontier-for-world-models/)
- [Genie 4](https://techcrunch.com/2026/10/27/googles-genie-4-world-model-adds-audio-more-realistic-worlds-and-real-time-steering/)
- [Decart Mirage](https://decart.ai/publications/mirage)
- [Decart pricing](https://docs.platform.decart.ai/getting-started/pricing)
- [Odyssey-2](https://odyssey.ml/the-gpt-2-moment-for-world-models)
- [World Labs RTFM](https://worldlabs.ai/blog/rtfm)
- [Matrix-Game 2.0](https://arxiv.org/abs/2508.13009v2)
- [SANA-Sprint](https://arxiv.org/abs/2503.09641)
- [FLUX.2 klein](https://bfl.ai/blog/flux2-klein-towards-interactive-visual-intelligence)
- [StreamDiffusionV2](https://arxiv.org/abs/2511.07399v1)
- [CoreML real-time img2img](https://www.alphaxiv.org/abs/2605.16259)
- [SnapGen](https://snap-research.github.io/snapgen)
- [Flipbook](https://korben.info/en/flipbook-web-browser-ai-generated-images.html)
- [GPU pricing](https://lambda.ai/pricing)
