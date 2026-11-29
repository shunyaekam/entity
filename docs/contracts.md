# Contracts

Every part talks to the others through these five shapes. Nothing else is shared.
The Rust types live in `crates/proto`. Lines are JSON, one object per line (JSONL).

## 1. Event: something happened

```json
{"id":"01JD…","time":"2026-11-27T19:50:00Z","node":"mac","source":"senses.telegram",
 "kind":"message.in","body":{…},"parent":null}
```

- `id`: a ULID, so ids sort by time.
- `node`: the device where it happened. Node names use only `[A-Za-z0-9_-]`, because they double as log file names (`events/<node>.jsonl`).
- `kind`: written `noun.verb`. Kinds in use:

| Kind | From |
|---|---|
| `you.said`, `you.chose`, `you.touched` | the user (shell, CLI, voice); from the face `you.said` carries `text`, `audio_ms`, `latency_ms`, and on a barge-in `barge_in: true` + `heard` (the sentences of the interrupted reply that fully played, native face); `you.touched` carries `thing`, `label` and, from a gesture, `gesture`, the hand `patch` already applied on screen, and `quiet` (true = logged, no model call). See [interaction.md](interaction.md) |
| `mind.said`, `scene.set`, `scene.patch`, `mind.failed` | mind (`scene.set` carries a whole Scene, `scene.patch` a ScenePatch) |
| `face.hush` | anyone who wants the face to stop speaking now (the face also takes `{"hush":true}` on stdin); not emitted by the core yet |
| `depth.set` | whoever knows the depth view (carries a Depth) |
| `agent.spawned`, `agent.done` | kernel (`agent.done` carries `ok` and `limited`) |
| `file.new`, `file.changed`, `file.gone`, `file.written` | store, mind |
| `message.in`, `message.out` | senses, hands (body: `kind` telegram/imessage/whatsapp/mail, `from`, `chat`, `text`, `media` hashes) |
| `hand.done` | hands (`hand`, `action`, `ok`, `result` or `error`); `action` echoes `tell` and `hop`, which the mind's wake filter reads |
| `job.queued`, `job.done` | compute |
| `session.seen` | sessions body part: a coding-agent session that is new or changed status (body: `session` = a Session, `thing` = its Thing); on a node's first pass only live ones |
| `session.continue` | anyone (shell, CLI, a phone node over the wire): a request to continue a session (`session`, `engine` comma list, `text`, `node`, `native`); the node that has the session runs it, no model call |
| `session.handoff`, `session.continued` | the handoff: each engine tried (`from`, `engine`, `agent`, `hop`, `native`), then the result (`ok`, `session`, `text` or `error`, `limited`) |
| `import.done`, `connector.health` | connectors (`import.done {source, connector, count, changed, span, ms, streams}` when new records landed; `connector.health {connector, state, was, error}` on a state change). Records themselves are plain files, not events: [data.md §7](data.md) |
- The event log is append-only. Each node writes only its own log file, and the wire merges the logs.

## 2. Thing: one row of the index (the map of all files)

```json
{"hash":"b3:9f2c…","where":["backdesk:/media/2019/IMG_1.jpg"],"kind":"photo",
 "arrived":"2026-11-12T…","time":"2019-07-04T…","source":"iphone","made":true,
 "size":3145728,"people":[],"place":null,"topic":[],"links":[]}
```

- `hash` is the BLAKE3 hash of the file's content, so the same file always gets the same identity on every device.
- A quick scan (`entity-store scan --quick`) reads only headers and writes a placeholder `q:<blake3(node, path, size, mtime)>` instead. It marks the row as not yet hashed; the real `b3:` hash replaces it on a full scan or when the file is fetched or deduplicated.
- `arrived` is when the thing entered the user's life. Every thing has it.
- `time` is the thing's own time (EXIF, publish date) and is optional.
- `made` is true for things the user created and false for things they received.
- The index can be thrown away: rescanning the files rebuilds it.

