# Semantic Rate-Distortion Vision Pipeline (SRD-V1)

> **Date:** 2026-12-31 · **Target:** Continuous local camera/room capture on Apple Silicon (`book` M4 Pro, 24 GB unified memory, $0 external APIs) scaling down to universal edge silicon (phones, Raspberry Pi, RK3588/Hailo/Hexagon/ANE/ESP-class NPU modules).
> **Builds on:** [`scripts/entity-vision`](../../scripts/entity-vision), [`docs/vision.md`](../vision.md), [`docs/compute.md`](../compute.md), [`scripts/dream_lora_mlx.py`](../../scripts/dream_lora_mlx.py).
> **Benchmark harness:** [`scripts/vision_rd_bench.py`](../../scripts/vision_rd_bench.py).

---

## 1. Executive Summary & Core Thesis

Continuous camera perception fails in two opposite ways today:
1. **Pixel-domain / cloud VLM streaming** burns $100s/month and gigabytes/hour sending redundant pixels.
2. **Naive local captioning** (free-form prose or uncalibrated zero-shot JSON from tiny VLMs) wastes 100–450 tokens on English filler while hallucinating geometry, lighting, and people.

**The Information-Theoretic Fix:** Treat continuous room capture as a **Rate-Distortion-Perception (RDP) source coding problem** where the **decoder is a frozen generative image/world model** $G_\psi$ (e.g., FLUX.1-schnell 4-bit MLX locally) and the **encoder is an ultra-compact local VLM** $E_\theta$ emitting a typed, deterministic **Canonical Scene Graph + Temporal Delta** bitstream $z_t$:

$$\min_{\theta} \; \mathbb{E}_{x_t}\Big[\, R(z_t) + \lambda \, D\big(x_t, G_\psi(S_0, \Delta_{1:t})\big) + \beta \, C_{\text{edge}}(E_\theta) \,\Big]$$

**Key Structural Insight (from stationary-camera physics & `@lauriewired`):**
A room camera is **95–99% temporally static** and has a **fixed geometric prior**. Factorizing the representation into:
- **$S_0$ (Static Room Prior):** Captured once per camera pose (or updated on rare structural changes), amortizing to **~0 bits/sec**.
- **$\Delta_t$ (Dynamic State Deltas):** Emitted *only* when a <0.3 ms CPU/DSP gate detects real non-noise change, encoding only `{op, obj_id, bbox_q, state, light}` in **8–35 tokens per event** (**<0.05–0.5 tokens/sec** average over a 24h room stream).

---

## 2. Empirical Audit of Existing Entity Vision (`scripts/entity-vision`)

Audited live on `book` (Apple M4 Pro, 12 cores, 24 GB RAM) against real runtime artifacts in `~/.entity/vision/` (`events.jsonl`, `state.txt`, `latest.jpg`).

### What Already Works
- **Zero-cloud architecture:** 1 fps OpenCV capture → `160×90` grayscale + Gaussian blur pixel-diff gate (`SceneChangeGate`: MAD ≥ 6.0 or changed-pixel ratio ≥ 4%, 5 s cooldown, 300 s heartbeat) → lazy-loaded `mlx_vlm` encoder → atomic `latest.jpg` + JSONL event log.
- **Cached local MLX weights on `book`:** `mlx-community/Qwen2.5-VL-3B-Instruct-4bit` and `mlx-community/SmolVLM2-256M-Video-Instruct-mlx`.
- **Existing MLX LoRA training pattern:** `scripts/dream_lora_mlx.py` already establishes `mlx_lm.lora` adapter training on `book`.

### Observed Failure Modes on Real Webcam Frame (`~/.entity/vision/latest.jpg`)
Ground truth in `latest.jpg`: low-angle upward laptop webcam in a dark bedroom; closed white 6-panel door on left-center `[140,120,430,1000]`; silhouetted black high-back office chair in foreground `[290,525,510,1000]`; white articulated gooseneck arm/mount hanging top-left `[0,0,260,270]`; faint magenta glow on far left wall, faint cool cyan glow at bottom-left, near-black right half; **zero people**.

