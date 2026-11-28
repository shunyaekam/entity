# Contracts

Every part talks to the others through these five shapes. Nothing else is shared.
The Rust types live in `crates/proto`. Lines are JSON, one object per line (JSONL).

## 1. Event: something happened

```json
{"id":"01JD…","time":"2026-11-27T19:50:00Z","node":"mac","source":"senses.telegram",
 "kind":"message.in","body":{…},"parent":null}
```

- `id`: a ULID, so ids sort by time.
- `node`: the device where it happened.
- `kind`: written `noun.verb`, e.g. `message.in`, `file.new`, `agent.spawned`, `agent.output`, `job.done`, `you.said`, `you.chose`.
- The event log is append-only. Each node writes only its own log file, and the wire merges the logs.

## 2. Thing: one row of the index (the map of all files)

```json
{"hash":"b3:9f2c…","where":["backdesk:/media/2019/IMG_1.jpg"],"kind":"photo",
 "arrived":"2026-11-12T…","time":"2019-07-04T…","source":"iphone","made":true,
 "size":3145728,"people":[],"place":null,"topic":[],"links":[]}
```

- `hash` is the BLAKE3 hash of the file's content, so the same file always gets the same identity on every device.
- `arrived` is when the thing entered the user's life. Every thing has it.
- `time` is the thing's own time (EXIF, publish date) and is optional.
- `made` is true for things the user created and false for things they received.
- The index can be thrown away: rescanning the files rebuilds it.

## 3. Transcript line: one step of an agent

```json
{"time":"…","agent":"a7","parent":"mind","model":"claude","type":"text|tool_call|tool_result|spawn|done","content":…}
```

- Each agent writes exactly one file, `agents/<id>.jsonl`, and is the only writer of that file.
- `fork_at`, set in an agent's first line, means the agent continues from the line with that number in its parent's transcript.

## 4. Job: work to run on the best machine

```json
{"id":"j1","run":["cmd","args…"],"inputs":["b3:…"],"needs":{"gpu":false,"ram_gb":2,"near":"backdesk"},
 "state":"queued|running|done|failed","node":null,"output":["b3:…"]}
```

- A job is fully described by its command and its input hashes. If the same command has already run on the same inputs, its cached output is reused.

## 5. Scene: what the canvas shows

```json
{"caption":"Building the server now.","status":"1 agent working · 1 thing needs you",
 "things":[{"id":"server","label":"Server","sub":"runs 24/7 on backdesk","state":"idle|working|needs|done","kind":"node"}],
 "edges":[["trigger","server"]],"choices":[{"id":"accept","label":"Accept"}]}
```

- The mind sends meaning, and the canvas draws it. A whole update should be about 50 tokens.
- Things in a scene must be shown in their true form. A scene never contains a chat.

## Rules

- Data never goes in git. Commit only code, docs and test fixtures with fake data.
- Parts depend only on `proto`, never on each other's internals.
