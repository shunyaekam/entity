# Status

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

What exists right now. **Update this whenever a part is built, changed or found broken.**

_Last updated: 2026-11-30 (always-on services deployed on backdesk + Mac live relay + claude auth probe fix, branch `part/deploy-services`), 154 Rust tests (153 on Linux) (`cargo gc test --workspace`; +1 claude env/timeout probe, +1 connector `--live` filter)._
_Last updated: 2026-11-29 (connectors v1, branch `part/connectors`), 152 Rust tests (`cargo gc test --workspace`; +21 connectors, +1 mind wake rule)._
_Last updated: 2026-11-29 (agent sessions v1 + Codex/Gemini/agy engines live, branch `part/sessions`), 131 Rust tests (`cargo test --workspace`)._
_Last updated: 2026-11-29 (split: mind on the Mac, the rest on backdesk; earlier: interface pivot), 109 Rust tests (108 on Linux) (`cargo test --workspace`) + 12 JS tests (`cd apps/shell && npm test`) + 3 Go tests passing._
_Last updated: 2026-11-29 (face v1.5 native, branch `part/face-swift`), 105 Rust tests (`cargo test --workspace`) + 12 JS tests (`cd apps/shell && npm test`) + 3 Go tests passing._  Face: `apps/face-swift/test/roundtrip.sh` (round trip, barge-in, hush) passes.