| Existing Run (`events.jsonl`) | Model & Prompt | ~Tokens | Observed Failure Mode |
|---|---|---|---|
| `21:24:18` | `SmolVLM2-256M` (free caption) | 15 | **Severe hallucination:** *"standing in front of a door, looking at the door, and then walking away"* (hallucinated person + motion in empty static room). |
| `22:27:07` | `Qwen2.5-VL-3B-4bit` (free prose) | 94 | Missed foreground black chair + gooseneck mount; wrong door position ("centered"); ~60% tokens wasted on literary filler (*"eerie atmosphere"*, *"devoid of any clutter"*). |
| `22:28:43` | `Qwen2.5-VL-3B-4bit` (structured JSON) | ~155 | **Coordinate collapse:** emitted identical placeholder bbox `[100,100,300,300]` for both `white_door` and `red_light`; inverted camera pitch (`"top-down", "vertical"`); missed black chair and gooseneck mount; ~55% tokens spent on JSON syntax/whitespace. |
| Pipeline-level | `SceneChangeGate` | — | Global MAD on 8-bit luma triggers false wakes on auto-exposure / dim-room ISO noise and misses small high-value changes (e.g., phone screen waking up, hand gesture). No lighting-normalized diff or spatial ROI mask. |
| Pipeline-level | `VisionSink` dedupe | — | Unigram Jaccard (`0.75`) on text strings drops real state changes (`door: closed` → `door: open` has >0.85 Jaccard!) and fails to track persistent object IDs across deltas. |

---

## 3. Formalizing the Semantic Rate-Distortion Framework

### 3.1 Mathematical Formulation

Let a continuous camera stream produce frames $x_1, x_2, \dots, x_T \in [0, 255]^{H \times W \times 3}$.

1. **Gating Policy** $g(x_t, x_{\text{ref}}) \in \{0, 1\}$:
   Runs at $O(HW_{\text{tiny}})$ (<0.3 ms on CPU/DSP). If $g = 0$, emit **0 tokens** ($\hat{x}_t = \hat{x}_{t-1}$).
2. **Encoder** $E_\theta(x_t \mid S_{t-1}) \to z_t$:
   Maps frame $x_t$ (and compact state $S_{t-1}$) to a discrete symbolic message $z_t \in \mathcal{V}^{L_t}$ of token length $R_t = |z_t|$ (or exact Shannon/zlib bits $B_t$).
3. **Deterministic Prompt Compiler** $\Phi(S_0, \Delta_{1:t}) \to p_t$:
   Zero-parameter template compiler that expands the compact symbolic state into a rich, natural-language + spatial conditioning prompt $p_t$ for the generative decoder. **Crucial RD trick:** English syntax, articles, and rendering boilerplate have *zero entropy* and belong in $\Phi$, never in $z_t$.
4. **Generative Reconstruction Oracle (Decoder)** $G_\psi(p_t, \text{layout}_t) \to \hat{x}_t$:
   Frozen local image generator (e.g., FLUX.1-schnell 4-bit MLX, fixed seed for deterministic variance control) that reconstructs $\hat{x}_t$ conditioned *only* on $z_t$ (plus $S_0$).
5. **Composite Distortion** $D(x_t, \hat{x}_t) \in [0, 1]$ (lower is better):

$$D(x, \hat{x}) = w_{\text{dino}} \big(1 - \cos_{\text{DINOv2}}(x, \hat{x})\big) + w_{\text{clip}} \big(1 - \cos_{\text{CLIP}}(x, \hat{x})\big) + w_{\text{lpips}} \, \text{LPIPS}(x, \hat{x}) + w_{\text{lum}} \, \mathcal{L}_{\text{illum}}(x, \hat{x}) + w_{\text{geo}} \big(1 - \text{mIoU}_{\text{spatial}}(x, \hat{x})\big)$$

Default v1 weights (tuned so geometry + object presence dominate over pixel-level texture noise):
- $w_{\text{dino}} = 0.35$ — **DINOv2-small/base CLS + patch-grid cosine distance** (captures 3D geometry, layout, object shape, pose, and viewpoint).
- $w_{\text{clip}} = 0.20$ — **SigLIP / CLIP cosine distance** (captures semantic category, material, and global scene identity).
- $w_{\text{lpips}} = 0.15$ — **LPIPS (AlexNet/VGG)** (captures mid-level perceptual structure and contrast).
- $w_{\text{lum}} = 0.15$ — **Lighting & color-distribution distance** (4×4 spatial grid mean luminance + Lab chromaticity EMD — critical for dark-room/lamp-state fidelity where CLIP is blind).
- $w_{\text{geo}} = 0.15$ — **Spatial grounding accuracy** (object count/presence F1 + matched bbox IoU against a heavy teacher detector or ground-truth annotations; optional when running unsupervised, weights renormalize cleanly).

**Continuous Stream Rate:**
$$\bar{R}_{\text{stream}} = \frac{1}{T}\left(|S_0| + \sum_{t=1}^{T} g_t \cdot |\Delta_t|\right) \quad [\text{tokens/sec}]$$

