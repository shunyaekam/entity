# shell

The one app that runs on every device. It shows a blank screen with a breathing point, and draws whatever the core sends it.
It is a Tauri v2 window around plain HTML/JS (`src/index.html` + `src/app.js`, about 60 KB, no framework, no build step).

![something needs you](docs/1-something-needs-you.png)

## Run

With the real core:

```sh
entity run --data /tmp/entity-dev   # terminal 1: kernel + mind + this websocket on 127.0.0.1:7878
npm install && npm run tauri dev    # terminal 2: the window
node dev/say.mjs "plan a small server that sends me a daily weather summary"   # optional: talk without the window
```

`dev/say.mjs` sends one message (`--choice <id>`, `--touch <id>`, or text for `said`) and prints the scenes that come back. With the demo instead:

```sh
npm install                  # Tauri CLI + ws, locally
node dev/replay.mjs          # terminal 1: a fake core that replays the Ravi demo
npm run tauri dev            # terminal 2: the window
```

- `node dev/replay.mjs --auto --loop` plays the demo hands-free, again and again.
- `node dev/replay.mjs --depth depth.json` sends a real depth view instead of the sample, e.g. from `entity-store depth > depth.json` (crates/store).
- Without `--auto`, the demo waits for you at every choice. Tap the breathing point (or press space on the blank screen) to play it again.
- The socket defaults to `ws://127.0.0.1:7878`. Change it with `ENTITY_WS=ws://host:port npm run tauri dev`, or `?ws=` in the URL when `src/index.html` is opened in a browser.
- `src-tauri` is kept out of the root Cargo workspace (it has its own `[workspace]`), so `cargo test` at the repo root does not build Tauri.

## Use

| Input | Effect |
|---|---|
| scroll, drag, ↑ ↓, + − | look in depth: today → everything → whole life |
| click a thing | `{"touch":{"thing":id}}` (a person also shows their message) |
| click a choice | `{"choice":{"id":…}}` |
| type anything | a quiet field opens; Enter sends `{"said":"…"}`, Esc closes |
| `d` (alone) | debug layer: raw events, transcripts, scene diffs, what you sent |
| speaker, top left | read captions aloud |

## Protocol

One JSON object per websocket message (newline-separated objects also work).

**Core → shell**

```jsonc
{"scene": <proto::Scene>}             // render; diffed against the previous scene so changes animate
{"event": <proto::Event>}             // debug layer only
{"transcript": <proto::TranscriptLine>} // debug layer only
{"depth": <proto::Depth>}             // the depth view (optional; a sample is built in):
{"depth": {
  "today":    [{"id":"p1","kind":"photo","label":"Photo · this morning","state":"working"}],
  "clusters": [{"id":"people","name":"People","count":1284,"kind":"person","size":100}],
  "span":     [2007, 2026]
}}
```

`depth` fields: `today` is up to 12 things you touched today (`state:"working"` draws an agent's light on it). `clusters` is up to 10 groups drawn as dot fields; `size` is the number of dots (default √count·1.6), and the first `photo` cluster becomes the timeline strip. `span` gives the first and last year of your life in the index. Positions are generated.

**Shell → core**

```jsonc
{"choice": {"id": "accept"}}
{"said": "keep it simple"}
{"touch": {"thing": "zoom"}}   // "point" = the breathing point
```

## How a Scene is drawn

The Scene says what is going on, and the shell picks the form. `kind` decides the form:

| `kind` | Drawn as |
|---|---|
| `person` / `face` | the first one is the person this is about: a face with a message badge. `body` (or else `sub`) is their message, shown on tap. When it goes `done` while a flow is on screen, a light flies from the last node to them, then ✓✓ sent. |
| `node` | a step in a flow. Nodes are laid out left to right by `edges` (a DAG). An edge back to an earlier node is drawn as the "keeps running" loop underneath. The pictogram is the thing's `icon` (calendar, server, video, link, message, ring; also clock, cloud, code, web, mail, file); without one it is picked from the id/label. While every node is `idle` the flow is a dashed sketch; once one starts, it becomes the solid project. |
| `variant` | options side by side. Each variant shows a mini copy of the flow plus its `label` and `sub` (`free` / `$` set the cost bar, `cloud` the glyph). A choice with the same id makes it tappable, and the picked variant grows into the real flow. |
| `plan` | a small chip under the sketch (where · effort · cost). |
| anything else | the thing in its true form (photo, note, doc, web, place, code, paper …), in a row. |

`state`: `working` = cyan agent light (orbit on nodes, packets along the incoming edge, light running round a card); `needs` = amber; `done` = white flash, then ✓.

Other rules:

- **Edge glow.** A scene whose only thing `needs` you and has no choices is shown as the amber glow at the right edge. The thing comes in when the next scene adds context.
- **Choices.** If a node or thing `needs` you, the choices sit above it (amber, like Approve). Otherwise they form a row of icons with words under them. The icon is the choice's `icon` (yes ✓, no ✕, talk ~, next →); without one it comes from the id/label (accept/approve → ✓, decline → ✕, talk → wave, else →).
- **Caption** is typed word by word. It stays until the next scene changes it. With the speaker on, it is spoken.
- **Status** is shown only when the scene has one. Parts are split on `·`; "…working/reading/sending/listening" turns cyan with a pulse, "…needs you" turns amber. `listening` also shows the voice wave.
- **Settle.** When a flow whose nodes are all `done` leaves the scene, it shrinks into the depth field next to the person, and a new dot appears there.

## Files

- `src/` is the whole UI (served as-is by Tauri).
- `src-tauri/` holds the native window; Rust only opens it and passes `ENTITY_WS`.
- `dev/replay.mjs` is the demo replayer; `dev/say.mjs` talks to a running core.
- `docs/` has screenshots of the replayed demo.
