# Generative UI & Auto-Generative Visual Interfaces — SOTA Synthesis for Entity

> **Date:** 2027-01-01  
> **Scope:** Unifying Aryan's personal taste (X Bookmarks + Apple Notes + `docs/entity-canvas-spec.md`) with 2025–2026 SOTA research (arXiv, GitHub, runtime protocols) to architect **Entity's Live Visual Companion** — real-time, bespoke, physically intuitive visuals co-generated as Entity speaks (<1s latency, zero SaaS slop).  
> **Builds on:** [`docs/entity-canvas-spec.md`](../entity-canvas-spec.md) · [`docs/research/generative-ui.md`](./generative-ui.md) · [`docs/research/primate-interface.md`](./primate-interface.md)

---

## 1. What Aryan's Own Bookmarks & Notes Already Point Toward

Mining `entity-recall` across X Bookmarks (`--source x`) and Apple Notes (`--source note`) reveals a **single, unusually coherent aesthetic & systems thesis**:

| Signal | Source | Core Takeaway for Entity |
|---|---|---|
| **Voice → Real-Time Graphics (No Chat)** | `@FarzaTV` (`x://tweet/2115593097044426997`, HeyClicky) · `@nicbstme` (`x://tweet/2131899942927257773`, Mac Jarvis + GPT-Realtime-2) | *"Voice to GenUI (vs just text) is very pleasant to use."* Emit a compact, token-efficient drawing DSL into a local overlay/3D runtime — no chat wall. |
| **Zero Tailwind/shadcn Slop** | `@zack_overflow` (`x://tweet/2114421296604008847`) | Reject generic rounded-card Apple/Linear SaaS boilerplate. Talking to an AGI should feel tactile, purposeful, and futuristic. |
| **Liquid Software Inside Solid Invariants** | `@gakonst` (`x://tweet/2133596759859327200`) | When code cost → 0, UI becomes **liquid** (generated/mutated per turn) *inside a solid world of specs and invariants* (Entity's Scene contract + visual laws). |
| **Game-Feel & Perceived Latency** | `@poteto` (`x://tweet/2128224903812006072`) | Borrow *coyote time, hitstop, impact frame, optimistic UI, progressive disclosure, information scent* — motion must feel physically grounded, never floaty vaporware. |
| **Code-Driven Motion & Taste Extraction** | `@Ibelick` (`x://tweet/2128766346716500384`, `2129174397495747053` *extract-taste*, Evangelion HUD in code) · `@chetaslua` (`2126972154621440211`) · `@finnardley` (`2114305886420086817`) · `@treyscalez` (`2124805520263422440`) | Bespoke Canvas/WebGL/SVG motion engines (Vox / Kurzgesagt / Evangelion HUD grammar) generated directly in code beat static slides or blurry bitmaps. |
| **Speech-Driven "Live Edit"** | Apple Notes `note://apple/8802` (*Future of interfaces*), `note://apple/6790` (*Ideal UI is 10 steps ahead*), `note://apple/8697` (*Notes for the video*) | *"As the computer speaks, it makes an edit of an interface maximizing for enjoyment & understanding"* — coherent 3rd-person physical space, constructive buildup. |

---

## 2. External SOTA Survey (2025–2026) — Filtered Against Entity's Principles

*Excluded: shadcn/Tailwind SaaS dashboard generators (v0, boilerplate card catalogs). Included: only primitives that enable **sub-second, continuous-motion, physically grounded visual synthesis**.*

### A. Compact Scene DSLs & Streaming Protocols (Sub-Second Tier 1)
| System / Paper | What It Solves | What Entity Should Steal |
|---|---|---|
| **OpenUI Lang** (`thesysdev/openui`, 2026) | Moved off nested JSON because latency scales linearly with tokens and malformed JSON forces retries. Line-oriented DSL cuts token count ~2.4× vs JSON. | **Line-oriented streaming Scene DSL** (JSONL / compact opcodes) so the canvas starts animating on the **first 20–40 tokens** (~150–400 ms) while Entity is still speaking. |
| **Google A2UI 1.0** (`a2ui.org`, Nov 2026) | Flat ID-keyed component/node stream (`createSurface` / `updateComponents` / `updateDataModel`) with out-of-order streaming and JSON Pointer bindings. | **Flat ID-keyed `Scene` patch protocol** — every physical object keeps one persistent ID & coordinate across turns (enforces Primate Rule 1 & 2: nothing teleports). |
| **AG-UI** (`ag-ui-protocol/ag-ui`) | Standard bi-directional SSE/event transport streaming state deltas & UI patches between agent backend and canvas frontend. | Lightweight SSE patch stream (`scene_patch` + `speech_beat` + `thread_state`) with zero polling lag. |
| **HeyClicky Real-Time Graphics** (Oct 2026) | Fast frontier model emits a compact drawing format; local native/WebGL runtime draws live overlays, diagrams & 3D scenes in seconds. | **Two-tier split:** compact symbolic primitives for <1s instant motion + async codegen escape hatch for bespoke mechanisms. |

### B. Malleable Data Models & Render-in-the-Loop Visual Synthesis (Tier 2)
| System / Paper | Key Contribution | What Entity Should Steal |
|---|---|---|
| **Cao et al. — Generative & Malleable UIs with Evolving Task-Driven Data Models** (CHI / arXiv 2025–2026) | Instead of throwaway code, LLM maintains an evolving **task/data schema** bound to live visuals so follow-up voice commands mutate the *model* without tearing down the canvas. | Persistent **Visual World State** (`~/.entity/cos/canvas_scene.json` + patch log) so saying *"zoom into stage two"* or *"compare against yesterday"* mutates the live scene instead of regenerating from scratch. |
| **Gradually Generating User Interfaces** (arXiv:2601.17975) | Layered/staged synthesis that reveals structure progressively and lets users scrub/rewind intermediate layers. | Matches Entity Law 1 (**Empty-Canvas Constructive Buildup**): reveal one causal mechanism per spoken beat. |
| **Render-in-the-Loop & CANVAS** (arXiv 2026) | Fixes blind open-loop SVG/Canvas codegen (overlapping text, broken occlusion) by rendering intermediate states and running visual self-feedback before finalizing. | **Closed-loop visual eval** (just like `scripts/entity_canvas_eval.py`): headless screenshot + VLM/assertion critique on any generated Tier-2 custom view before promoting it. |
| **LiveSVG** (SIGGRAPH Asia / `levymsn/LiveSVG`) | Animates clean semantic vector graphics with dual-level motion (global homography + local Bézier deformation) rather than brittle raw animation code. | Keep visual primitives **vector/procedural** (crisp text, zero bitmap blur) with physics/easing handled deterministically by the local 60fps engine. |
| **AsyncVoice Agent** (IEEE ASRU / arXiv:2510.16156) | Decouples streaming LLM planning from the voice frontend so narration, visual planning, and barge-in happen concurrently without blocking TTS. | **Parallel Voice + Visual Sidecar:** Entity's voice reply streams immediately to Phonon TTS while a fast sidecar emits a 40–120 token `ScenePatch` in parallel (<500 ms). |
| **tldraw AI Canvas Runtime** (`tldraw/tldraw`) & **Ink & Switch** (*Patchwork / PlayBook*) | Persistent spatial coordinate canvas where agents read, draw, and mutate shapes programmatically. | Spatial permanence: finished artifacts & diagrams can dock into a persistent spatial sphere instead of vanishing. |

### C. Fast-Token Inference & Pixel/World Models (Tier 3 Horizon)
- **Fast-token routing (already viable today):** MLX local 4B (~0.7s for 50 tokens), Cerebras / Groq (~0.1–0.3s for 50 tokens), Diffusion LLMs like **Mercury 2.5 / DiffusionGemma / LLaDA 2.1** (700–1,000+ tok/s with in-place token editing — ideal for patching a live scene).
- **Pixel/World Models (Runway Solaris arXiv:2609.00776, Genie 4, NeuralOS ICLR 2026):** Still fail on **legible text**, drift over long sessions, and cost $2–$36/hr on H100s. Even Runway's own conclusion: **hybrid symbolic plan + pixel renderer, with text composited deterministically on top**.

---

## 3. Concrete Architecture Recommendation for Entity's Live Visual Companion

To achieve **<1s bespoke visuals as Entity speaks** with **zero vaporware** and clean readiness for the upcoming new model:

```text
Aryan speaks ─▶ entity-cos (voice turn)
                    │
                    ├──▶ Phonon TTS (immediate audio, 0ms visual blocking)
                    │
                    └──▶ Visual Director Sidecar (async, parallel, ~300–700ms)
                              │
                              ├─[Fast Path: 40–120 tok ScenePatch JSONL]────────┐
                              │  Emits typed physical primitives:               │
                              │  • conduit(from, to, packets, rate, color)      │
                              │  • wave(x, y, freq, phase, cancel_with)         │
                              │  • gauge(target, value, expected, status)       │
                              │  • timeline(arcs[], needle_now)                 │
                              │  • compare(left_wave, right_wave)               │
                              │  • beat_focus(beat_idx, highlight_ids[])        │
                              │                                                 ▼
                              └─[Deep Path: Tier-2 Custom View (2–8s)]──▶ Local 60fps Canvas Runtime
                                 Triggered only when user asks to           (entity-canvas-live.py)
                                 "visualize / diagram / simulate X"         • L0: Deterministic 60fps
                                 Writes sandboxed Canvas/WebGL HTML           physics, easing, crisp
                                 + headless render-in-the-loop check          speech-synced captions
                                                                            • L1: Sandboxed iframe for
                                                                              Tier-2 custom explainers
                                                                            • L2/L3 (future): Swappable
                                                                              WebGPU / world-model skin
```

### Why This Beats Both Static Dashboards and Raw Codegen
1. **Sub-Second Co-Generation (Fast Path):** Instead of hardcoding topic regexes (which caused v0.3's stray-"health" bug) OR waiting 15 seconds for full HTML generation, a lightweight **Visual Director** emits a tiny **40–120 token `ScenePatch`** into `~/.entity/cos/canvas_scene.json` (or direct SSE) in parallel with Entity's voice reply. Because it only uses **purposeful physical primitives** (conduits, waveforms, calibrated dials, A/B overlays, beat-linked nodes), it is physically incapable of outputting shadcn card slop or lava-lamp vaporware.
2. **Speech-Beat Synchronization:** Each `ScenePatch` binds visual focus directly to `beat_idx` (e.g., Beat 1 highlights the MacBook mic wave, Beat 2 highlights the inverted cancellation wave, Beat 3 highlights the T3 execution conduit) — delivering Aryan's *"TikTok edit for understanding"* live while Entity talks.
3. **Zero Blocking on Voice Daemons:** Voice audio never waits for visuals. If the Visual Director emits nothing (routine chit-chat), the canvas calmly holds the grounded **Entity Core + Live T3 Execution Loop** with progressive 155–185 WPM captions.
4. **Drop-In New-Model Upgrade Path:** When the new fast/high-taste model drops, we swap **only** the Visual Director & Tier-2 generator behind the exact same `ScenePatch` contract — zero rewrite of the 60fps canvas runtime, audio sync, or T3 telemetry plumbing.

### Immediate Next Steps (When Ready for Refactor)
1. **Define `ScenePatch` v1 schema** (~8 physical primitives: `conduit`, `node`, `wave`, `dial`, `compare`, `grid`, `gauge`, `beat_bind`) in `entity-canvas-live.py`'s renderer.
2. **Wire an async Visual Director hook** in `entity-cos` (only on substantive turns, non-blocking, writing `~/.entity/cos/canvas_scene.json` with `ttl_sec` so ephemeral diagrams gracefully recede back to the live T3 loop).
3. **Add Tier-2 `view_url` slot** so deep bespoke explainers (like `entity-physical-walkthrough.html` or 3D WebGL cutaways) mount seamlessly inside the same live window with `Space` freeze and `Esc` dismiss.