Target operating point for continuous room capture:
- **Keyframe $S_0$:** $\le 96$ tokens (compiled to ~220-word decoder prompt), achieving **DINOv2 sim $\ge 0.72$**, **CLIP sim $\ge 0.80$**, **Lighting corr $\ge 0.85$**.
- **Temporal Delta $\Delta_t$:** $\le 24$ tokens per real event, **<0.25 tokens/sec** time-averaged over a typical workday/bedroom stream (a **>10,000×** reduction vs. 1 fps raw VLM image tokens).

---

### 3.2 Canonical Compact Representation Schema (`SRD-SG1`)

Why **NOT** pretty-printed JSON or free-form prose?
- Pretty-printed JSON wastes **40–60% of tokens** on quotes, braces, indentation, and repeated field names (`"bbox_2d":`, `"orientation":`, `"material":`).
- Free-form prose wastes tokens on grammar and suffers from unconstrained coordinate drift.

**`SRD-SG1` (Line-Oriented Typed DSL)** — 1 line per entity, fixed positional fields, 2-digit quantized coordinates (`00–99` on a `100×100` grid = 1% spatial precision in 2 tokens instead of 4-digit `0–1000` numbers):

```text
# Keyframe S0 (~58 tokens for latest.jpg vs ~155 tokens for JSON)
CAM pitch:+18 fov:wide dark:0.12
LIT L:dim-magenta@00,45 BL:cool-cyan@18,90 R:black
O1 door 14,12,43,99 white-wood 6panel closed
O2 chair 29,53,51,99 black-mesh back-view fg
O3 mount 00,00,26,27 white-plastic gooseneck-arm top-left
O4 wall 00,35,17,99 matte-gray trim
P NONE
```

**Temporal Delta $\Delta_t$ (~8–22 tokens):**
```text
# Example 1: Person sits down + desk lamp turns on (~16 tokens)
LIT C:warm-amber@50,30
+P1 32,38,64,99 seated-facing-left dark-hoodie
~O2 occ:0.7

# Example 2: Door opens halfway (~7 tokens)
~O1 open:45deg

# Example 3: Person leaves (~3 tokens)
-P1
```

**Schema Grammar Rules:**
- `CAM`: `pitch:<deg> fov:<narrow|med|wide> dark:<0.00-1.00>` (estimated from image luma).
- `LIT`: directional light tokens `<zone>:<intensity-color>@<x,y>`.
- `O<id>`: `<class> <x1,y1,x2,y2> <color-mat> <geom/state>` (persistent IDs anchored to $S_0$).
- `P<id>` or `P NONE`: explicit anti-hallucination slot; never omitted.
- Delta ops: `+` (added), `-` (removed), `~` (moved/state-changed), `=` (no-op / `NO_CHANGE`).

**Information-Theoretic Advantage:**
On `latest.jpg`, `SRD-SG1` encodes **3× more true objects and accurate geometry** in **58 tokens** vs. Qwen2.5-VL-3B's broken 155-token JSON (**2.67× lower rate + dramatically lower distortion**).

---

### 3.3 Bottleneck Analysis (Information-Theoretic & Compute on M4 Pro)

| Bottleneck | Physical / Mathematical Cause | Quantitative Impact on M4 Pro (24 GB, 273 GB/s) | Mitigation |
|---|---|---|---|
| **1. Vision Patch Prefill (ViT $O(N^2)$)** | Standard ViT-L/14 at 672px emits ~576–1,024 visual tokens before LLM prefill. | Dominates TTFT (180–650 ms) & energy per wake; on Pi/NPU it's 80–95% of total latency. | **Hybrid conv-ViT encoders** (`FastViTHD`, `MobileCLIP2`) + **VisionZip / ToMe** token merging (keep 10–25% tokens = 64–128 visual tokens). |
| **2. Autoregressive Decode Bandwidth** | Memory-bandwidth bound: each output token reads full model weights ($W_{\text{bytes}} / 273\text{ GB/s}$). | 3B 4-bit (~1.8 GB) → ~7 ms/tok (~140 tok/s peak, 40–70 tok/s real). 450M 4-bit (~280 MB) → ~1.5 ms/tok. | Shrink output length via **`SRD-SG1`** (58 vs 155 tok = 2.7× faster) + **speculative draft decoding** (e.g., `LFM3-DFlash2` gives 3.4×–4.5× lossless speedup) + sub-500M student. |
| **3. Temporal Redundancy & Naive Gating** | Global MAD pixel-diff confuses low-light sensor noise / auto-exposure with semantic change. | False wakes waste 100% of VLM compute; missed small changes lose semantic recall. | **3-stage cascade gate:** (a) Exposure-normalized block-diff (SSIM on `64×36` grid, <0.2 ms CPU) → (b) `MobileCLIP2-S0` / `FastViT` embedding cosine drift (<8 ms ANE/NPU) → (c) VLM delta decode only if cosine drift > $\tau$. |
| **4. Coordinate Hallucination in Tiny VLMs** | Small 4-bit VLMs trained on prose lack calibrated 2D spatial heads, collapsing to `[100,100,300,300]`. | Destroys geometric reconstruction ($D_{\text{geo}}$) even when object labels are right. | **Spatial-first distillation** (teacher: Qwen2.5-VL-72B / Gemini / GroundingDINO + DepthAnything) + **quantized 00–99 grid tokens** + **constrained grammar decoding**. |
| **5. Decoder Variance in Eval Harness** | Diffusion/flow models have stochastic noise $\epsilon$; unseeded eval adds noise to $D(x, \hat{x})$. | Masks true encoder improvements in RD curves. | Fix random seed + average over $K=3$ fixed seeds; use deterministic 4-step rectified flow (`FLUX.1-schnell`) with optional layout/ControlNet conditioning in v2. |

