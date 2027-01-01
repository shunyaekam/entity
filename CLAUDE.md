# entity

A JARVIS-like personal operating system meant to **replace the owner's computer**. It is one closed loop through the world, **SENSE → CORE → ACT → WORLD → SENSE**, with MEMORY and THINK attached to the core.

- It is hosted on one always-on Linux box, **backdesk**. Every other device (Mac, phones, iPad, lamp…) is a node that senses, acts and lends compute.
- The core is a plain, always-on loop. The **mind** is one fresh `claude -p` call per meaningful event, run on a subscription, never the API. **Workers** are disposable agents, each with one append-only transcript.
- Memory is plain files plus a throwaway SQLite index: the index is the map, the files are the territory.
- Devices are linked with iroh (no Tailscale or Syncthing).
- The interface is **a tool you work through, JARVIS-style** (owner, 2026-11-29: "high throughput low text software that he uses as a tool to enhance"): the real work at full fidelity in the middle, point + speak, agents as hands on the object, compare variants, instruments on the object, one phrase → many parallel jobs. Mockup 8 (workbench) is the direction under evaluation; the earlier calm "blank screen + one caption" direction (6/7) was rejected.
- **Next priority: do the owner's daily work through entity** (agent sessions, browser, workbench). See docs/roadmap.md §7.2.

Rust workspace + Tauri v2 shell + Swift voice face (Python prototype as fallback). Public, MIT OR Apache-2.0, at github.com/shunyaekam/entity.

## Mandatory canon

Read [docs/CANON.md](docs/CANON.md) as the mandatory product and competitive benchmark canon.
Keep its principles, evidence, scorecard and milestones current as the project changes.

## Read these for context

| Doc | What it holds |
|---|---|
| [docs/vision.md](docs/vision.md) | why it exists, the owner's wishes, the design principles |
| [docs/decisions.md](docs/decisions.md) | every decision in order, with the reason and what was rejected |
| [docs/architecture.md](docs/architecture.md) | the 15 planned parts, how today's system fits, how to run each part |
| [docs/interface.md](docs/interface.md) | UI mockups 0–9, what was liked and disliked; 6/7 rejected on 2026-11-29, 8-workbench "lacked something", 9-presence (8 + JARVIS as one presence) under evaluation |
| [docs/status.md](docs/status.md) | what is built, what isn't, known bugs |
| [docs/roadmap.md](docs/roadmap.md) | the v1 plan, the next round, the backlog, open questions |
| [docs/contracts.md](docs/contracts.md) | the shared shapes (Event, Thing, TranscriptLine, Job, Scene, Depth) |
| [docs/interaction.md](docs/interaction.md) | the hand: the fixed gesture grammar (tap, hold, drag, throw, flick-away, stack, pull-apart, spread, pinch, undo), same-frame and no model |
| [docs/compute.md](docs/compute.md), [docs/face.md](docs/face.md) | deep designs of distributed compute and the voice |
| [docs/data.md](docs/data.md) | life data: imports vs senses, where received bytes land, importer order, every online source and how to export it, **§7 connectors** (`entity connect`, `entity import`, records in `<data>/self/`) |
| `CLAUDE.local.md` | **local only, gitignored**: hardware, the owner's data, migration plans, pending items, rules they set |

## Design principles (the short version)

1. **Physically grounded.** Every part maps to something real: devices, bytes, sensors, actuators, wires, compute, time. Reject invented categories (products, values, topics taxonomies, Gantt charts, device roles).
2. **Less is more.** Don't build a part until its absence hurts.
3. **Low text, visual — and the work is the interface.** The real artifact at full fidelity is the screen; words only as a spoken command and tiny tags on objects. Chats exist only in the debug layer (`d`).
4. **A tool that multiplies throughput, not a calm screen.** Point + speak; agents are hands on the object; compare, don't read; instruments on the object (coloured only by deviation); one phrase → many parallel jobs; simulate, then ✓. ("Show the error, blank when all is fine" was dropped 2026-11-29: it kept "low cognitive load" and lost "do astronomically more".)
5. **Modular and swappable.** Parts share only `proto`.
6. **Own the data, local first.**
7. **Maximum access, no permission gates, but everything is logged and reversible.** Outward commitments (speaking as the owner, replying, spending, logging in) get a ✓.

## Rules for working on this repo

- **Personal data never goes in git.** The `.gitignore` covers scan/, data/, *.sqlite, *.db, .env, .claude/ and CLAUDE.local.md. Keep the owner's personal details out of public docs and commits.
- Parts depend only on `crates/proto`. The core (kernel + mind + engines) is one unit; it also uses `entity-store` as a library for depth only (see docs/contracts.md).
- Build in waves of subagents: one twig worktree per part, a "done when" test for each, then a review, `cargo test --workspace`, merge to `main` and push. Cargo.lock conflicts: take ours, then re-run the tests.
  - Worktrees (twig = copy-on-write, near-zero disk): `git twig new -b part/<name> ~/worktrees/entity-<name> main` · `git twig list` · merge with `git merge part/<name>` on `main`, then `git twig remove ~/worktrees/entity-<name>` (never `git worktree add`, never force).
  - Builds: run cargo through `cargo gc` (`cargo gc build`, `cargo gc test --workspace`); it drops artifacts no recent build uses. One-off reclaim: `cargo gc --unused`.