## Built vs not built (as of `9a75a8c`)
| Part | Status | Where |
|---|---|---|
| proto (shared shapes) | **built** | `crates/proto` |
| kernel | **built** (event log, bus, timers, inbox, agent tree, transcripts) — **no scheduler, no budget tracker** | `crates/kernel` |
| engines | **built**: ClaudeCli, **Codex (`codex exec --json`, live: a real Claude→Codex handoff ran 2026-11-29), Gemini CLI (`-o stream-json`, parser tested, not run live: Mac has 0.1.13), Antigravity `agy` (stream-json verified live)**; `first_ready` picks the first logged-in engine from a list; Fake for tests; limit detection | `crates/engines` |
| mind | **built** (neuron loop, actions, workers, bridge to shell) + **body**: live depth, voice (face child), wire (entity-wire child + remote events on the bus), each behind a flag of `entity run` | `crates/mind` (binary `entity`), `crates/mind/src/body/` |
| store | **built** (scan full/quick, watch, query, dups, FUSE lenses Linux-only, hash, depth) | `crates/store` |
| wire | **built** (iroh pairing, blobs, event-log gossip sync, JSON RPC) | `crates/wire` |
| compute | **built** (adverts, rules/scorer placement, runner, result cache, env hash, SSH + wire transports) | `crates/compute`, `docs/compute.md` |
| shell (canvas) | **built** for Mac (Tauri v2) from mockup 6-blank, i.e. **before the 2026-11-29 pivot** to the workbench direction (mockup 8, not yet in the shell); every kind drawn in its true form (`src/forms.js`, gallery `dev/forms.html`); **`view` things** (model-written HTML in a sandboxed iframe) and `{"patch"}` messages (branch `genui-view`; demo `replay.mjs --view`); **the hand** (`src/touch.js`, [interaction.md](interaction.md)): tap / hold / drag / throw / flick-away / stack / pull-apart / spread / pinch / ⌘Z undo, each one reversible hand patch applied in the same frame (6.5 ms median input → drawn), sent to the mind as `you.touched`; dev page `src/index.html?demo=touch`, headless check `npm run touch-check` | `apps/shell` |
| senses | **built**: Telegram (+ `entity setup telegram`, allow list required), iMessage (opt-in), mail (IMAP IDLE), WhatsApp sidecar (Go, whatsmeow; built, never paired). Started and restarted by `entity run`. Mock-tested; Telegram flow also run with a real `claude -p` mind against a mock Bot API | `crates/senses`, `senses/whatsapp` |
| hands | **partial**: shell, message.out (Telegram/iMessage/WhatsApp via sidecar), open; the mind runs them with `{"hand":…}`, outward ones only on the owner's choice. No browser/GUI/Android hands | `crates/hands` |
| presence | **partial**: ntfy push only (`entity run` pushes when a thing starts needing you, if `secrets/ntfy` exists). No Live Activities/CallKit/FCM | `crates/presence` |
| face | **built v1.5** (native, Mac, merged 2026-11-29): Swift + FluidAudio on the ANE, echo-cancelled mic, Smart Turn v3.2, Parakeet v3, Kokoro ANE v3, barge-in + `{"hush"}`, Foundation Models talker ack; default face of `entity run --voice` when built. **v1 prototype** (Python: Silero + Parakeet + Kokoro) kept as fallback | `apps/face-swift/`, `face/`, `docs/face.md` |
| sync (CRDT) | **not built** — de facto "one writer per append-only file" + gossip log replication | — |
| sleep / consolidation / you.md generation / time pyramid | **not built** (mind reads `you.md` if present) | — |
| guard (snapshots, age secrets, standing rules) | **not built** (secrets are plain files in `<data>/secrets/`) | — |
| budget tracking + engine handoff on limit | **partial**: `entity sessions continue --engine a,b,c` hands on when an engine is limited or missing; per-session token usage read from the stores. No $ cost, no budget across sessions | `crates/mind/src/sessions.rs` |
| topic / embeddings / people / place filling | **not built** (people only from contacts files in quick depth) | — |
| node app on iPad/iPhone/Android/Linux desktop | **not built** | — |
| browser surface / Chrome extension | **not built** | — |
| backup | **manual, running** (2026-11-29): delta mirror of backdesk home onto drive A (done, verified); drive B = living additive backup (`~/.entity/backup/backup-b.sh`). No automated snapshots (restic) yet | backdesk `~/.entity/backup/` (not in repo) |
| scene model (distilled small model for scenes) | **WIP** on branch `part/scene-model`: dataset generator (76 examples), `scene-check`, draft server, `entity run --draft`; training waits on the owner's Colab sign-in | branch only |
| agent sessions as things | **built v1, deployed** (2026-11-30): read-only discovery + incremental tail of Claude Code, Codex, Gemini CLI, Antigravity (list only), Cursor stores → `proto::Session` + TranscriptLines; `entity sessions list/search/show/tail/continue`, `--on <host>` over ssh; `session.seen`/`session.continue` events (body part, on by default). Running in backdesk's `entity.service` (Codex on PATH via nvm node v26.7.0; `entity sessions list --on local` verified: 20 sessions). Not yet: FTS index, $ cost, Antigravity/Cursor CLI transcripts, a shell surface, the phone node | `crates/sessions`, `crates/mind/src/sessions.rs` |
| **connectors** (repository of self) | **built v1, deployed** (2026-11-30): framework (idempotent passes, checkpoints, health, backoff, events) + 11 kinds + `--live`/`--no-mirror`/`--origin` flags. **backdesk service/timer running**: `entity-connect.timer` triggers `entity-connect.service` every 15 min incrementally (`Nice=15`, `IOSchedulingClass=idle`, `ENTITY_IN=~/.entity/in`). **Mac live relay**: `deploy/mac-relay.sh` (launchd agent off by default; hand-tested live: Claude Code + Codex + Gemini CLI + Cursor + Chrome bookmarks/visits → 49 MB synced to `backdesk:~/.entity/in/mac-live/`, incremental re-run ~3 s) | `crates/connectors`, `deploy/`, data.md §7 |
| **backdesk 24/7 run (split)** | **running** (2026-11-30): backdesk user unit `entity` = `entity run --no-senses --no-mind --wire` (linger, restart on failure, journal): event log, bridge on 127.0.0.1:7878, depth from the local index, agent sessions watcher, wire; nvm node v26.7.0 bin (Codex) on PATH; plus `entity-connect.timer` (15 min incremental connectors). **The one mind runs on the Mac** (`entity run --wire`, `claude` logged in only there). **Wire paired Mac (`book`)↔backdesk**, logs sync both ways. Optional Mac launchd agents `deploy/mac-agent.sh` and `deploy/mac-relay.sh` (both off by default) | `deploy/`, architecture §4.1 "Run it split" |

