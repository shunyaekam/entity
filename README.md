# entity

A personal operating system built as one closed loop through the world:

```
 SENSE ──► CORE ──► ACT ──► WORLD ──► SENSE
            │
     MEMORY + THINK
 carried by the WIRE, running on NODES, seen through FACE + CANVAS
```

| Part | Folder | Job |
|---|---|---|
| proto | `crates/proto` | the shared shapes (see [docs/contracts.md](docs/contracts.md)) |
| kernel | `crates/kernel` | event log, inbox, timers, agent tree |
| mind | `crates/mind` | wakes on an event, makes one model call, acts, sleeps |
| engines | `crates/engines` | drivers for `claude -p` (Codex and Gemini are stubs) |
| store | `crates/store` | file watcher, BLAKE3 index (SQLite), lenses on demand |
| wire | `crates/wire` | moves bytes between devices (iroh) |
| compute | `crates/compute` | runs jobs on the best machine |
| hands | `crates/hands` | acts on computers: shell, send message, open (browser and GUI later) |
| senses | `crates/senses` | brings the world in: Telegram, iMessage, mail |
| presence | `crates/presence` | reaches you: phone push via ntfy (calls later) |
| face | `face/` | local voice: speech in, speech out (Python prototype, see [docs/face.md](docs/face.md)) |
| shell | `apps/shell` | the one app on every device: the work at full fidelity, depth, canvas |

Every part is swappable, and parts share nothing except `proto`.

**Start reading at [CLAUDE.md](CLAUDE.md)**: it explains the project and links the full docs (vision, decisions, architecture, status, roadmap).

License: MIT OR Apache-2.0
