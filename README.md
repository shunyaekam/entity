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
| kernel | `crates/kernel` | event log, scheduler, agent tree |
| mind | `crates/mind` | wakes on an event, makes one model call, acts, sleeps |
| engines | `crates/engines` | drivers for `claude -p`, `codex exec`, `gemini -p`, local models |
| store | `crates/store` | file watcher, BLAKE3 index (SQLite), lenses on demand |
| wire | `crates/wire` | moves bytes between devices (iroh) |
| compute | `crates/compute` | runs jobs on the best machine |
| hands | `crates/hands` | acts on computers: shell, browser, GUI |
| senses | `crates/senses` | brings the world in: messages, mail, cameras |
| presence | `crates/presence` | reaches you: push, live activity, calls |
| shell | `apps/shell` | the one app on every device: blank screen, depth, canvas |

Every part is swappable, and parts share nothing except `proto`.

License: MIT OR Apache-2.0