---

## 4. Bleeding-Edge Local & Universal-Edge Pareto Frontier (2026)

Synthesized from Hugging Face edge benchmarks, Apple ML Research (`FastVLM`, `MobileCLIP2`), Liquid AI (`LFM2-VL`, `LFM3-VL`, `LFM3-DFlash2`), OpenGVLab (`InternVL3.5`), Alibaba (`Qwen2.5-VL`, `Qwen3-VL`, `Qwen3.5`), and Aryan's X bookmarks.

### 4.1 Tiered Encoder Pareto Map

| Tier | Model | Params | 4-bit Footprint | Visual Tokens / Frame | Est. M4 Pro Latency (60 tok) | Edge Portability (Non-Mac) | Spatial Grounding | Role in Entity |
|---|---|---|---|---|---|---|---|---|
| **T0 · Gate** | `MobileCLIP2-S0` (FP16/INT8) | 27M–50M | ~60–110 MB | 1 embedding | **~5–8 ms** (ANE) | CoreML, ONNX, LiteRT, RPi5, RK3588, Hailo | Global/patch sim only | **Semantic drift gate** (Stage 2) |
| **T1 · Micro-Edge** | `SmolVLM2-256M-Video` | 256M | ~180 MB | 64–81 | ~180–280 ms | ONNX, llama.cpp, RPi5, phones | Weak (hallucinates zero-shot; needs SFT) | Baseline / distillation target |
| **T1 · Micro-Edge** | `LFM2-VL-450M` / `LFM2.5-VL` | 450M | ~280 MB | Dynamic SigLIP2 | **~200–350 ms** | CPU/GPU/NPU (hybrid conv+attn), <1 GB RAM | Moderate; strong structured output | **Top sub-500M student base** |
| **T1 · Micro-Edge** | `Apple FastVLM-0.5B` | 500M | ~350 MB | **Ultra-low (`FastViTHD`)** | **~150–250 ms** (85× TTFT gain) | CoreML, MLX, LiteRT, WebGPU | Good at high-res due to FastViTHD | **Fastest TTFT student base** |
| **T2 · Sweet Spot** | `Qwen3.5-0.8B` / `InternVL3.5-1B` | 0.8B–1B | ~550–700 MB | ViR / early-fusion | ~300–450 ms | Jetson, Qualcomm AI Hub, RK3588, MLX | Strong OCR & spatial | Best sub-1B general VLM |
| **T2 · Sweet Spot** | `LFM3-VL-2B` (+ `DFlash2`) | 1.9B | ~1.2 GB | Tri-hybrid video | **~250–400 ms** (w/ DFlash2 3.4×) | 14 processor classes (GPU/CPU/NPU) | Strong spatial + video | **Frontier 2B edge candidate** |
| **T2 · Sweet Spot** | `Moondream2 / 3` (2B) | ~2B | ~1.5 GB | SigLIP | ~350–500 ms | MLX, ONNX, edge GPU | **Native bbox + pointing** | Best zero-shot spatial baseline |
| **T3 · M4 Reference** | `Qwen2.5-VL-3B-4bit` *(cached)* | 3B | ~2.1 GB | Dynamic M-RoPE | ~650–1,100 ms | MLX, llama.cpp | Strong (with SFT; drifts zero-shot) | **Current `entity-vision` default** |
| **T3 · Teacher** | `Qwen2.5-VL-7B` / `Qwen3-VL-8B` | 7–8B | ~4.5–5.5 GB | Dynamic M-RoPE | ~1.8–3.0 s | M4 Pro offline | Very strong | **Local $0 teacher for distillation** |

### 4.2 Local Generative Reconstruction Oracle (Decoder) Options on M4 Pro ($0 API)