- **Delegate long or multi-step operations to subagents** to conserve the main chat's context.
- **Data rules (owner):** no replicas of physical files, but NEVER lose novel information; commit history always stays intact. Never delete `~/.codex` (in use).
- Worktrees live in `~/worktrees` (outside iCloud-synced `~/Documents`).
- On backdesk, agents write only in `~/entity-dev/` and `~/.entity/`. Never modify, move or delete the owner's files there without asking.
- No real messages or notifications are sent, and the real Messages DB or mail is never read, until the owner switches that sense on.
- UI mockups are local HTML files, never published.
- **Keep these docs true.** Any chat that makes or changes a decision appends it to `docs/decisions.md` (dated, with the why). Any chat that builds, changes or breaks a part updates `docs/status.md`, plus `docs/roadmap.md` if the plan moved. Personal/hardware/data facts go in `CLAUDE.local.md`.

## Run it (Mac; backdesk 24/7)

```sh
# once, if cargo isn't found in zsh:
echo '. "$HOME/.cargo/env"' >> ~/.zprofile && exec zsh -l

taskpolicy -b cargo gc test --workspace -j 2          # all tests (Mac: low priority, -j 2 to stay cool)
taskpolicy -b cargo gc build --release -j 2           # every binary into target/release/ (prefer building on backdesk)

# the Mac half (the mind + voice; backdesk runs the rest 24/7):
ENTITY_DEPTH_FROM=ssh:user01@backdesk target/release/entity run --voice --wire
sh deploy/mac-relay.sh run                            # one incremental pass of Mac live logs + Chrome → backdesk:~/.entity/in/mac-live/ (enable|disable|status for 15-min launchd agent)
cd apps/shell && npm install && npm run dev           # the shell window (2nd terminal)
(cd apps/face-swift && swift build -c release --scratch-path ~/.cache/entity-face-swift/build)  # the native face, once

cargo run -p entity-mind --bin entity -- run          # just the core loop + bridge on ws://127.0.0.1:7878
target/release/entity sessions --on local,backdesk    # every Claude Code/Codex/Gemini/Cursor session; then search/show/tail/continue (docs/architecture.md §4.8)
node apps/shell/dev/replay.mjs --auto --loop          # demo without the real core
```

`entity run` = mind + shell bridge + **live depth** (from the store index: `ENTITY_DB` or `~/.entity/index.sqlite`, or `--depth-from ssh:user@host` which copies the far index over ssh when it changes; `--no-depth` turns it off) + **agent sessions watcher** (`--no-sessions` turns it off). Each other part is behind a flag: `--voice` starts the face (speaks every `mind.said`; the native Swift face `apps/face-swift` when built, else the Python one via `uv`), `--mic` also listens (native face: echo-cancelled, speakers OK; Python face: headphones), `--wire` starts `entity-wire serve` so event logs sync with paired nodes (pair once: `target/release/entity-wire pair` here, `entity-wire accept <ticket>` on the other node). Details: [docs/architecture.md](docs/architecture.md) §4.1.

On the owner's Mac, `~/.cargo/config.toml` sets `build.target-dir = ~/.cache/cargo-target` so builds stay out of iCloud-synced `~/Documents`; there, read `target/` as `~/.cache/cargo-target/`.

The data dir is `~/.entity` (`ENTITY_DATA`).

**Split (since 2026-11-29; connectors + sessions services 2026-11-30): backdesk runs everything but the mind 24/7, the Mac runs the one mind** (`claude` is logged in only there). backdesk: user unit `entity` = `entity run --no-senses --no-mind --wire` (sessions on by default, nvm node v26.7.0 / Codex on PATH; `journalctl --user -u entity -f`) + `entity-connect.timer` (`entity connect --all` every 15 min, `Nice=15`, `IOSchedulingClass=idle`; `systemctl --user list-timers entity-connect.timer`; `journalctl --user -u entity-connect -f`). Update backdesk: `cd ~/entity-dev/src && git pull && sh deploy/backdesk.sh`. Mac: `entity run --voice --wire` (catch-up via `~/.entity/wire/relayed.json`), plus optional login agents `sh deploy/mac-agent.sh enable|disable|status` and `sh deploy/mac-relay.sh enable|disable|status|run` (both off by default). To move the mind to backdesk: log in there (or set `ENTITY_MIND_MODEL=codex`), drop `--no-mind` from the unit, run the Mac with `--no-mind`. Details: [docs/architecture.md](docs/architecture.md) §4.1 "Run it split".
