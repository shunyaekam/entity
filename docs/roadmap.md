# Roadmap

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

## 7. Roadmap

### 7.1 The v1 plan (2026-11-27 00:44) — "the Ravi demo, for real"
A real message arrives → drawn as the thing it asks for → ✓ → agents build it → reply goes out, all in the shell on the Mac. (Written for the blank-screen interface of mockup 6; that direction was replaced on 2026-11-29 by the workbench direction, mockup 8 — see vision.md §1.3.)
| Part | v1 | Later |
|---|---|---|
| Core | Rust program: event log, mind loop (one `claude -p` per event), agents, JSONL transcripts | engine handoff on limits, budget tracker |
| Memory | plain folder on host; scan of existing data for depth view | nightly sleep, you.md |
| Wire | iroh host↔Mac | every other device |
| Senses | one chat app + typed/spoken input | cameras, always-on mic, location |
| Actions | send reply, run shell on host | Chrome control, GUI control, lamp |
| Engines | Claude CLI | Codex, Gemini, local models |
| Interface | mockup 6 as Tauri app on Mac, captions + Mac voice (built; predates the 11-29 pivot) → workbench (mockup 8) once approved | iPad/iPhone apps, live voice |
| Phone | push when something needs you | Live Activities, the entity calls you |
Phases: 0 safety (exports + backup) · 1 core loop · 2 agents · 3 wire + interface · 4 messages in/out with ✓ gate · 5 your things in depth · 6 phone ping. **Status:** 1, 2, 3 done; 4 built but not switched on (needs tokens, no first app chosen); 5 done via quick scan (depth from real index); 6 built (ntfy) but not configured; 0 pending on user.

### 7.2 Next round

**First (re-prioritised 2026-11-29): do the owner's daily work through entity.** Today that work is deep bouts in many Claude Code / Codex chats shuffled in a cramped VS Code UI, plus ads/creative work and research. Ahead of messaging senses:
0. **Connectors** (v1 built 2026-11-29, branch `part/connectors`, data.md §7). Next: run `entity connect --all --watch` as a backdesk unit; a **Mac relay** (agent logs, Chrome, `chat.db`, Notes, WhatsApp desktop) pushing into `in/mac/live/`; wrap mbsync (IMAP) and icloudpd via `exec`; live Notes parser (NoteStore protobuf); Telegram export + tdl; Spotify recently-played and X owned reads; Takeout Photos incremental schedule. Order and reasons: research/connectors.md §6.3.
1. **Agent sessions as things**: v1 built 2026-11-29 (`part/sessions`, architecture §4.8). **iOS/iPadOS node v1 built 2026-11-30** (`part/ios-node`, `apps/ios/`, architecture §4.9: direct WebSocket bridge behind `NodeTransport`, sessions list/search/transcript/approve/continue, `EntityFaceCore` voice PTT + hands-free + barge-in, Scene + `TouchKernel` + ✓ gate, local notifications). Next: deploy sessions + bridge updates to backdesk's service; SQLite FTS5 index for search; $ cost from ccusage's price tables; a merged-topic view in the shell; link `crates/wire` via UniFFI XCFramework into `NodeTransport` on iOS; sign & test on the owner's real iPhone/iPad; APNs + Live Activities + CallKit; ACP for live control; read Antigravity step blobs and the Cursor CLI store.
2. **Browser surface** (system WebKit/Chromium in the shell; the entity can drive it).
3. **Workbench shell**: mockup 8 into `apps/shell` once the owner approves it.
4. **Ads / creative workbench** (videos, instruments, variants, simulate → ✓ publish).
5. **Scene model** (branch `part/scene-model`, WIP): a distilled small model (<2B) that writes scenes fast; runs locally on MLX, trained on a Colab GPU. Dataset generator + `scene-check` + draft server + `entity run --draft` exist; 76 examples so far, target thousands. Waits on the owner's Colab sign-in.
6. **Voice v1.5** (branch `part/face-swift`, in progress): native Swift face (FluidAudio), picked first by `entity run`.
7. **backdesk mind**: service built and running; waits on the owner's `claude auth login` there. Then pair the wire.

**Then (proposed at end of wave 2):**
1. Isolate the mind's `claude` config.
2. ~~Show early years in depth span.~~ Done (body branch).
3. Move compute's shared types into proto (+ other proto requests status.md §6).
4. Connect the parts into one system: ~~mind uses wire (event logs across nodes)~~, compute over wire from the mind, ~~store feeding depth live~~, ~~face connected to `entity run`~~. Done except compute (body branch: `entity run --voice --wire`).
5. First real sense switched on — **after the daily-work items above** (Telegram, or WhatsApp on a burner via whatsmeow). **Ready 2026-11-29**: both built, `entity setup telegram` / `entity setup whatsapp`; waits on the owner's bot token or pairing.
6. Move the mind to the host 24/7 (install/login `claude` there) once the wired link exists; Mac runs only the shell.
7. Full (non-quick) hash scan of the host when it's safe (after backup).
8. Write the permanent docs (CLAUDE.md, docs/vision|architecture|decisions|status|roadmap.md, gitignored CLAUDE.local.md; add `CLAUDE.local.md` to `.gitignore`).
9. **Generative UI** (research/generative-ui.md §5): ~~measure `claude -p`~~ and ~~`view` things + `scene.patch`~~ done on branch `genui-view` (2026-11-29). ~~Next: a local fast model (MLX) that patches the Scene on touch/hover in under 1 s~~ → measured (Qwen3.5-0.8B 210 ms) and replaced by the owner's call: **no model on the interaction path**; the hand is a deterministic gesture grammar (`apps/shell/src/touch.js`, [interaction.md](interaction.md), branch `fast-hand`). Next for the hand: two-finger touch on iPad/phone, check in the Tauri WKWebView, bounce/thud + spatial sound; try a persistent `claude` session (stream-json input) to cut the ~2 s spawn; check views in the Tauri WKWebView.

