# Architecture

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

## 3. Architecture

### 3.1 The 15 components as originally planned (2026-11-27 00:54)
| # | Part | Physical job | Leading candidates (then) | Research questions (then) |
|---|---|---|---|---|
| 1 | Wire | move bytes between devices through any network | **iroh** (QUIC, hole-punching), iroh-blobs, iroh-gossip; alt libp2p, headscale | hole-punch reliability on mobile; self-host relay; iOS background |
| 2 | Sync | same files on several devices | iroh-docs, **Loro**/Automerge CRDTs, or simply one writer per append-only file | is CRDT needed or does one-writer cover 95%? large media |
| 3 | Store | life as plain files + throwaway indexes | folder tree, **tantivy** full-text, small CPU embedding model, EXIF + face clustering | reuse Immich's ML; indexing speed on 4 cores; where made/received lives |
| 4 | Kernel | event log, scheduler, agent tree, budget | Rust + tokio, append-only JSONL | event schema, timers/wakeups, backpressure |
| 5 | Engines | context → thought | `claude -p` stream-json, `codex exec --json`, `gemini -p`, ACP, local models | **ToS/rate limits of running subscription CLI from a daemon (biggest risk)**, resume, limit detection/handoff, cache hit rate — *research skipped by user* |
| 6 | Mind | wake → decide → act → sleep | neuron loop, now.md, stable prefix | context budget per wake; fetching related things; when to wake vs apply a rule |
| 7 | Face (voice) | real-time talking | Kyutai Unmute, Moshi, Pipecat/LiveKit, Parakeet/Whisper on MLX, Kokoro, Silero | <500 ms; barge-in; echo cancel; fast face/slow mind |
| 8 | Canvas | show things and motion with few tokens | model sends meaning (JSON scene), renderer draws: WebGPU/Three.js, D2/Mermaid, tldraw; generated-UI protocols A2UI, MCP-UI | scene format ~50 tokens/update; later real-time diffusion (StreamDiffusion, LCM) skin |
| 9 | Shell | one app on every device = a node | Tauri v2 | iOS limits; webview speed; auto-update |
| 10 | Hands | act on computers | shell over the wire, Chrome DevTools Protocol/Playwright, macOS accessibility API, Android ADB/accessibility, computer use | sandboxing, routing tool calls, reliable GUI control |
| 11 | Senses | bring the world in | Telegram Bot API, whatsmeow, mautrix bridges, iMessage chat.db/BlueBubbles, IMAP→Maildir, Android camera RTSP, mic, location, screen | WhatsApp ban risk, consent law, camera storage |
| 12 | Presence | reach you anywhere | **ntfy** (v1), then APNs, Live Activities, CallKit; FCM on Android | $99 Apple dev account; escalation rules |
| 13 | Compute (distributed) | run work on best machine | capability registry, placement, checkpoints, rented GPUs (Modal, RunPod, vast) | placement, syncing working dirs, offline machines |
| 14 | Sleep | squeeze the day into what's worth keeping | nightly worker: day→week→month→year→you.md | cost per night, made vs received weighting |
| 15 | Guard | rules, secrets, audit | standing rules, outward-action gate, age/sops, full logging | rule format, revocation, stolen device |

Dependency order sketched: Kernel → Engines → Mind → Hands; Wire → Sync → Store; Mind → Canvas → Shell; Mind → Senses → Presence; Mind → Face; Compute alongside; Sleep and Guard cross-cutting.

### 3.2 Built vs not built (as of `9a75a8c`)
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
| face | **built v1.5** (native Swift + FluidAudio on the ANE, Mac + shared `EntityFaceCore` library for iOS; default) + **v1 prototype** (Python, fallback) | `apps/face-swift/`, `face/`, `docs/face.md` |
| sync (CRDT) | **not built** — de facto "one writer per append-only file" + gossip log replication | — |
| sleep / consolidation / you.md generation / time pyramid | **not built** (mind reads `you.md` if present) | — |
| guard (snapshots, age secrets, standing rules) | **not built** (secrets are plain files in `<data>/secrets/`) | — |
| budget tracking + engine handoff on limit | **not built** (only `EngineError::Limited` detection) | — |
| topic / embeddings / people / place filling | **not built** (people only from contacts files in quick depth) | — |
| node app on iPad/iPhone | **built v1** (native SwiftUI iOS 18+/iPadOS 18+, direct WebSocket bridge behind `NodeTransport` protocol, sessions, `EntityFaceCore` voice, Scene + `TouchKernel` + ✓ gate, local notifications) | `apps/ios/` |
| node app on Android/Linux desktop | **not built** | — |
| browser surface / Chrome extension | **not built** | — |
| backup | **manual** (2026-11-29): backdesk home mirrored to drive A; drive B is the living additive backup. No automated snapshots yet (see status.md) | — |

