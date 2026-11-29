# Status

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

What exists right now. **Update this whenever a part is built, changed or found broken.**

_Last updated: 2026-11-29 (senses wave, branch `worktree-agent-a1c9f366448be6ab2` on `854c8b4`), 88 Rust tests + 3 Go tests passing._

## Built vs not built (as of `9a75a8c`)
| Part | Status | Where |
|---|---|---|
| proto (shared shapes) | **built** | `crates/proto` |
| kernel | **built** (event log, bus, timers, inbox, agent tree, transcripts) — **no scheduler, no budget tracker** | `crates/kernel` |
| engines | **built**: ClaudeCli live; Codex/Gemini **stubs, never run live**; Fake for tests; limit detection | `crates/engines` |
| mind | **built** (neuron loop, actions, workers, bridge to shell) | `crates/mind` (binary `entity`) |
| store | **built** (scan full/quick, watch, query, dups, FUSE lenses Linux-only, hash, depth) | `crates/store` |
| wire | **built** (iroh pairing, blobs, event-log gossip sync, JSON RPC) | `crates/wire` |
| compute | **built** (adverts, rules/scorer placement, runner, result cache, env hash, SSH + wire transports) | `crates/compute`, `docs/compute.md` |
| shell (canvas) | **built** for Mac (Tauri v2); canvas is inside the shell, not a separate part | `apps/shell` |
| senses | **built**: Telegram (+ `entity setup telegram`, allow list required), iMessage (opt-in), mail (IMAP IDLE), WhatsApp sidecar (Go, whatsmeow; built, never paired). Started and restarted by `entity run`. Mock-tested; Telegram flow also run with a real `claude -p` mind against a mock Bot API | `crates/senses`, `senses/whatsapp` |
| hands | **partial**: shell, message.out (Telegram/iMessage/WhatsApp via sidecar), open; the mind runs them with `{"hand":…}`, outward ones only on the owner's choice. No browser/GUI/Android hands | `crates/hands` |
| presence | **partial**: ntfy push only (`entity run` pushes when a thing starts needing you, if `secrets/ntfy` exists). No Live Activities/CallKit/FCM | `crates/presence` |
| face | **prototype** (Python, Mac): Silero + Parakeet + Kokoro | `face/`, `docs/face.md` |
| sync (CRDT) | **not built** — de facto "one writer per append-only file" + gossip log replication | — |
| sleep / consolidation / you.md generation / time pyramid | **not built** (mind reads `you.md` if present) | — |
| guard (snapshots, age secrets, standing rules) | **not built** (secrets are plain files in `<data>/secrets/`) | — |
| budget tracking + engine handoff on limit | **not built** (only `EngineError::Limited` detection) | — |
| topic / embeddings / people / place filling | **not built** (people only from contacts files in quick depth) | — |
| node app on iPad/iPhone/Android/Linux desktop | **not built** | — |
| browser surface / Chrome extension | **not built** | — |
| backup | **not built** (deferred by user) | — |

## Known bugs / rough edges (as of `9a75a8c`)
- (Low priority, owner does not mind) **Mind's `claude` inherits the user's personal Claude config/memory**: a real-looking personal email address appeared in a worker brief during the bridge test (only in a /tmp data dir, not git). Fix planned: run the mind's `claude` with an isolated config so it only knows what entity gives it. **Not fixed yet.**
- Depth span drops sparse early years (SPAN_MIN = 3 dated things/year) → loosen.
- Depth "today" repetitive when the newest data is old (all "Photo · 3 months ago").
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

## Doc/code mismatches still open
- `docs/contracts.md` says parts depend only on proto (except the core). `entity-compute` now depends on `entity-wire` (agreed in wave 2), and senses/hands/presence carry copies of the same helpers instead of sharing them.
- Presence README suggests keeping self-hosted ntfy "private on Tailscale"; the architecture replaces Tailscale with iroh (Tailscale still runs on backdesk for now).
- Contracts example shows `span: [2007, 2026]`; real depth output starts at 2010 because of `SPAN_MIN`.
- `crates/mind/src/rules.md` offers `codex` and `gemini` worker models; those engines are untested stubs.
- compute.md lists backdesk as 13 GB RAM; wire `caps` reports 14.5 (GiB vs GB, cosmetic).

Fixed on 2026-11-29: README claims (scheduler, browser/GUI hands, calls, local models, missing face), `.gitignore` now covers `CLAUDE.local.md`.