### 7.3 Future ideas mentioned anywhere (backlog)
- **Sleep/consolidation** as an "anthropologist" over all storage; **time pyramid** day→week→month→year→you.md; weighting made > returned-to > received; evidence-based `you.md` with cited sources, editable.
- **Engine handoff** on limits (Claude → Codex with a short handoff), budget per subscription ("62% of 5-hour window"), per-purpose model routing table; own harness later on API keys; local/uncensored models as engines.
- **Topic lens / embeddings** (undecided: "not sure if embeddings are the future but it could be"); layout computed from meaning; same-topic chats auto-placed together and mergeable.
- **Variants instead of forks** in the UI; `fork_at` already in transcript format.
- **Canvas**: scene JSON → renderer (WebGPU/Three.js, D2/Mermaid, tldraw; A2UI/MCP-UI); **real-time diffusion skin** (StreamDiffusion/LCM) — "the future is diffusion… the screen state updates with all inputs"; 3D/diffusion explanatory visuals; project shown as its live artifact.
- **Shell everywhere**: Tauri on iPad/iPhone/Android/Linux; replace Android launcher (minis as test bed) and Linux desktop session; Mac fullscreen; browser surface (system WebKit/Chromium, CEF later), Chrome extension as sense+hand, notes/docs/PDF surfaces; "no apps, only things and views".
- **Presence escalation**: lamp color / Live Activities → notification → **real phone call via CallKit** (needs $99 Apple dev account); FCM on Android.
- **Phones as nodes**: Android minis as always-on cameras/mics/NPU compute (LiteRT, WorkManager while charging); iPhones process only their own photos; periodic camera snapshots rather than 24/7 video.
- **Distributed compute v2**: scorer, adverts with Bloom-filter `holds`, work stealing for fan-out (e.g. 10k photos), `entity cpu` (Plan 9-style shell on host with Mac dir mounted lazily), code shipped by hash (Unison style), **cloud GPU bursts** (Modal per-second; SkyPilot spot; RunPod/vast) with leases, autostop, `cost.spent` ledger, budgets; exo-style model sharding across Macs; occasional compute-twice-compare to catch flaky hardware; **Mac computes for the weak host** (e.g. face/image analysis on Mac while data sits on host).
- **Agent session follow-you**: checkpoint every turn; lid close → `agent.moved` → resume on host with `claude --resume`; hysteresis 60 s on return.
- **Offline self**: Mac carries cache + local model, queues, merges back.
- **Guard (open by default)**: hourly restic snapshots of live data, agents work in git, secrets with age/sops kept out of transcripts, optional dial for messages that speak as the user (✓ first, auto later), standing rules ("spend up to $X/day; post to own accounts; never message a person as me without showing first").
- **Senses backlog**: WhatsApp (whatsmeow), X/YouTube/bookmarks as context, browser history, screen, location, always-on audio (~0.35 GB/day), camera snapshots, health data, BCI later; Apple Notes exporter; mbsync for mail; agent-log sync (Claude Code/Codex/Cursor/Gemini/OpenCode logs into the store; convert to own transcript format so chats work across harnesses).
- **Hands backlog**: Chrome via CDP/Playwright, macOS accessibility, Android ADB/accessibility, computer use, lamp/smart plugs (Bluetooth lamp via an Android mini next to it), speakers.
- **Face backlog**: ~~v1.5 Swift/FluidAudio + echo cancel~~ (built 2026-11-29; verify echo cancel live on speakers); iPhone build of the same package (iroh node); `face.said` line so the mind sees the talker's acks; mind streaming (`claude -p --output-format stream-json` → `{"say", "more"}` chunks); a `face.hush` from the core when an answer goes stale; v2 Unmute on MLX, full-duplex Moshi-class face; possibly a standalone open-source "local voice face for any agent" repo.
- **Physics workflow** as a nested organism (hypothesis → measurement → update); sims placed on the strongest machine.
- **Retire Immich** after reading its computed faces/search; own depth view replaces it. **Retire Hermes** dependency. Retire Tailscale once the wire is fully used.
- Repo could later be split into per-part repos (single workspace chosen for speed).
- Standalone note: "Don't build a part until its absence hurts."

## 8. Open questions (design)
- Embeddings / topic lens: yes or no, and which model; where computed (Mac?).
- Sync beyond one-writer-per-file (CRDTs for shared editable docs?) — undecided.
- ACP as the engine driver contract — never verified.
- ToS/rate-limit risk of driving subscription CLIs from a daemon — flagged as biggest engines risk, research skipped by user's choice.
- How exactly "made vs received" is decided for every source (only `detect::made` heuristics today).
- What "project shown as the actual project" means concretely per project type (live diagram vs running app vs sim render).
- Where the mind runs long-term (host) and how `claude` auth works there.
- Whether to self-host the iroh relay and ntfy.
- Privacy/consent rules for always-on recording in shared spaces.