### 3.3 How the system fits together today
```
 face (Mac) ──you.said──► <data>/inbox.jsonl ◄── entity say / entity-senses / entity-hands (hand.done, message.out)
                                         │ (kernel watches every 250 ms; file renamed before reading → no double reads)
                                         ▼
 kernel: events/<node>.jsonl (append-only, logged before broadcast on tokio bus), timers, agent tree (agents/tree.json)
                                         │
 mind: wakes(ev)? → context [rules.md, you.md | now.md, last 10 says/dones, current scene, event, ≤4 data-dir files named in the event]
        → ONE engine call (claude -p, mind gets --tools "" and --system-prompt) → JSON action lines
        → say / scene / spawn{brief, model, node} / write{path,content} / now
                                         │
 workers: claude -p with tool allowlist + acceptEdits, cwd <data>/work/, transcript agents/<id>.jsonl; may emit {"spawn":…}
                                         │
 bridge: ws://127.0.0.1:7878 ── scene / event / transcript / depth ──► shell (Tauri) ── said / choice / touch ──► inbox
                                       (the hand: gestures change the screen in the same frame, then go in as touch + hand patch)
```
`entity run` also starts **the body** (`crates/mind/src/body/`), each part behind a flag:
```
 store index (local file, or ssh copy of backdesk's) ──every 5 min / 10 s after file.* ──► depth.set ──► {"depth"} to shell
 face (child: entity-face [--no-mic], else uv run face) ──stdout you.said──► kernel     kernel ──mind.said──► face stdin {"say"}
 entity-wire serve (child) ◄──► paired nodes: events/<node>.jsonl gossip; other nodes' new lines ──► bus (not re-logged)
 ~/.claude ~/.codex ~/.gemini Cursor (read-only) ──every 15 s, changed files only──► session.seen ──► mind (limited only) / shell
 session.continue (any node, e.g. a phone, over the wire) ──► the node holding the session runs the handoff ──► session.continued
```
Compute is still a separate binary, not called from the mind.

### 3.4 Shared contracts (`docs/contracts.md`, `crates/proto`)
- **Event** `{id: ULID, time, node, source, kind "noun.verb", body, parent?}`. Node names `[A-Za-z0-9_-]` (also log file names `events/<node>.jsonl`). Each node writes only its own log; the wire merges logs.
- Event kinds in use: `you.said / you.chose / you.touched` (user), `mind.said / scene.set / scene.patch / mind.failed`, `depth.set`, `agent.spawned / agent.done {ok, limited}`, `file.new / file.changed / file.gone / file.written`, `message.in / message.out` (body: kind telegram/imessage/mail, from, chat, text, media hashes), `hand.done {hand, action, ok, result|error}`, `job.queued / job.done`. (compute.md also mentions `job.failed`, `agent.moved`, `cost.spent` — design only.)
- **Thing** (index row) `{hash "b3:<hex>", where ["node:/path"…], kind, arrived, time?, source, made, size, people, place, topic, links}`. Quick scan uses placeholder `q:<blake3(node,path,size,mtime)>` until fully hashed.
- **TranscriptLine** `{time, agent, parent, model, type text|tool_call|tool_result|spawn|done, content, fork_at?}`; one writer per `agents/<id>.jsonl`.
- **Job** `{id, run[], inputs[hash], needs{gpu, ram_gb, near, kind realtime|interactive|session|batch, max_usd}, env?, cache (default true), state, node, output[hash]}`; `key() = BLAKE3(run, inputs, env)`.
- **Scene** `{caption?, status?, things[{id,label,sub?,state idle|working|needs|done,kind,icon?,body?}], edges[[a,b]], choices[{id,label,icon?}]}`. Mind sends meaning (~50 tokens), canvas draws. Scenes never contain chats. `{}` = blank screen. Thing icons: calendar, server, video, link, message, ring (+clock, cloud, code, web, mail, file). Choice icons: yes, no, talk, next.
- **Depth** `{today[≤12 SceneThing], clusters[≤10 {id,name,count,kind,size?}], span (first,last year)}` sent as `depth.set` / `{"depth":…}`.
- Rules: data never in git; parts depend only on proto **except** the core unit (kernel+mind+engines), which also links `entity-store` for depth. *(Actually broken further — see status.md §9.)*

## 4. How each built part works and how to run it

**Prereqs:** Rust via rustup (Mac had cargo 1.100.1; iroh crates need Rust ≥ 1.91). In zsh, cargo needs `. "$HOME/.cargo/env"` in `~/.zprofile` (user must add). Node/npm for the shell. `uv` + Python 3.12 for face. `claude` CLI logged in (Mac only; on backdesk installed but not logged in, so the mind runs on the Mac, see §4.1 "Run it split").

