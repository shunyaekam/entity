# shell

The one app that runs on every device. It shows a blank screen with a breathing point, and draws whatever the core sends it.
It is a Tauri v2 window around plain HTML/JS (`src/index.html` + `src/app.js` + `src/forms.js`, about 95 KB, no framework, no build step).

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
| tap a thing | peek: opens it (a person's or a note's words come up), `{"touch":{"thing":id,"gesture":"tap","patch":…}}` |
| hold a thing | focus: it comes near, the rest recede |
| drag / throw a thing | place it (a throw slides on with friction); onto another thing = stack; off a pile = pull apart |
| flick a thing away | put away: far and faint at the edge, never deleted |
| pinch / spread on a thing (trackpad) | far / near; spread on a pile pulls it apart |
| ⌘Z | undo the last gesture |
| click a choice | `{"choice":{"id":…}}` |
| type anything | a quiet field opens; Enter sends `{"said":"…"}`, Esc closes |
| `d` (alone) | debug layer: raw events, transcripts, scene diffs, what you sent |
| speaker, top left | read captions aloud |

## Protocol

One JSON object per websocket message (newline-separated objects also work).

**Core → shell**

```jsonc
{"scene": <proto::Scene>}             // render; diffed against the previous scene so changes animate
{"patch": <proto::ScenePatch>}        // merge into the current scene by thing id, e.g. a view's new body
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
{"touch": {"thing": "zoom", "gesture": "drag", "patch": {"things": [{"id": "zoom", "at": [0.2, 0.7]}]}, "quiet": true}}
                               // a gesture: the hand patch already applied on screen (docs/interaction.md)
```

## How a Scene is drawn

The Scene says what is going on, and the shell picks the form. Every thing is drawn as what it is (`src/forms.js`, one draw function per form; open `dev/forms.html` in a browser to see every kind in every state):

| `kind` | Drawn as |
|---|---|
| `node` | a step in a flow, laid out left to right by `edges` (a DAG); an edge back to an earlier node is the "keeps running" loop underneath. The step takes the form of its `icon` (or, without one, the words in its id/label): server → a physical box with status lights, calendar/clock → a calendar page with the date, video → a meeting screen, web/link → a browser card, message/mail → a speech bubble, file → a page, code → a terminal, cloud → a cloud; `ring`/unknown → the old circle with a pictogram. While every node is `idle` the flow is a dashed sketch (ghosted forms); once one starts, it becomes the solid project. A server whose words say "24/7"/"always on" hums once it is `done` (its power light breathes, a faint wave comes off its side). |
| `person` / `face` | a face generated from the name (skin tone, hair, eyes that blink, initials on the shirt; no images). The first one is the person this is about, with a message badge; `body` (or `sub`) comes up as a speech bubble on tap. When it goes `done` while a flow is on screen, a light flies from the last node to them, then ✓✓ sent. |
| `message` / `mail` / `chat` | a speech bubble with its text (`body`, else `label`), attached to its person: the person it shares an edge with, else the main person; the tail points at the face. |
| `photo` / `image` | a polaroid with a generated picture. If `body` is an image URL (`https:`, `data:image/`, `blob:`) or a path ending in an image extension, that image is loaded instead (in Tauri via `convertFileSrc` when the asset protocol is enabled). |
| `view` | model-written HTML/JS (`body`) in a sandboxed iframe: `sandbox="allow-scripts"` (opaque origin: no access to the shell, Tauri or storage) and a CSP `default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:` (no network). `size` [w, h] is a hint, clamped to the screen. It grows out of the centre (where the entity is), sits below the other things (bottom right while a flow is on screen), and on leaving shrinks toward the field. A new `body` (by scene or patch) cross-fades in place. Demo: `node dev/replay.mjs --view`. |
| `note` / `doc` / `file` / `pdf` | a page with lines (a note) or a printed page (a doc). |
| `web` / `link` / `page` | a browser card; the URL bar shows the domain found in `body`/`sub`/`label`. |
| `calendar` / `event` | a calendar page; the date comes from the words (`2026-12-03`, `Dec 3`, `3 Dec`, `tomorrow`), else today. |
| `video` / `zoom` / `meeting` | a meeting screen with people in tiles and a camera light. |
| `code` / `terminal` | a terminal window. |
| `plan` | a small chip under the sketch (where · effort · cost) with a tiny blueprint; elsewhere a blueprint sheet. |
| `variant` | options side by side, each a ghost copy of the flow plus its `label` and `sub` (`free` / `$` set the cost bar, `cloud` the glyph). A choice with the same id makes it tappable, and the picked variant grows into the real flow. On its own (e.g. in the depth view) a variant is two ghost copies forked from one point. |
| `cloud` | a cloud. |
| anything else | the old sprite (place, paper, chart …). |

`state` reads physically: `working` = light moves on the thing (a cyan light runs round it; a server's activity lights blink, a terminal scrolls, a note gets written, a meeting's speaker tile lights); `needs` = the thing comes forward (scales up, lifts toward you) in amber, and a face raises its brows; `done` = it settles back and dims, with a white flash and ✓.

**Edges** carry what flows: data moves along them as dots. Into a working node the dots run fast and cyan; once everything is done they trickle steadily; in the sketch the wires stay dashed.

Other rules:

- **Edge glow.** A scene whose only thing `needs` you and has no choices is shown as the amber glow at the right edge. The thing comes in when the next scene adds context.
- **Choices.** If a node or thing `needs` you, the choices sit above it (amber, like Approve). Otherwise they form a row of icons with words under them. The icon is the choice's `icon` (yes ✓, no ✕, talk ~, next →); without one it comes from the id/label (accept/approve → ✓, decline → ✕, talk → wave, else →).
- **Caption** is typed word by word. It stays until the next scene changes it. With the speaker on, it is spoken.
- **Status** is shown only when the scene has one. Parts are split on `·`; "…working/reading/sending/listening" turns cyan with a pulse, "…needs you" turns amber. `listening` also shows the voice wave.
- **Settle.** When a flow whose nodes are all `done` leaves the scene, it shrinks into the depth field next to the person, and a new dot appears there.

## Files

- `src/touch.js` is the hand: the gesture recognizer, the pure transforms (gesture → reversible hand patch), the undo stack and the mind-wins merge (`window.TouchKernel`, no dependencies; [../../docs/interaction.md](../../docs/interaction.md)). Tests: `npm test`. Dev page: open `src/index.html?demo=touch` from a static server at `apps/shell` (e.g. `python3 -m http.server`); `npm run touch-check` drives it in headless Chrome with real mouse/wheel/key input and writes `docs/touch-timing.json` + `docs/touch-*.png`.
- `src/` is the whole UI (served as-is by Tauri). `src/forms.js` draws things in their true form (`window.Forms`: `formOf`, `draw`, `flow`, `edgeLight`), self-contained so other views can reuse it; `src/app.js` is the scene, depth and input.
- `src-tauri/` holds the native window; Rust only opens it and passes `ENTITY_WS`.
- `dev/replay.mjs` is the demo replayer; `dev/say.mjs` talks to a running core; `dev/forms.html` is the gallery of every form in every state (`?still` freezes time, `?size=` sets the cell size).
- `docs/` has screenshots of the replayed demo.