## Known bugs / rough edges (as of `9a75a8c`)
- **Split run**: the mind's `claude` uses the owner's `~/.claude` (plugins, hooks) — isolation issue. The depth reader leaves `index.sqlite-wal/-shm` next to the index (read-only open of a WAL db). ~~`claude auth status` hangs inside a Claude Code session~~ → fixed 2026-11-30 (`crates/engines/src/claude.rs` strips `CLAUDE*` env vars and applies a 10 s timeout). Catch-up replays every waking event backdesk logged while the Mac was off, one model call each (no cap yet). The shell's on-connect history shows only the local node's log.
- **Face v1.5 (face-swift)**: echo cancellation (voice-processing I/O) is built but never run live (tests use files, never the mic or speakers). Smart Turn ends a turn at a comma pause that sounds finished, so one spoken request can become two `you.said` lines. The talker (Foundation Models) shares the Neural Engine and slows STT/TTS while it writes (TTS first audio 180–480 ms instead of ~50 ms in that moment). The talker's acks are not reported to the mind. Without the keep-warm, first audio after ≥6–10 s idle is 0.5–1 s (ANE goes cold).
- **The hand (fast-hand)**: checked in headless Chrome only, not yet in the Tauri WKWebView (pointer capture into sandboxed view frames differs; the shell also takes forwarded pointer events from views to cover it). No touchscreen two-finger pinch (trackpad ctrl+wheel only). Hand `at`/`z` are drawn for things, the main person, flow nodes and views; depth items ("today") still only send a plain tap. Thrown things clamp inside the screen; there is no bounce or sound yet. `dev/touch-check.mjs` depends on headless input timing: a run can occasionally miss a target (re-run).
- **Views (genui-view)**: the sandbox (no parent access, no storage, no fetch/WebSocket/remote images, opaque origin) was checked in headless Chrome only, not yet in the Tauri WKWebView. A leaving view shrinks toward the generic field spot (the people cluster), not a place of its own. Touching inside a view does not reach the mind (no postMessage bridge; only its label is touchable). Haiku as mind updated a view with a whole `scene.set` instead of a `patch` (same result on screen). A view costs 4–12 s of mind time (see research/generative-ui.md §6).
- (Low priority, owner does not mind) **Mind's `claude` inherits the user's personal Claude config/memory**: a real-looking personal email address appeared in a worker brief during the bridge test (only in a /tmp data dir, not git). Fix planned: run the mind's `claude` with an isolated config so it only knows what entity gives it. **Not fixed yet.**
- Live depth from a remote index copies the whole SQLite file (34 MB) whenever it changes; fine on Ethernet, slow (~30 s) on the Wi-Fi stick. A remote `-wal` not yet checkpointed is not copied (depth lags until the scanner checkpoints).
- Remote events are put on the bus, so a second mind on another node would answer too: run one mind per body.
- Wire across Mac↔backdesk via `entity run --wire`: paired and tested live 2026-11-29 (sync both ways over the cable, catch-up after a stop).
- Briefly after spawns, the auto node updates still show the old choices until the next scene.
- Mind sometimes emitted spawns as `<invoke name="spawn">{…}` → parser now accepts it; node can only show `working` while an agent runs.
- Worker once wrote to data-dir root instead of `work/`; rule added; spawn test not re-run by the original builder (later live tests used workers fine [?]).
- FTS `unicode61` handles Japanese/CJK poorly → `trigram` tokenizer (bigger index).
- FUSE lenses Linux-only (FUSE-T on Mac not done).
- Wire: short data path needed; no `unpair`; `fetch` keeps running in `serve` if killed; peers.json reload needs restart; CLI calls pay 1–2 s iroh endpoint setup.
- Compute: `Job.output` unnamed; advert/Outcome/cache record not in proto; wire `caps` reply differs from compute advert.
- Codex/Gemini engines are stubs, never run live.
- ~~Hands log to the inbox and every hand action woke the mind~~ → fixed 2026-11-29 (senses wave): `message.out` never wakes, `hand.done` only on failure or `"tell":true`, capped by `hop`.
- `parse_actions` silently drops an action line that does not parse. Seen live: a real model's scene was lost because one thing had no `state` (proto now defaults `state` to idle). Other malformed lines still vanish without a trace; logging them as `mind.failed` would help.
- Telegram/WhatsApp: only the mock Bot API and `go test` have been exercised. No real bot token or WhatsApp pairing yet; whatsmeow's API moves fast (pinned by go.sum).
- Root workspace `tokio` dependency unused in store (harmless warning).
- `src-tauri` not built by root `cargo test`; `tauri build` never tried (only `tauri dev`).
- Screenshots of the live bridge couldn't be taken (no screen-recording permission).
- Two merged-but-locked worktrees remain (`.claude/worktrees/agent-a26b96ddaa402f5ef`, `agent-afa9f898961fc4811`) plus their branches.
- Store builder once ran `rsync --delete` into a shared dev folder on the host (only builder code lost).
- Open proto requests: named `Job.output`; advert/Outcome in proto; `MessageIn/MessageOut` body structs; shared helpers `secret()`, `node()`, `inbox_push` (senses/hands/presence carry copies); `FileEvent` body (`{hash, where, kind, size}` today); `TranscriptLine.session` (session id currently inside the `done` line).