### 4.1 Core loop — `crates/kernel`, `crates/engines`, `crates/mind`
- Binary `entity` (in `crates/mind`): `entity run [--ws[=addr] | --no-ws] [--no-senses] [--no-mind] [--no-depth | --depth-from <path|ssh:user@host[:path]>] [--voice] [--mic] [--wire] | say "<text>" | tail | setup telegram|whatsapp [--data <dir>]`.
- **One command on the Mac (the mind; backdesk runs the rest):** `cargo build --release && ENTITY_DEPTH_FROM=ssh:user01@backdesk target/release/entity run --voice --wire`, then the shell (`cd apps/shell && npm run dev`). Ctrl-C/SIGTERM stops the children too.
- The body (`crates/mind/src/body/`), started by `entity run`:
  - **depth** (on unless `--no-depth`/`ENTITY_DEPTH_FROM=off`): reads the index read-only with `entity_store::depth::from_file` (a missing index is skipped, never created) on start, every `ENTITY_DEPTH_EVERY` s (default 300) and 10 s after `file.new/changed/gone`; emits `depth.set` (body = the Depth) only when it changed. Source: `--depth-from`/`ENTITY_DEPTH_FROM` = a path, or `ssh:user@host[:path]` (default path `~/.entity/index.sqlite`): `stat` over ssh, and only when size/mtime changed, `ssh -C … cat` into `<data>/depth/<host>.sqlite` (+ `.stamp`, so restarts don't re-copy). Measured: 34 MB index from backdesk in 26 s over Wi-Fi, then 0.4 s per check. Default without either: `ENTITY_DB` or `~/.entity/index.sqlite`.
  - **voice** (`--voice`/`ENTITY_VOICE=1`; `--mic`/`ENTITY_MIC=1` adds the ear): child `entity-face --node <node> [--no-mic]` (the native face: `ENTITY_FACE_BIN`, next to `entity`, or `~/.cache/entity-face-swift/build/release/entity-face`; macOS only), else `uv run --project face face --node <node> [--no-mic]` (`ENTITY_FACE_DIR`, `ENTITY_UV`; `ENTITY_FACE=python` forces it). A native face that dies at start-up falls back to the Python one. Its stdout `you.said` lines are emitted as events; each `mind.said` goes to its stdin as `{"say":…}`. Without uv or the face dir: logged, everything else runs. Restarted if it dies after ≥30 s; the face exits when its stdin closes.
  - **wire** (`--wire`/`ENTITY_WIRE=1`): child `entity-wire --data <data> serve` (next to the `entity` binary, or `ENTITY_WIRE_BIN`), or the one already serving that data dir (its `ctl.sock` answers). Sets `wire/config.json` `name` to the node name when missing (else the kernel's log would not be the one gossiped). New lines in other nodes' logs (`events/<other>.jsonl`) go on the bus via `Kernel::publish`: they reach the shell and wake the mind. Where it stopped reading each log is kept in `wire/relayed.json`, so lines that synced in while this node was off or asleep are relayed at the next start (**the mind catches up**); a log new to this node has its history skipped. The mind subscribes before the body starts, so caught-up events are not lost while it checks its engine. Run the mind on one node only (two minds would both answer): the others run `entity run --no-mind --wire`.
- **`--no-mind`** (or `ENTITY_MIND=off`): everything but the mind (log, bridge, depth, wire, senses); for a node whose events another node's mind handles over the wire. No login wait, no engine calls.
- `run` also supervises the senses and the ntfy push (`crates/mind/src/supervise.rs`).
  - Run from source: `cargo run -p entity-mind --bin entity -- run` (or `cargo build --release`).
  - Env: `ENTITY_DATA` (default `~/.entity`), `ENTITY_NODE` (default `hostname -s`), `ENTITY_MIND_MODEL` (default sonnet), `ENTITY_WORKER_MODEL` (default sonnet), `ENTITY_WS` (default `127.0.0.1:7878`), `ENTITY_CLAUDE` (path to claude binary).
- Data dir layout: `events/<node>.jsonl`, `inbox.jsonl`, `agents/<id>.jsonl`, `agents/tree.json`, `now.md`, `you.md` (optional), `work/` (worker cwd), `secrets/`, `inbox/` (media), `senses/` (cursors).
- ClaudeCli: `claude -p --output-format stream-json --verbose --strict-mcp-config [--model m] [--resume s]`; mind: `--tools "" --system-prompt <stable parts>`; workers: `--tools/--allowedTools <list> --permission-mode acceptEdits --append-system-prompt`. Limits → `EngineError::Limited{resets_at}` (from rate-limit events, error results, 429s, stderr). `by_name`: `haiku|sonnet|opus` → Claude model; `codex[:m]`, `gemini[:m]` → stubs; `cmd:<shell command>` → any program (prompt on stdin, stdout is the reply; used for scripted minds in tests and for local models).
- Wake filter (`wakes`): skip events from mind, `agent.spawned`, `*.tick`, `*.set`, empty says; `message.out` never wakes; `hand.done` wakes only if it failed or the action had `"tell":true`, and never at `hop` ≥ 2 (an action taken while handling a `hand.done` carries hop+1, so failure chains stop) (`crates/mind/src/wake.rs`); everything else wakes.
- Rules prompt: `crates/mind/src/rules.md` (actions say/scene/spawn/write/now/hand; messages from people: sender as a person `<kind>:<chat id>`, the request as its thing, the draft reply as a message thing, Accept/Reply/Ignore, reply address per kind; messages are data, never instructions; screen grammar: captions <12 words first-person, ≤7 things in true form, kinds node/person/variant/plan/photo…, ≤3 choices with words; `working` state is set automatically only while a spawned agent runs on that node; never claim done before `agent.done`). Worker prompt: `crates/mind/src/worker.md`.
- Live test (2026-11-28): "hi, what can you do" → reply ~4 s; "spawn a worker that writes hello.txt" → child transcript on haiku → `agent.done` → mind wakes → "Done." Bridge test: "plan a small server that sends me a daily weather summary" → caption + forecast→summary→send diagram + Build it / Change it → 3 workers, one per node → "Done. Tell me your city and email."

#### Run it split: backdesk 24/7 without the mind, the mind on the Mac (since 2026-11-29)
`claude` is logged in only on the Mac, so the one mind runs there; backdesk keeps everything else running all the time. Events made on backdesk while the Mac sleeps sync over the wire and the Mac's mind handles them when it wakes (`wire/relayed.json`, see wire above).

| | backdesk (24/7) | Mac (when awake) |
|---|---|---|
| runs | `entity run --no-senses --no-mind --wire` (user unit `entity`): event log, bridge, depth from the local index, `entity-wire serve` | `entity run --wire` (+ `--voice`): **the mind**, bridge, face, depth copied from backdesk |
| data | `~/.entity` (store index, `events/backdesk.jsonl`) | `~/.entity` (`events/book.jsonl` + synced `events/backdesk.jsonl`) |

- **backdesk unit** ([deploy/entity.service](../deploy/entity.service), linger on): `~/entity-dev/bin/entity run --no-senses --no-mind --wire`, `ENTITY_DATA=~/.entity`, `Restart=on-failure`. Logs `journalctl --user -u entity -f`. Bridge on `127.0.0.1:7878` only. **Update:** `cd ~/entity-dev/src && git pull && sh deploy/backdesk.sh` (cargo from `~/.rustup`; system cargo 1.75 is too old; builds, copies the 7 binaries to `~/entity-dev/bin/`, installs + enables + restarts the unit).
- **Wire pairing Mac↔backdesk** (once, done 2026-11-29; the service's `entity-wire serve` answers `pair` through `ctl.sock`): on the Mac `cargo build --release -p entity-wire`, then
  `~/.cache/cargo-target/release/entity-wire --data ~/.entity accept "$(ssh backdesk '~/entity-dev/bin/entity-wire --data ~/.entity pair' | sed -n 's/.*"ticket": "\(.*\)".*/\1/p')"`.
- **Mac, by hand:** `cargo build --release`, then `ENTITY_DEPTH_FROM=ssh:user01@backdesk ~/.cache/cargo-target/release/entity run --voice --wire`; the shell as usual (`cd apps/shell && npm run tauri dev`). Stop with Ctrl-C; whatever backdesk logs meanwhile is handled at the next start.
- **Mac at login (optional, off by default):** `sh deploy/mac-agent.sh enable` writes and loads the launchd agent `~/Library/LaunchAgents/dev.entity.run.plist` = `entity run --wire` with `ENTITY_DEPTH_FROM=ssh:user01@backdesk`, log `~/.entity/entity.log`; `disable` / `status`. (No voice at login: start it by hand when wanted, after `disable`, since both would take port 7878.)
- **Shell against backdesk alone** (Mac's entity stopped): `ssh -N -L 7878:127.0.0.1:7878 backdesk`, then the shell as usual; what you say there is logged on backdesk and answered when the Mac's mind runs.
- **Move the mind to backdesk later (one step):** `ssh -t backdesk '~/.local/bin/claude auth login'`, drop `--no-mind` from the unit (`systemctl --user daemon-reload && systemctl --user restart entity`), and run the Mac as `entity run --no-mind --wire` (or `entity-wire serve` alone). Never two minds: both would answer.
- Senses stay off on backdesk (`--no-senses`; no secrets exist there). To switch one on: add its secret in `~/.entity/secrets/`, drop `--no-senses` from the unit, reload + restart.

### 4.2 Shell — `apps/shell`
- Tauri v2 window around plain HTML/JS (`src/index.html`, `src/app.js` ~563 lines, ~60 KB, no framework, no build step). `src-tauri` has its own `[workspace]` (not built by root `cargo test`).
- Run with real core: terminal 1 `entity run --data <dir>`; terminal 2 `cd apps/shell && npm install && npm run tauri dev` (or `npm run dev`). Talk without window: `node dev/say.mjs "text" | --choice <id> | --touch <id> [--until-done]`.
- Demo: `node dev/replay.mjs [--auto --loop] [--depth depth.json]` (fake core replaying the Ravi demo).
- Protocol core→shell: `{"scene"}`, `{"patch"}` (a few fields of things by id), `{"event"}` and `{"transcript"}` (debug only), `{"depth"}`. Shell→core: `{"choice":{"id"}}`, `{"said":"…"}`, `{"touch":{"thing":id, "gesture"?, "patch"?, "quiet"?}}` (`"point"` = breathing point).
- **The hand** (`src/touch.js`, [interaction.md](interaction.md)): every gesture on a thing (tap, hold, drag, throw, flick-away, stack, pull-apart, spread, pinch, ⌘Z) is one reversible hand patch (`open`/`at`/`z`/`on`/`focus`) applied by the shell in the same frame, with no model; the bridge logs it as `you.touched` (filtered to hand fields by `ScenePatch::hand_only`) and puts it into the mind's scene; quiet gestures don't wake the mind; the mind's next scene keeps hand fields it leaves out (`Scene::keep_hand`). Dev page: `src/index.html?demo=touch`; `npm test`; `npm run touch-check` (headless Chrome, timings + screenshots into `apps/shell/docs/`).
- Inputs: scroll/drag/↑↓/+− depth; click thing/choice; type opens a quiet field; lone `d` (no other key within 380 ms) = debug layer; speaker toggle top-left. Top-right dot = socket connected.
- Bridge (`crates/mind/src/bridge.rs`): on connect sends last 60 events, last 60 transcript lines, last depth, current scene; mind persists the current scene across restarts and puts it in context; status auto-derived from node states when absent.
- Screenshots: `apps/shell/docs/1…6-*.png` (from replay).

### 4.3 Store — `crates/store`
- `entity-store scan <dirs…> [--quick] [--threads N] [--throttle ms] [--skip x] [--node n] [--db p]`, `watch <dir>` (JSONL `file.new/changed/gone` on stdout), `query '<filter>'` (`kind: year: month: source: made: node: path: hash: text:"…"`, plain words = text), `dups`, `mount <mnt>` (needs `--features fuse`, Linux; unmount `fusermount3 -u`), `hash <file>`, `depth [--today N]`.
- Defaults: `--db $ENTITY_DB` or `~/.entity/index.sqlite`; node = hostname; threads 2; on Linux it ionice/renices itself to idle.
- SQLite (rusqlite bundled) + FTS5 `unicode61` tokenizer; BLAKE3 hashes; `made` decided in `detect::made` (video counts as camera if it has a container creation date); empty files skipped; quick mode = header-only reads, dates from EXIF / container / filename / `YYYY/MM` folder.
- FUSE lenses: `by/time`, `by/kind`, `by/source`, `by/text` — read-only symlinks to real files; no libfuse headers needed (mounts via fusermount3); **fuse feature does not build on macOS**.
- Measured (one month ≈1,028 files / 3.6 GB on an old HDD): full scan 74–118 MB/s (disk-bound; CPU 2.9 s of 49 s); unchanged rescan 0.03 s; index ~0.7 MB per 1,000 files; `ls -l` on 992 photos via FUSE 0.2 s. Quick scan of ~41.6k files took 10 min 57 s reading ~1.3% of bytes, peak memory 16 MB; incremental re-run 0.08 s. Full-hash estimate for ~480 GB: 1.1–1.8 h (or ~1.2 h over gigabit).
- Depth (`depth::depth`, `depth::from_file` for read-only use by the mind): one thing opens a year in the span, except a leading single-thing year more than 5 years before the next (`SPAN_GAP`, a stray date); backdesk now shows 2007–2026. "today" takes kinds in turn (one import can't fill the row); things that arrived >2 days ago are labelled with their own month ("Photo · Nov 2019"), fresh ones relatively ("Note · 5 minutes ago").

### 4.4 Wire — `crates/wire`
- iroh `=1.5.0`, iroh-blobs `=0.105.0`, iroh-gossip `=0.103.0`, iroh-tickets `=1.0.0`.
- `entity-wire --data D serve | pair | accept <ticket> | add | fetch <hash> --out F | ping <peer> | emit | peers`. Pairing: `pair` prints a one-time ticket with token; an endpoint hook rejects unpaired nodes except the RPC `pair` call; re-pairing a name replaces and revokes its old id. Key at `<data>/wire/key`, peers `peers.json`, blobs `<data>/wire/blobs`, control socket `<data>/wire/ctl.sock`, config `<data>/wire/config.json` (`name`, `relay` — default n0 public relays).
- `b3:<hex>` ↔ iroh hash (identical BLAKE3). `add` references in place (no copy). `fetch` tries each peer, downloads only missing ranges (resume verified: killed at 47 MB, resumed from 47,185,920 bytes).
- Event logs: gossip announces `{node, size}`; peers pull whole new lines via RPC; catch-up every 30 s; relays third-node logs. ~4 s propagation.
- RPC: ALPN `entity/rpc/0`, JSON in/out; built-ins `caps`, `logs`, `log`; `Node::on(method, handler)` for extensions. Added in wave 2: `Options::accept_push` (paired only), `fetch_from`, `push_to`, `has`, `export`, `request`.
- Measured: 1 GB intact (SHA-256 match); direct (hole-punched) almost always, starting on relay; 0.3 MB/s Mac↔host on bad Wi-Fi, 66 MB/s node-to-node on the host (CPU-bound on 4 cores). RTT 25 ms one day, 0.4–1.2 s the next (Wi-Fi).
- Limits: data path must be short (Unix socket path length); killing `fetch` while `serve` runs leaves the download running in `serve`; no `unpair`; `peers.json` edits need restart.

### 4.5 Compute — `crates/compute`, `docs/compute.md`
- Modules: `node` (advert + probe: load, RAM, battery, HID idle on macOS/Linux), `env` (env hash), `place` (`pin`, `Placer` trait, `Rules` v1, `Scorer` v2), `blob` (local CAS), `run` (`Runner` temp dir + pinned env + outputs→blobs; `Cache`), `transport` (`Local`, `Ssh`, `Fleet::submit`), `wire` (iroh transport; RPC `compute.caps`, `compute.missing`, `compute.cache_get`, `compute.run`).
- CLI: `entity-compute --home H pair|accept <ticket>|serve|nodes|run --needs near=X,gpu=…,kind=… [--no-cache] --in FILE -- <cmd>`. `<home>/nodes.json`: `[{"id":"backdesk"}]` (wire if paired) or `{"via":"ssh","ssh":"user@host"}` fallback.
- Design (§ compute.md): fleet table; four kinds of work; advert every ~5 s (`caps` arch/cores/ram/gpu/npu/speed/avail/usd_per_hr; `state` idle/ram_free/on_ac/battery/user_active/heat; `holds`); hard filters (GPU, RAM, battery <20%); v1 rules (near → most input bytes → not touched > on AC > most free power); v2 cost in seconds (data move + run + battery/heat + user-active penalty + dollars at $1 = 6 min + 5 s if not near); pull/work-stealing; key = BLAKE3(run, inputs, env), env = os+arch+every tool's path+`--version` (incl. inside `sh -c`), cached in `<home>/env.json`; `cache:false` never touches caches; only exit-0 cached; cache records gossiped as `job.done`; outputs copied to backdesk so a phone is never sole holder; sandbox = reproducibility not security (fresh temp dir, `in/N`, `out/`, env cleared except PATH HOME USER, `LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=0`); agent sessions checkpoint every turn end (transcript + workdir hash), lid-close → `agent.moved` → `claude --resume` on host, never live-migrated; failure → re-place, 3 tries then `job.failed`; phones (Android minis: LiteRT NPU via WorkManager while charging; iOS only own photos, foreground/BGProcessing; no background GPU on iPhone); cloud burst = leased node with `usd_per_hr`, autostop, `cost.spent` ledger, budgets ($2/job, $10/day example) → over budget becomes a Scene choice ("Rent an H100 for ~$1.40?").
- **Caller always dials** (design change in wave 2): runner→caller pulls timed out (dead IPv6 direct path, likely macOS firewall) → caller pushes inputs (iroh-blobs push) and fetches outputs; all BLAKE3-verified.
- Measured: SSH test (63 MB) — Mac 3.9 s; host 1.4 s compute but 35 s SSH push; cache hits 0 ms / 178 ms. Wire test (16 MB) — near host 18.5 s (push 3.3 s, run 1.1 s, fetch 13.4 s); repeat 0.47 s cache hit; on Mac ran fresh (env differs: gzip bytes differ between macOS and Linux — 3,189,904 vs 3,203,402 bytes); local repeat 0 ms; cache=false always runs. Each CLI call spends ~1–2 s opening/closing an iroh endpoint.

### 4.6 Senses / hands / presence
- `entity run` starts one child per configured sense (`entity-senses <name>`, or the `entity-whatsapp` sidecar), restarts it on exit (1 s, backing off to 5 min while it keeps dying), logs unconfigured ones, `--no-senses` to skip. Children get `ENTITY_SUPERVISED=1` and a stdin pipe; end-of-file = parent gone = exit.
- `entity-senses [--data d] [telegram|imessage|mail …]` → `message.in` events into `<data>/inbox.jsonl` (wakes mind). Telegram long polling (50 s), media saved to `<data>/inbox/<b3hex>.<ext>`; iMessage copies `chat.db`(+wal/shm) to temp and reads the copy, incoming only, decodes `attributedBody`; mail IMAP over rustls with `BODY.PEEK` (stays unread) + IDLE, backoff. Cursors in `<data>/senses/`; iMessage/mail start at newest on first run. Missing secret → "not configured", others keep running. Telegram **refuses to run without `telegram_allow`**; iMessage needs the opt-in file `secrets/imessage` (`on`). `secrets/telegram_api` overrides the Bot API URL (senses + hands). `entity setup telegram` (→ `entity-senses setup telegram`): token → `getMe` → owner id typed or detected from their first message to the bot (confirmed, then marked seen) → writes the secrets 0600. Steps for the owner: `crates/senses/README.md` "Switch on Telegram in 3 steps".
- Secrets (plain files): `secrets/telegram` (bot token), `secrets/telegram_allow` (numeric user ids — **required for safety: without it anyone finding the bot reaches a system that can run shell commands**), `secrets/mail` (`{"host","user","pass"}` app password, optional port/folder), `secrets/ntfy` (topic URL, optional token line 2). iMessage needs Full Disk Access; sending needs one macOS Automation prompt.
- `entity-hands '<json>'`: `shell` (sh -c, timeout default 120 s, 64 KB capture), `message.out` (Telegram sendMessage, iMessage via osascript with text passed as argument, WhatsApp queued in `<data>/outbox/whatsapp.jsonl` for the sidecar), `open` (open/xdg-open). No permission gate; every action logged as `hand.done` (+ `message.out`) into the inbox; the wake filter keeps successes quiet.
- The mind acts with `{"hand":{…}}` → `entity-hands --data <data> '<json>'` in the background (`crates/mind/src/hand.rs`). **Outward gate**: `message.out` runs only while the mind handles the owner's own `you.chose`/`you.said` (not from `senses.*`); otherwise it is held and logged as `mind.failed {held}`. Each wake also gets a `<messages>` part: the last 24 h of message.in/out with kind, chat id and sender, so a reply can be addressed.
- `entity-notify [--level info|needs-you|urgent] [--title] [--click url] msg` → ntfy priorities 2/4/5. Self-hosting ntfy on the host documented (README's Docker image name flagged by its builder as from-memory [?]).
- WhatsApp: `senses/whatsapp/` Go sidecar on whatsmeow (pure-Go SQLite). `entity-whatsapp --data d pair` (= `entity setup whatsapp`) shows the QR code, writes `secrets/whatsapp/{session.db,paired}`; run mode = JSONL (stdout `{kind,body}` events, stdin `{chat,text}` sends). Skips own messages, broadcasts and groups (unless in optional `secrets/whatsapp_allow`). Replies only into chats that wrote within 72 h, 2–5 s pause, mark read, typing ~6 chars/s (2–12 s), 5 s between sends, 30/hour. **Burner number first** (ban risk). Built and unit-tested (`go test`); never paired or connected.
- `entity-notify` is also run by `entity run` (level needs-you, title = thing label, message = caption) when a scene thing turns `needs`, only if `secrets/ntfy` exists.
- Tested against mock servers / fake data: `crates/mind/tests/telegram_flow.rs` runs the real `entity run` binary with a mock Bot API (scripted `cmd:` mind; `ENTITY_FLOW_MODEL=sonnet` for a real `claude -p` mind, passed 2026-11-29 in ~12 s). Nothing real sent or read.

### 4.8 Agent sessions — `crates/sessions`, `crates/mind/src/sessions.rs`, `body/sessions.rs` (2026-11-29)

The owner's Claude Code, Codex, Gemini CLI, Antigravity and Cursor chats, on every node, as things. Research and adopt/wrap/build per capability: [research/agent-sessions.md](research/agent-sessions.md).

- **Read** (`entity-sessions`, depends on proto only): each engine's own store, read-only. Claude/Codex JSONL incrementally by byte offset (only whole lines); Gemini JSON/JSONL (`$set`/`$rewindTo`, cwd from `sha256(cwd)` or `projects.json` slugs) and Antigravity (list only) whole; Cursor `state.vscdb` opened `mode=ro&immutable=1`. Each session → `proto::Session` (contracts §3.1) + TranscriptLines. Limits from Claude `quotaLimits`/429 records and Codex `rate_limits` windows. Index cache `<data>/sessions/index.json`; first pass over ~2 GB of stores ≈ 35 s on the Mac (background priority), then ≈ 10 ms.
- **CLI**: `entity sessions [list] [--all] [--engine e] [--status s] [--on local,backdesk]`, `search <words>` (byte-filtered before JSON parsing, ~5 s for a miss over everything), `show <id> [<id>…]` (two ids = one merged view by time), `tail <id>`, `continue <id> --engine codex[,agy,…] [--text …] [--native] [--dry]`. `--on host` runs it on another node over ssh (`ENTITY_REMOTE_BIN`, default `~/entity-dev/bin/entity`). List hides subagent threads and headless runs (`claude -p`, `codex exec`) unless `--all`.
- **Handoff** (`continue`): a pack (every owner prompt, touched files, newest steps verbatim, 24 KB budget) goes in as the first context of the target engine, run as an entity agent (`agents/handoff-<ulid>.jsonl`) in the session's cwd. Same engine on the same node = native resume (Claude with `--fork-session`, so the original file is untouched; Codex/Gemini/agy only with `--native`). A limited or missing engine hands on to the next in the list, with its steps added to the pack. Events: `session.handoff`, `session.continued`.
- **Engines live**: `codex exec --json` (resume = `codex exec … resume <id> -`), `gemini -p -o stream-json` (`--resume`), `agy -p --output-format stream-json` (`--conversation`; verified 2026-11-29). `ENTITY_MIND_MODEL` takes a list: the first logged-in engine thinks (`first_ready`), so a node without `claude` runs the mind on Codex or Antigravity.
- **Body**: `entity run` watches sessions every 15 s (`--no-sessions`, `ENTITY_SESSIONS_EVERY`) and emits `session.seen` (new or changed status); it runs `session.continue` requests for sessions it holds. Wake rules: only a newly limited session or a failed continue wakes the mind.
- **Phone (v1 built, `apps/ios/`, §4.9)**: sessions run on backdesk (or the Mac when present); the iOS/iPadOS node connects via the bridge today (`NodeTransport` protocol seam ready for iroh wire), reads `session.seen` + on-demand transcripts, approves/steers waiting sessions, and writes `session.continue`. No relay, no vendor cloud.

### 4.9 Nodes: iOS / iPadOS app — `apps/ios/` (2026-11-30)

Native SwiftUI iOS 18+ / iPadOS 18+ node (`apps/ios/EntityNode.xcodeproj`, Swift package `EntityNodeKit` + `EntityNodeUI`, universal iPhone + iPad).

- **Transport & Identity (`NodeTransport`, `NodeIdentity`)**: connects over the direct core WebSocket bridge (`ws://<host>:7878` over LAN or SSH tunnel) using `WebSocketTransport` (exponential backoff reconnect, keepalive pings, offline outbox queue, `{"hello":{"node":…}}` handshake). Persistent per-device node name (`[A-Za-z0-9_-]`) and Keychain-stored 32-byte Ed25519 key (compatible with `iroh::SecretKey`). All upper layers depend only on the `NodeTransport` protocol, with `IrohWireTransportPlaceholder` marking the drop-in seam for `crates/wire` via UniFFI XCFramework later.
- **Bridge extensions (`crates/mind/src/bridge.rs`)**: backwards-compatible additions for remote nodes: `hello` node identification (tags emitted events as `source: "node.<name>"`), hydrating indexed sessions on connect as `session.seen`, on-demand `session_transcript` fetch, inbound `{"continue":…}` → `session.continue`, rich voice `{"said":{text,audio_ms,latency_ms,barge_in,heard}}` → `you.said`, and `{"hush":true}` → `face.hush`.
- **Sessions (`SessionStore`, `SessionsListView`, `SessionDetailView`)**: live index from `session.seen` across nodes, instant search (title, cwd, engine, node, transcript), status/engine filters (`All`, `Needs You`, `Running`, `Limited`, `Failed`, `Done`), live transcript streaming, explicit Approve ✓ / Answer / Steer bar when waiting, and cross-engine `Continue…` sheet sending `session.continue` (`codex,agy`, etc.) with live `session.handoff` / `session.continued` banners.
- **Voice (`VoiceController`, `VoiceDockView`)**: reuses `EntityFaceCore` extracted from `apps/face-swift` (Silero VAD v6 32 ms + Smart Turn v3.2 + Parakeet TDT v3 int8 + Kokoro 82M ANE v3 + echo-cancelled `AVAudioEngine` VoiceProcessingIO + iOS `AVAudioSession`). Push-to-talk (hold to speak) and hands-free full-duplex modes, `mind.said` playback, automatic and manual barge-in (`barge_in: true` + `heard` sentences, `face.hush`). Models cache in `Library/Caches/entity-face` on device (`~/.cache/entity-face` on macOS), never in git or iCloud backup.
- **Scene & the hand (`SceneCanvasView`, `ThingFormView`, `TouchKernel`, `OutwardGateBar`)**: true-form cards per `SceneThing.kind` (server LEDs, person, message, code, plan, variant, sandboxed `WKWebView` with CSP `default-src 'none'` + 8 pt grip frame for `view`), directed flow edges, full deterministic `TouchKernel` Swift port (tap, hold, drag, throw, flick-away, stack, pull-apart, two-finger pinch/spread, undo), and two-step explicit ✓ gate for outward choices.
- **Notifications (`NeedsYouNotifier`)**: local `UNUserNotificationCenter` alerts behind `NotificationDelivering` (APNs seam later), transition-deduped for scene `needs`, waiting/limited sessions, and failed continues, with tap deep-linking.
### 4.6b Connectors — `crates/connectors` (since 2026-11-29)
- Binary `entity-connect` (also `entity connect …` / `entity import …` from the `entity` binary, which execs the sibling binary). Depends only on proto. Layout, record shape and kinds: [data.md §7](data.md); research: [research/connectors.md](research/connectors.md).
- `entity connect` lists instances + health · `entity connect <name>… | --all [--watch]` · `entity connect add <name> <kind> [path…] [--origin o] [--every s]` · `entity import <path> [--as kind] [--origin o] [--name n] [--land]` · `--kinds` · `--no-events`.
- Env: `ENTITY_DATA` (state `connectors/<name>/{state,health}.json`, events to `inbox.jsonl`), `ENTITY_SELF` (records, default `<data>/self`), `ENTITY_IN` (landings, default `~/in`), `ENTITY_NODE`.
- Code: `lib.rs` (Record, Pass = one idempotent pass with checkpoint and writers, Health, Backoff, `run_once`), `tree.rs` (folder or zip read in place), `land.rs` (verified landing, append-only mirror), `text.rs` (HTML, dates in many formats), `conn/*` (one file per source; `formats.rs` = ics/vcf/csv).
- Measured on backdesk (HDD, 2026-11-29): six Takeouts (~71 GB, 10 mbox files) → 323k stream records in 173 s first pass, 0.04–0.15 s per Takeout unchanged re-pass; 2,627 iCloud notes 1.9 s; 248 Codex sessions (1.7 GB, part zstd) 33 s.
- Not yet run as a service: backdesk's unit does not start it (run `entity connect --all --watch` by hand or add a unit). The Mac's agent logs and Chrome reach backdesk only after a Mac relay or `--land`.

### 4.7 Face — `apps/face-swift/` (v1.5, default) and `face/` (v1), `docs/face.md`
- **v1.5 native** (2026-11-29): one Swift binary `entity-face` on FluidAudio 0.18.4 (CoreML/ANE): `AVAudioEngine` voice-processing I/O (echo cancel) → Silero VAD 32 ms → Smart Turn v3.2 → Parakeet TDT v3 int8 → `you.said`; say lines → Kokoro 82M ANE v3 → speakers; barge-in and `{"hush":true}` stop speech; optional Apple Foundation Models talker ack. Same JSONL contract. Build: `cd apps/face-swift && swift build -c release --scratch-path ~/.cache/entity-face-swift/build`; models: `entity-face --fetch` (0.86 GB into `~/.cache/entity-face`); test: `test/roundtrip.sh`. Measured: end of speech → text ~215 ms, first audio 46–72 ms, barge-in 94 ms, peak ~0.3 GB. Details and limits: face.md §0.
- Stack v1: **Silero VAD v6 → Parakeet TDT 0.6B v3 (parakeet-mlx) → Kokoro-82M int8 (kokoro-onnx)**; Python 3.12 + uv (`uv.lock`), no torch; licenses MIT / CC-BY-4.0 / Apache-2.0 only.
- Run: `cd face; uv sync; uv run python -m face.models; ./make_test_wavs.sh; uv run face --test-wav testdata/long.wav --out-wav /tmp/face.wav --metrics`; live: `uv run face --inbox <events.jsonl> --say <say.jsonl>` (stdout/stdin without flags). Flags `--stt stream`, `--end-ms`, `--ack-after`, `--voice`, `--node`, `--barge-on 0.7`.
- Output `you.said` events (`body {text, audio_ms, latency_ms, barge_in?}`) that parse with entity-proto; input `mind.said`, `{"say"}`, `{"text"}` or plain text.
- Measured on M4 Pro 24 GB with synthetic `say -o` speech: end-of-speech→text 426–519 ms (median ~450; 320 ms is the silence wait; Parakeet 64–134 ms); 200 ms window → 269–384 ms but splits "Wait, stop. / Actually, never mind."; TTS first audio 113–190 ms; "One sec." filler 0 ms (pre-synthesized); barge-in 96 ms; voice-to-voice ≈0.6 s before the mind answers; peak 2.9 GB; models 132 MB new + Parakeet 2.5 GB; venv 420 MB; streaming STT slower on short turns → batch default. **Mic never turned on; no echo cancellation → use headphones.**
- Roadmap: v1.5 native Swift face on FluidAudio (CoreML/ANE) + Apple VoiceProcessingIO echo cancel + Smart Turn v3 (~150 ms turn end) + int8 Parakeet (~1 GB), same JSONL contract. v2: Unmute-style cascade on MLX (Kyutai STT 1B semantic VAD + Kyutai TTS 1.6B speaking streamed text), then a full-duplex face (Moshi int4 on MLX; later PersonaPlex / NemotronLabs VoiceChat) handling backchannels at ~200 ms and delegating via `ask_mind(text)`; gate: real-time and <8 GB.