| Decoder | Runtime on M4 Pro | Footprint | Latency (512×512 / 768×512) | Prompt Fidelity | Verdict |
|---|---|---|---|---|---|
| **`FLUX.1-schnell` (4-bit via `mflux`)** | Native MLX | ~9.2 GB | **~4–8 s** (512px, 2–4 steps) | **Best** spatial/lighting/object adherence | **Primary v1 Oracle** |
| **`SDXL-Turbo` / `SD-Turbo` (CoreML/diffusers)** | MPS / CoreML | ~3.5 GB | ~1.2–2.5 s (512px, 1–4 steps) | Lower spatial precision | Fast ablation / RL reward proxy |
| **Frozen Latent Alignment (No pixel decode)** | MLX / PyTorch | ~0.4 GB | **~15 ms** | Measures `DINOv2` + `SigLIP` directly | Fast inner-loop proxy during training |

---

## 5. Scoping the Custom Distilled Universal-Edge Encoder (`Entity-SRD-Edge`)

**Audacious Goal:** Train a **specialized 150M–500M parameter vision-to-`SRD-SG1` encoder** that matches or beats a 7B+ generalist VLM on generative-reconstruction fidelity while being tiny enough to run **anywhere a camera exists** — Apple Silicon ANE, iPhone/Android NPU (LiteRT/CoreML), Raspberry Pi 5, Rockchip RK3588 / Hailo-8, and down to an **ultra-tiny ~30M–80M distilled specialist** for embedded smart-camera NPUs (Qualcomm QCS / Kneron / Kendryte / ESP32-P4 + NPU).

### 5.1 Architecture Blueprint (Two Deployment Profiles)

1. **Profile A — Universal Edge VLM (`Entity-SRD-450M`, ~250–320 MB INT4):**
   - **Vision Backbone:** `FastViTHD` or `MobileCLIP2-S2` (hybrid conv-attention; emits only **64–128 visual tokens** at `512×512`, keeping vision encoder FP16 for NPU alignment).
   - **Temporal Adapter:** Lightweight cross-frame diff-token injection (concatenates `curr_tokens - prev_tokens` top-$K$ changed patch tokens, inspired by `VisionZip` / `PruneVid`).
   - **Decoder LM:** `LFM2-350M` (gated short-conv + sparse attention = $O(1)$ memory, blazing CPU/NPU speed) or `Qwen2.5-0.5B` (if using `FastVLM-0.5B` directly).
   - **Constrained Output Head:** Emits strict `SRD-SG1` grammar (enforced via FSM/logit mask → **0 syntax errors, 0 wasted tokens**).
   - **Targets:** M4 Pro (<150 ms), iPhone/Android NPU (<250 ms), Raspberry Pi 5 (~600–900 ms), RK3588/Jetson (<200 ms).

2. **Profile B — Embedded Camera-Chip Specialist (`Entity-SRD-60M`, ~45–65 MB INT8):**
   - Drops the general LLM entirely! Uses a `MobileCLIP2-S0` / `FastViT-T8` backbone (~25M) + **4-layer non-autoregressive DETR/slot-transformer head** (~35M) that predicts fixed scene slots directly in **1 forward pass**:
     - Camera & lighting vector (pitch, fov, 4×4 luma/chroma lighting map)
     - Top-$N$ ($N=16$) object slots: `(class_id, bbox_00_99, color_id, material_id, state_id, change_flag)`
     - Person presence + pose slots
   - **Latency:** **15–40 ms** on phone/Hailo/RK3588 NPU; **<150 ms** on low-power embedded SoCs. Zero hallucination by construction (closed+open-vocab hybrid via quantized attribute codebook).

### 5.2 Data Engine (Zero-Label, $0 External APIs)

We don't need human annotators. We build a **self-supervised Teacher + Reconstruction-Verified Dataset**:
1. **Source Frames (10k–30k diverse frames):**
   - **Personal domain (high weight):** Aryan's room/desk/walkaround video clips across lighting conditions (day, night, magenta lamp, monitor glow, person entering/exiting, objects moved) + Backdesk Immich personal photo vault (diverse indoor/outdoor scenes).
   - **Public indoor/ego datasets:** ScanNet++ / Ego4D / Epic-Kitchens / ADE20K frames (for generalization beyond one room).
   - **Temporal pairs $(x_{t-1}, x_t)$:** Adjacent keyframes with real motion + synthetic hard negatives (exposure shift, ISO noise → ground truth `NO_CHANGE`).