## 3. Transcript line: one step of an agent

```json
{"time":"…","agent":"a7","parent":"mind","model":"claude","type":"text|tool_call|tool_result|spawn|done","content":…}
```

- `type` also takes `user` (2026-11-29): what the owner typed, in agent sessions read from other engines.
- Each agent writes exactly one file, `agents/<id>.jsonl`, and is the only writer of that file.
- `fork_at`, set in an agent's first line, means the agent continues from the line with that number in its parent's transcript.

### 3.1 Session: one coding-agent chat in an engine's own store (2026-11-29)

```json
{"id":"25e5faa2-…","engine":"claude","node":"book","path":"/Users/…/.claude/projects/…/25e5faa2-….jsonl",
 "cwd":"/work/app","title":"Fix the login bug","model":"claude-sonnet-4-6","started":"…","last":"…",
 "turns":3,"steps":41,"usage":{"input":10,"output":900,"cache_read":120000,"cache_write":8000,"reasoning":0},
 "open":false,"limit":"five_hour","limited_until":"…","origin":"human","parent":null,"first":"fix the login…","status":"limited"}
```

- `engine`: claude, codex, gemini, antigravity, cursor. `id` is the engine's own id (what `--resume` takes); `engine:id` is the key.
- `status` (running | waiting | done | limited) is worked out from the facts at read time: limited while `limited_until` is ahead (or a limit with no reset time in the last 5 h); running = mid-turn (`open`) and written in the last 10 min; headless runs (`origin` sdk / codex_exec) that ended are done; else waiting if active in the last 12 h, else done.
- Its steps read as TranscriptLines (`agent` = the key, `parent` = the parent session for a subagent thread). As a Thing: `hash` = `session:<engine>:<id>`, `kind` = `session`, `where` = `node:path`, `source` = engine, `topic` = [title].
- Read-only: entity never writes to an engine's store. The index of what was read is `<data>/sessions/index.json` (a cache).

## 4. Job: work to run on the best machine

```json
{"id":"j1","run":["cmd","args…"],"inputs":["b3:…"],"needs":{"gpu":false,"ram_gb":2,"near":"backdesk","kind":"batch","max_usd":null},"env":"b3:…","cache":true,
 "state":"queued|running|done|failed","node":null,"output":["b3:…"]}
```

- A job is fully described by its command, its input hashes and its `env` (a hash of the platform and toolchain). If the same command has already run on the same inputs in the same env, its cached output is reused. Set `cache: false` for jobs whose result depends on the outside world.

## 5. Scene: what the canvas shows

```json
{"caption":"Building the server now.","status":"1 agent working · 1 thing needs you",
 "things":[{"id":"server","label":"Server","sub":"runs 24/7 on backdesk","state":"idle|working|needs|done","kind":"node","icon":"server"},
           {"id":"ravi","label":"Ravi","state":"needs","kind":"person","body":"could you build me a server?"}],
 "edges":[["trigger","server"]],"choices":[{"id":"accept","label":"Accept","icon":"yes"}]}
```

- The mind sends meaning, and the canvas draws it. A whole update should be about 50 tokens.
- Things in a scene must be shown in their true form. A scene never contains a chat.
- An empty scene (`{}`) means a blank screen. `status` is present only while something is active.
- Optional fields: `sub`, `icon` and `body` on a thing, `icon` on a choice. Without an icon the canvas guesses from the words.
- `body` is the thing's own content (a message's text, a note's excerpt), shown on touch.
- `kind` decides the form the canvas draws (no extra fields needed): `node` (form from its `icon`: server box, calendar page, meeting screen, browser card…), `person`, `message`, `photo` (a `body` that is an image URL/path is shown in the frame), `note`, `doc`, `web`, `calendar` (date read from the words), `video`, `code`, `plan`, `variant`, `cloud`. Unknown kinds get a generic drawing. See `apps/shell/README.md`.
- `view` (2026-11-29): a picture the model draws itself. `body` is a small self-contained HTML page (inline style/script, SVG or canvas, about 2 KB), drawn in a sandboxed iframe with no network (see `apps/shell/README.md`). Optional `size: [w, h]` in CSS px (default about [360, 220], at most [640, 420]). The HTML is in the event log like any scene, so it replays.
- Thing icons: `calendar`, `server`, `video`, `link`, `message`, `ring` (the canvas also takes `clock`, `cloud`, `code`, `web`, `mail`, `file`). Choice icons: `yes`, `no`, `talk`, `next`.

