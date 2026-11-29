# entity

A JARVIS-like personal operating system meant to **replace the owner's computer**. It is one closed loop through the world, **SENSE → CORE → ACT → WORLD → SENSE**, with MEMORY and THINK attached to the core.

- It is hosted on one always-on Linux box, **backdesk**. Every other device (Mac, phones, iPad, lamp…) is a node that senses, acts and lends compute.
- The core is a plain, always-on loop. The **mind** is one fresh `claude -p` call per meaningful event, run on a subscription, never the API. **Workers** are disposable agents, each with one append-only transcript.
- Memory is plain files plus a throwaway SQLite index: the index is the map, the files are the territory.
- Devices are linked with iroh (no Tailscale or Syncthing).
- The interface is a **blank screen you look into by depth**: today → everything → whole life. Things appear in their true form, agents show up as light moving on things, and the entity speaks in one short first-person caption.

Rust workspace + Tauri v2 shell + Python voice prototype. Public, MIT OR Apache-2.0, at github.com/shunyaekam/entity.

## Read these for context

| Doc | What it holds |
|---|---|
| [docs/vision.md](docs/vision.md) | why it exists, the owner's wishes, the design principles |
| [docs/decisions.md](docs/decisions.md) | every decision in order, with the reason and what was rejected |
| [docs/architecture.md](docs/architecture.md) | the 15 planned parts, how today's system fits, how to run each part |
| [docs/interface.md](docs/interface.md) | UI mockups 0–6, what was liked and disliked; 6-blank is the accepted direction |
| [docs/status.md](docs/status.md) | what is built, what isn't, known bugs |
| [docs/roadmap.md](docs/roadmap.md) | the v1 plan, the next round, the backlog, open questions |
| [docs/contracts.md](docs/contracts.md) | the shared shapes (Event, Thing, TranscriptLine, Job, Scene, Depth) |
| [docs/interaction.md](docs/interaction.md) | the hand: the fixed gesture grammar (tap, hold, drag, throw, flick-away, stack, pull-apart, spread, pinch, undo), same-frame and no model |
| [docs/compute.md](docs/compute.md), [docs/face.md](docs/face.md) | deep designs of distributed compute and the voice |
| [docs/data.md](docs/data.md) | life data: imports vs senses, where received bytes land, importer order, every online source and how to export it |
| `CLAUDE.local.md` | **local only, gitignored**: hardware, the owner's data, migration plans, pending items, rules they set |

## Design principles (the short version)

1. **Physically grounded.** Every part maps to something real: devices, bytes, sensors, actuators, wires, compute, time. Reject invented categories (products, values, topics taxonomies, Gantt charts, device roles).
2. **Less is more.** Don't build a part until its absence hurts.
3. **Visual, low text, but "you can have some words".** Show the thing, plus one short first-person line saying what's happening.
4. **Show the error, not the state.** The screen is blank when all is fine; only change and "needs you" (amber glow) appear.
5. **Things, not chats.** Chats exist only in the debug layer (`d`). Fork and merge happen internally and show up as variants.
6. **Modular and swappable.** Parts share only `proto`.
7. **Own the data, local first.**
8. **Maximum access, no permission gates, but everything is logged and reversible.** Outward commitments (speaking as the owner, replying, spending, logging in) get a ✓.

## Rules for working on this repo

- **Personal data never goes in git.** The `.gitignore` covers scan/, data/, *.sqlite, *.db, .env, .claude/ and CLAUDE.local.md. Keep the owner's personal details out of public docs and commits.
- Parts depend only on `crates/proto`. The core (kernel + mind + engines) is one unit; it also uses `entity-store` as a library for depth only (see docs/contracts.md).
- Build in waves of subagents: one twig worktree per part, a "done when" test for each, then a review, `cargo test --workspace`, merge to `main` and push. Cargo.lock conflicts: take ours, then re-run the tests.
  - Worktrees (twig = copy-on-write, near-zero disk): `git twig new -b part/<name> ~/worktrees/entity-<name> main` · `git twig list` · merge with `git merge part/<name>` on `main`, then `git twig remove ~/worktrees/entity-<name>` (never `git worktree add`, never force).
  - Builds: run cargo through `cargo gc` (`cargo gc build`, `cargo gc test --workspace`); it drops artifacts no recent build uses. One-off reclaim: `cargo gc --unused`.
- On backdesk, agents write only in `~/entity-dev/` and `~/.entity/`. Never modify, move or delete the owner's files there without asking.
- No real messages or notifications are sent, and the real Messages DB or mail is never read, until the owner switches that sense on.
- UI mockups are local HTML files, never published.
- **Keep these docs true.** Any chat that makes or changes a decision appends it to `docs/decisions.md` (dated, with the why). Any chat that builds, changes or breaks a part updates `docs/status.md`, plus `docs/roadmap.md` if the plan moved. Personal/hardware/data facts go in `CLAUDE.local.md`.

## Run it (Mac; backdesk 24/7)

```sh
# once, if cargo isn't found in zsh:
echo '. "$HOME/.cargo/env"' >> ~/.zprofile && exec zsh -l

cargo test --workspace                                # all tests
cargo build --release                                 # every binary into target/release/ (or your build.target-dir)

# everything on the Mac, one command (the body):
ENTITY_DEPTH_FROM=ssh:user01@backdesk target/release/entity run --voice --wire
cd apps/shell && npm install && npm run dev           # the shell window (2nd terminal)

cargo run -p entity-mind --bin entity -- run          # just the core loop + bridge on ws://127.0.0.1:7878
node apps/shell/dev/replay.mjs --auto --loop          # demo without the real core
```

`entity run` = mind + shell bridge + **live depth** (from the store index: `ENTITY_DB` or `~/.entity/index.sqlite`, or `--depth-from ssh:user@host` which copies the far index over ssh when it changes; `--no-depth` turns it off). Each other part is behind a flag: `--voice` starts the face (speaks every `mind.said`; needs `uv`), `--mic` also listens (headphones: no echo cancel yet), `--wire` starts `entity-wire serve` so event logs sync with paired nodes (pair once: `target/release/entity-wire pair` here, `entity-wire accept <ticket>` on the other node). Details: [docs/architecture.md](docs/architecture.md) §4.1.

On the owner's Mac, `~/.cargo/config.toml` sets `build.target-dir = ~/.cache/cargo-target` so builds stay out of iCloud-synced `~/Documents`; there, read `target/` as `~/.cache/cargo-target/`.

The data dir is `~/.entity` (`ENTITY_DATA`).

**On backdesk (24/7):** the user service `entity` runs `entity run --no-senses --wire` (`journalctl --user -u entity -f`; update with `cd ~/entity-dev/src && git pull && sh deploy/backdesk.sh`). Its mind waits until `claude` is logged in there: `ssh -t backdesk '~/.local/bin/claude auth login'`. Shell from the Mac: `ssh -N -L 7878:127.0.0.1:7878 backdesk`, then `npm run tauri dev` as usual. Details and wire pairing: [docs/architecture.md](docs/architecture.md) §4.1 "Run it on backdesk".