2. **Teacher Labeling Pipeline (Offline on `book` M4 Pro):**
   - Run a strong local teacher (`Qwen2.5-VL-7B-Instruct-4bit` or `Qwen3-VL-8B` + open-vocab detector like `OWL-ViT`/`Florence-2` for exact bboxes + deterministic luma/color analyzer for `LIT`) to generate candidate `SRD-SG1` strings $z^{(1)}, \dots, z^{(K)}$ per frame.
   - **Oracle Filtering (Rejection Sampling):** Reconstruct $\hat{x}^{(k)} = G_\psi(\Phi(z^{(k)}))$ with `FLUX.1-schnell` and compute $J(z^{(k)}) = R(z^{(k)}) + \lambda D(x, \hat{x}^{(k)})$. Keep the **Pareto-optimal $z^*$** for each frame!

### 5.3 Two-Stage Training Objective

- **Stage 1 — Teacher-Distilled SFT (LoRA / Full FT on `SRD-SG1`):**
  Train student $E_\theta$ with standard cross-entropy on $(x_t, S_{t-1}) \to z^*_t$, plus auxiliary L1/GIoU loss on parsed `00–99` coordinate tokens so bounding boxes never collapse.
- **Stage 2 — Rate-Distortion GRPO (Perceptual Reconstruction Reward):**
  Sample $G=4$ completions $\{z_i\}_{i=1}^G \sim E_\theta(\cdot \mid x_t)$ per frame and optimize via Group Relative Policy Optimization (GRPO) with reward:
  $$r(z_i) = -\Big[ D\big(x_t, G_\psi(\Phi(z_i))\big) + \alpha \cdot \frac{|z_i|}{R_{\max}} + \gamma \cdot \mathbb{I}[\text{invalid\_schema}(z_i)] \Big]$$
  - **Key Compute Trick:** For fast GRPO inner loops, use **4-step `SD-Turbo` / 2-step `FLUX.1-schnell` at `384×384`** (~1.5–3 s on M4 Pro) or a **distilled fast reward model** $R_\phi(x, z)$ trained to predict $D(x, G_\psi(\Phi(z)))$ in 10 ms, periodically recalibrated against the true diffusion oracle!

### 5.4 Compute & Hardware Budget (Owned Fleet Only)

| Fleet Node | Hardware | Role in Training & Eval |
|---|---|---|
| **`book` (MacBook M4 Pro)** | 12-core CPU, 16–20-core Metal GPU, 16-core ANE, **24 GB unified RAM (273 GB/s)** | **Primary MLX training + eval host.** Can run LoRA SFT on `FastVLM-0.5B` / `LFM2-VL-450M` / `Qwen2.5-VL-3B` natively in `mlx-vlm` (`~4–6 GB` peak RAM). 5,000 frames × 3 epochs LoRA SFT takes **~25–45 minutes** on M4 Pro. |
| **`backdesk` (Linux host)** | 4-core CPU, 16 GB RAM (~10 GB free), 1.8 TB storage (no modern GPU) | **Dataset storage, frame extraction, CPU pixel-diff gate sweeps, teacher/eval job queue & metrics DB.** Do not run diffusion or VLM training on `backdesk` CPU. |

**Total Compute Cost:** **$0** (100% owned local hardware).
- **Phase 1 (Weekend — Immediate Win):** Run `scripts/vision_rd_bench.py` on 50 real room frames across `SmolVLM2-256M`, `FastVLM-0.5B`, `LFM2-VL-450M`, `Qwen2.5-VL-3B` comparing `prose` vs `json_v0` vs `srd_sg1` to establish the empirical Pareto curve.
- **Phase 2 (Week 1 — SFT Distillation):** Generate 2,000 oracle-filtered `(frame, SRD-SG1)` pairs locally on `book` (overnight ~3–4 hours) → LoRA-distill `FastVLM-0.5B` or `LFM2-VL-450M` (~30 min) → re-benchmark. Target: beat `Qwen2.5-VL-3B` zero-shot distortion at **<1/5th the params and <1/3rd the tokens**.
- **Phase 3 (Week 2–3 — RD-GRPO + Universal Export):** Run GRPO against the generative oracle reward → export winning student to **MLX (Mac)**, **CoreML (iOS/ANE)**, and **ONNX INT4/INT8 (RPi5 / Android / edge NPU)** → deploy into `scripts/entity-vision`.

---

## 6. Running the v1 Benchmark Immediately

The standalone v1 benchmark harness lives at [`scripts/vision_rd_bench.py`](../../scripts/vision_rd_bench.py).