### ScenePatch: a small change to the current Scene

Sent as a `scene.patch` event (and `{"patch":…}` to the shell). Only what changed; fields left out stay as they are.

```json
{"caption":"Five of seven nights fell short.","things":[{"id":"sleep","body":"<svg>…</svg>"}]}
```

- Each entry in `things` names a thing by `id` and carries any of `label`, `sub`, `state`, `kind`, `icon`, `body`, `size`.
- An unknown id is added if it has a `label` and a `kind`, and ignored otherwise.
- A mind that restarts replays the patches after the last `scene.set`. `Scene::apply` in proto is the one merge; the shell and `replay.mjs` do the same.

### Hand fields (2026-11-29): how the owner's hand left things

Presentational only, written by the shell's touch kernel in the frame a gesture happens ([interaction.md](interaction.md)); the mind may set them too. All optional and additive.

```json
{"focus":"ravi","things":[{"id":"ravi","open":true},{"id":"ridge","at":[0.2,0.7]},{"id":"bill","on":"ridge"},{"id":"notes","z":-3}]}
```

- On a thing (in a Scene and in a ThingPatch): `open` (its content is showing), `at` ([x, y] fractions of the screen), `z` (distance: 0 normal, + nearer, − farther, −3 = put away), `on` (id of the thing it is stacked on). On the Scene and in a ScenePatch: `focus` (the thing the eye is on).
- Cleared by `false`, `[]`, `0`, `""` and `"focus": ""`; cleared values are stored as absent, so every gesture's inverse is exact.
- A gesture's patch carries only these fields for things already on screen (`ScenePatch::hand_only`); it can never change what a thing is or pick a choice.
- Mind wins field by field: a new `scene.set` keeps the hand fields it leaves out (for things still there), and its own values win (`Scene::keep_hand`; `keepHand` in the shell).

### Depth: what lies behind the blank screen

Sent on its own, as a `depth.set` event (and `{"depth":…}` to the shell), not inside a Scene: it changes slowly and is not part of what the mind is saying now.

```json
{"today":[{"id":"p1","label":"Photo · this morning","state":"working","kind":"photo"}],
 "clusters":[{"id":"people","name":"People","count":1284,"kind":"person","size":100}],
 "span":[2007,2026]}
```

- `today`: up to 12 Scene things touched today (`working` = an agent is on it).
- `clusters`: up to 10 groups drawn as dot fields; `size` (optional) is the number of dots. The first `photo` cluster becomes the timeline strip.
- `span`: the first and last year of the user's life in the index (optional).

## Rules

- Data never goes in git. Commit only code, docs and test fixtures with fake data.
- Parts depend only on `proto`, never on each other's internals. The one exception is the core (kernel + mind + engines), which is a single unit, so mind uses kernel and engines directly.
- Bend (2026-11-29): the core also uses `entity-store` **as a library**, only for `depth::from_file` (read-only index → Depth), so live depth needs no second copy of the depth code. Store does not depend on the core.
- Bend (2026-11-29): the core also uses `entity-sessions` **as a library** (reading engines' session stores for `entity sessions` and the sessions body part). It depends only on proto. The other parts (wire, face) are children the core starts as processes and talks to in events, not linked in.