- **Connectors (v1)**: no ChatGPT/Claude.ai/WhatsApp export exists on backdesk, so those three ran on fixtures only. The Mac relay launchd agent (`deploy/mac-relay.sh enable`) is off until the owner switches it on (hand-tested live to `backdesk:~/.entity/in/mac-live/`). Takeout products not parsed (counted per run as `(not parsed) …`): Play Games, Play Books, Discover, Meet, Gemini gems, Google Account, Maps "Requests for services". Mail keeps headers + first 2,000 chars of text (full bytes stay in the mbox, `source` = `file#offset`). WhatsApp/Notes-Details times have no zone: read as local / UTC. Gemini Apps activity has no conversation ids: one doc per day. Live Apple Notes (NoteStore.sqlite), iMessage, Telegram, Spotify, X, IMAP not built.

## Doc/code mismatches still open
- `docs/contracts.md` says parts depend only on proto (except the core). `entity-compute` now depends on `entity-wire` (agreed in wave 2), and senses/hands/presence carry copies of the same helpers instead of sharing them.
- Presence README suggests keeping self-hosted ntfy "private on Tailscale"; the architecture replaces Tailscale with iroh (Tailscale still runs on backdesk for now).
- `crates/mind/src/rules.md` offers `codex` and `gemini` worker models; those engines are untested stubs.
- compute.md lists backdesk as 13 GB RAM; wire `caps` reports 14.5 (GiB vs GB, cosmetic).

Fixed on 2026-11-30 (deploy-services): `claude auth status` hang inside a Claude Code session (now strips inherited `CLAUDE*` env vars and times out after 10 s); connectors + sessions deployed as always-on systemd user units/timers on backdesk; Mac live relay script (`deploy/mac-relay.sh`) built and hand-tested.

Fixed on 2026-11-29 (body): depth span now shows 2007–2009 (stray rule instead of `SPAN_MIN`); "today" mixes kinds and labels old arrivals with their own month; `entity run` produces depth itself (no `replay.mjs --depth` needed); face reachable from `entity run --voice`; wire from `entity run --wire`.

Fixed on 2026-11-29: README claims (scheduler, browser/GUI hands, calls, local models, missing face), `.gitignore` now covers `CLAUDE.local.md`.