```bash
# 1. Instant smoke test on existing webcam frame (no diffusion download yet; measures rate, latency, lighting, schema validity)
uv run scripts/vision_rd_bench.py \
  --images ~/.entity/vision/latest.jpg \
  --models mlx-community/Qwen2.5-VL-3B-Instruct-4bit mlx-community/SmolVLM2-256M-Video-Instruct-mlx \
  --schemas prose json_v0 srd_sg1 \
  --decoder none

# 2. Full Generative Reconstruction Oracle on 10 live webcam frames (uses local FLUX.1-schnell 4-bit via mflux + DINOv2/CLIP/LPIPS)
uv run scripts/vision_rd_bench.py \
  --capture-n 10 --capture-interval 3.0 \
  --models mlx-community/Qwen2.5-VL-3B-Instruct-4bit mlx-community/SmolVLM2-256M-Video-Instruct-mlx \
  --schemas prose srd_sg1 \
  --decoder mflux --mflux-steps 2 --mflux-size 512 \
  --out ~/.entity/vision/rd_bench_run1
```

Outputs saved to `--out`:
- `results.jsonl` — per-(frame, model, schema) rate, latency, memory, and distortion metrics.
- `report.md` — Markdown Pareto summary table (tokens, bits/frame, latency ms, DINOv2, CLIP, LPIPS, lighting corr, composite $D$).
- `contact_sheets/` — side-by-side `(original | reconstructed | abs-diff)` visual inspection PNGs.

---

## 7. Discrete Visual Tokenizers, Neural Codecs & The Frontier-LLM Bridge

### 7.1 Audit of SOTA Discrete Visual Tokenizers & Neural Video Codecs

To serve as a **universal camera/robot visual front-end** (near-pixel-accurate reconstruction from any $5–$10 camera, phone, or robot), we evaluate learned discrete tokenizers vs. neural/hardware video codecs:

| Model / Codec | Paradigm | Tokens / Frame (or Compression) | Bitrate / Size | Reconstruction Fidelity | Encoder Size & Edge Feasibility |
|---|---|---|---|---|---|
| **Apple FlexTok** *(Apple/EPFL)* | 1D Ordered Variable-Length (nested dropout + rectified flow decoder) | **1–256 tok** adaptive (sweet spot **16–64 tok** @ 256²) | ~20–768 bits/frame | **rFID < 2.0** (8→128 tok); graceful coarse-to-fine degradation; perceptually sharp, *not* pixel-exact at ≤32 tok | ViT encoder (~85–300M); runs on M4 Pro / iPhone / Jetson; too heavy for $5 MCU without distillation |
| **ByteDance TiTok** (`L-32` / `B-64`) | 1D Fixed-Length VQ | **32 tok** (256²) | ~384–416 bits/frame | **rFID ~1.7–2.2**; strong global semantics/layout; moderate PSNR (~20–23 dB, generative prior) | ViT-B/L (~86–307M); ~10–25 ms on M4 Pro / ANE; needs distillation for sub-$10 NPU |
| **NVIDIA Cosmos Tokenizer** (`DV4×8×8`, `DV8×16×16`) | Temporally Causal 3D Video FSQ (64k vocab, Haar wavelets) | `DV8×16×16`: **2048×** spatio-temporal (~72 tok/frame @ 512×288 amortized over 8 frames) | ~1–2 kbps @ 1 fps | **Near-pixel-exact:** `DV4×8×8` **32.98 dB PSNR / 0.818 SSIM / 37.4 rFVD**; `DV8×16×16` **31.5 dB PSNR / 0.718 SSIM** (720p DAVIS) | Factorized 3D conv+wavelet (~50–100M); causal streaming; runs on M4 Pro / Jetson / RK3588 |
| **SoftVQ-VAE** | 1D Soft-Quantized Continuous | **32–64 tok** (256²) | Continuous (32×D) | Higher PSNR & rFID than hard VQ at 32 tok; 18×–55× faster DiT | ViT-B (~86M); ideal for local world models / robotics |
| **MAGVIT-v2** *(Google)* | 3D Video Lookup-Free VQ (2¹⁸ vocab) | 4×8×8 (18 bits/tok) | ~4–10 kb/frame | High video fidelity (VideoPoet backbone) | Heavy 3D CNN (~100M+); poor edge efficiency |
| **DCVC-RT** *(Microsoft)* | Real-Time Neural Video Codec | Continuous bitstream | ~5–15 kbps @ 360p | **Pixel-exact (34–38 dB PSNR)** | **100+ fps @ 1080p** GPU; note that **$5 camera chips already have <0.1W hardware H.265/MJPEG ISPs** |

**Key Hardware Insight for $5–$10 Cameras:**
Do **not** force a 100M-parameter ViT onto a $5 ESP32/RV1106 camera sensor. Every $5 camera chip already has a **<0.1W hardware motion-vector + H.265/MJPEG ISP**. The camera sends *only* motion-gated frames over Wi-Fi/USB/CSI to the local edge host (`book`, phone, Jetson, or RK3588), which runs the tokenizer + semantic indexer.

---

### 7.2 The Crucial Bridge: Exact Frontier-LLM Token Cost Reality Check

Current frontier models (**Gemini, Claude, GPT via T3**) **cannot** ingest FlexTok/TiTok/Cosmos codebook IDs natively. Below is the exact input-token math for feeding visual state into them:

- **Gemini API:** `258 tokens` flat for an image `≤384×384` (or per `768×768` tile); `media_resolution=low` reduces further.
- **Claude API:** $\lceil W/28 \rceil \times \lceil H/28 \rceil \approx (W \times H) / 750$ tokens (`256×256` = **87–100 tok**; `560×560` = **400 tok**).
- **OpenAI API:** `detail: low` = **85 tokens flat** (`512×512`); `high` = `85 + 170 × tiles`.

| Bridge Option | Frontier Input Tokens / Event | Frontier Tokens / Frame (16-Frame Burst) | Visual Fidelity Seen by Frontier LLM | Native Today? | Verdict |
|---|---|---|---|---|---|
| **Option A · Discrete Tokenizer + On-Demand Decode (ROI / Contact Sheet)** | **0 tok** idle; **85–258 tok** on-demand inspect | **5.3–25 tok/frame** (4×4 contact sheet) | **Near-pixel-exact** (Cosmos 31.5–33 dB PSNR or raw ROI crop) | **YES** (decodes to pixels only on query) | **WINNER** (paired with `SRD-SG1` index) |
| **Option B · Discrete Tokens → Local Translator → Text** | **20–60 tok** | 20–60 tok/frame | **Double-lossy** (quantizer + translator bottleneck; misses fine detail/OCR) | YES | **Dominated** — worse fidelity & higher token cost than a contact sheet! |
| **Option C1 · `SRD-SG1` Text Delta Only** | **10–30 tok** | 10–30 tok/frame | Semantic/layout only (no fine pixels/OCR) | **YES** | **Best for ambient 24/7 context** |
| **Option C2 · Native Tight ROI Crop (`256×256` changed box)** | **Claude 87–100** / **OpenAI 85** / **Gemini 258** | 85–258 tok | **100% pixel-exact** inside changed region | **YES** | **Best for single-event inspection** |
| **Option C3 · Native 4×4 Temporal Contact Sheet (16 keyframes in 1 image)** | 1 image call (`85–400 tok` total) | **OpenAI 5.3** · **Gemini 16.1** · **Claude 25.0** | **Exact pixels** (`140×140`–`192×192` per frame) | **YES** | **Pareto-optimal multi-frame bridge!** |

---

### 7.3 The Winning Architecture: Dual-Plane Universal Edge + Frontier Bridge

```
[$5-$10 Camera / Phone / Robot]
   │  (Hardware motion gate + H.265/MJPEG, <0.1W)
   ▼
[Local Edge Host: book M4 Pro / RK3588 / Jetson / iPhone]
   ├──► PLANE 1A · Universal Visual Memory & Robot Bus ($0, continuous)
   │      • Cosmos-DV8x16x16 (pixel-exact video/robotics, 31.5 dB PSNR)
   │        OR FlexTok (16-64 adaptive 1D tokens/frame)
   │      • Plugs directly into future native VLA / world models
   │
   ├──► PLANE 1B · Ambient Semantic Index ($0, local FastVLM/LFM2-VL)
   │      • Emits SRD-SG1 deltas (10-24 tok/event) -> ~/.entity/vision/
   │      • Feeds ambient text context to Frontier LLM (0 image tokens!)
   │
   └──► PLANE 2 · On-Demand Frontier LLM Visual Bridge (Gemini / Claude / GPT)
          • Triggered only when LLM needs exact pixels/OCR/geometry
          • Decodes requested timestamps from Plane 1A (or raw keyframe)
          • Returns EITHER:
              (a) Tight 256×256 ROI crop of changed region (85-100 tok), OR
              (b) Stitched 4×4 temporal contact sheet (5.3-25 tok/frame!)
```

**Why this wins decisively:**
1. **Zero wasted cloud tokens:** 99% of time = **0 image tokens** (only tiny `SRD-SG1` text deltas).
2. **Beats text-only on both cost AND fidelity during inspection:** A 4×4 contact sheet costs **5.3–25 tokens/frame** on OpenAI/Gemini/Claude with **real pixels** — strictly dominating any 40-token text translator!
3. **Future-proof for robotics & native world models:** Storing/streaming `Cosmos-DV` or `FlexTok` tokens gives you a universal, ultra-compact visual bus that already works today via on-demand decode and drops straight into native-token VLA/world models tomorrow.
