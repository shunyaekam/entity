# Compute: the fleet as one computer

> Computing is energy turning data into data at a place.
> **Move the work to the data**, unless another place is much stronger.
> Results are named by what made them, so nothing is computed twice.

```
            ┌──────────── advert (caps + state + holds?) every few s ────────────┐
            ▼                                                                     │
 Job ──► cache? ──hit──► done (0 ms, any node's result)                           │
  │        │miss                                                                  │
  │        ▼                                                                      │
  │     place(job, adverts)  ── v1 rules │ v2 cost in seconds                      │
  │        ▼                                                                      │
  │     push missing inputs by hash ──► node runs in temp dir ──► outputs = blobs ─┘
  │                                          │ node dies?
  └──────────── re-place, re-run (jobs are pure) ◄─┘
```

## 1. The fleet

| Node | Strength | Holds data | Always on | Role |
|---|---|---|---|---|
| backdesk (Linux, 4c, 13 GB) | low | **all** | yes | home of batch, agent sessions, cache of record |
| MacBook (Apple Silicon) | **highest** (CPU, Metal, ANE) | working set | while open | interactive work; heavy work when idle and plugged in |
| 3× Android mini | low each, NPU | their camera roll | yes, on chargers | always-on edge pool: small models, OCR, embeddings |
| iPhone 15 Pro, iPad | high burst, ANE | their photos | **no** (iOS stops background work) | work on their own data, while foreground or charging overnight |
| cloud GPU | huge, costs $ | nothing | appears on demand | big models and training; leased, auto-stopped |

## 2. Four kinds of work

| Kind | Where | Moves? | Example |
|---|---|---|---|
| real-time | at the sensor | never | wake word, camera motion |
| interactive | the device you're touching | never | the shell's UI, quick edit |
| agent session | anywhere cheap, near you | **checkpoint + resume**, not live migration | `claude -p` coding session |
| batch | at the data, or a GPU | re-run anywhere | index photos, transcode, embed, build |

Only batch jobs and agent sessions go through placement. Real-time and interactive work is pinned to its device.

## 3. What we take from each system

| System | Idea | In entity | Source |
|---|---|---|---|
| **Plan 9** `cpu` | A remote process sees the caller's namespace (the terminal is mounted at `/mnt/term`), with only the arch-specific `/bin` swapped. "Speeding up the processor in the current name space." | A job sees the same `in/ out/` tree on every node, and only the binaries are per-arch (`caps.arch`). Later: `entity cpu` = a shell on backdesk with the Mac's dir mounted lazily from blobs. | [cpu(1)](https://9p.io/magic/man2html/1/cpu), [names paper](https://9p.io/sys/doc/names.html) |
| **Bazel REAPI** | Action = digest(Command + input-root Merkle tree + platform). ActionCache maps action → result; CAS stores blobs; `FindMissingBlobs` means only missing bytes are uploaded. | `Job::key()` = action digest; the result cache = ActionCache; blobs = CAS; `Transport::missing` = FindMissingBlobs. | [remote_execution.proto](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto) |
| **Nix** | Content-addressed outputs: a rebuild that makes identical bytes lets everything downstream stay cached ("early cutoff"). | Outputs are named by content, so a downstream job keyed on them stays a cache hit. Tools get referenced by hash too (see §9). | [CA derivations](https://nix.dev/manual/nix/2.28/store/derivation/outputs/content-address) |
| **Unison** | Code is named by the hash of its syntax tree. A receiver fetches missing definitions on demand, so there is no deploy step. | v2: `run[0]` may be a blob hash (a script or a static binary), shipped lazily like any input, with no install. | [The big idea](https://www.unison-lang.org/docs/the-big-idea/) |
| **Erlang/OTP** | Pids are location-transparent; a lost node gives `noconnection`/`nodedown`; supervisors restart children within a budget (default 1 restart per 5 s) and escalate when it runs out. | A job's owner monitors the node running it, re-places on loss, and gives up after N tries, posting a `job.failed` event. A phone dropping off the network is normal. | [supervisors](https://www.erlang.org/doc/system/sup_princ.html), [distributed](https://www.erlang.org/doc/system/distributed.html) |
| **Ray** | Locality: prefer the node holding the most argument bytes. Pack work up to 50% load, then spread. Lost objects are rebuilt by re-running their lineage. Owner death is unrecoverable. | The rule "holds most input bytes" and the re-run-on-loss policy come from here. Never let a phone be the only holder of a result: outputs are copied to backdesk. | [scheduling](https://docs.ray.io/en/latest/ray-core/scheduling/index.html), [fault tolerance](https://docs.ray.io/en/latest/ray-core/fault_tolerance/objects.html), [NSDI'21](https://www.usenix.org/conference/nsdi21/presentation/cheng) |
| **exo** | Splits an LLM across Apple devices, layers in proportion to memory (ring partitioning). Now topology-aware tensor parallel (3.2× on 4 devices) with RDMA over Thunderbolt 5. No iOS/Android; Linux is CPU-only. | One LLM spanning several devices is a Mac (+ another Mac) or cloud job. Phones run small whole models, never shards. | [exo](https://github.com/exo-explore/exo), [v0.0.15 README](https://github.com/exo-explore/exo/blob/v0.0.15-alpha/README.md) |
| **SkyPilot** | The optimizer picks the cheapest cloud, region and spot instance. Managed jobs relaunch after preemption; resuming needs your own checkpoints. Autostop. | A cloud GPU is a node with `usd_per_hr` and a lease. Checkpoints go into blobs, so a preemption loses only the work since the last checkpoint. | [managed jobs](https://docs.skypilot.ai/en/latest/examples/managed-jobs.html) |
| **Modal** | Per-second billing, scale to zero (H100 ≈ $3.95/h). Memory snapshots cut cold start 3–10×. | Priced by the second inside the scorer. Bursts that are short and frequent → Modal; long ones → SkyPilot spot. | [pricing](https://modal.com/pricing), [snapshots](https://modal.com/docs/guide/memory-snapshot) |
| **BOINC** | Clients **pull** work when they run low, stating their platform. Results are replicated and checked by quorum. | Idle nodes pull (§5). Our own devices skip quorum, but an occasional "compute twice, compare hashes" catches flaky hardware. | [concepts](https://github.com/BOINC/boinc/wiki/BasicConcepts), [replication](https://github.com/BOINC/boinc/wiki/JobReplication) |
| **Work stealing** | An idle worker steals from a random busy one. Expected time is T₁/P + O(T∞), with less traffic than pushing work out. | Fan-out jobs (e.g. 10 000 photos) are split into chunks, and idle nodes steal chunks. | Blumofe & Leiserson, JACM 1999 |
| **Apple Handoff** | The activity carries ≤ 3 KB of `userInfo`; larger state goes over a continuation stream. | Hand off a **hash**, not data: "session a7 @ checkpoint b3:…". The receiver pulls the bytes. | [Adopting Handoff](https://developer.apple.com/library/archive/documentation/UserExperience/Conceptual/Handoff/AdoptingHandoff/AdoptingHandoff.html) |
| **iroh-blobs** | BLAKE3 verified streaming over QUIC; fetch by hash and byte range from one or many providers; HashSeq for collections. | The transport for all inputs and outputs. Any peer can serve, since every byte is verified. A HashSeq is the input-root tree. | [docs.rs](https://docs.rs/iroh-blobs/latest/iroh_blobs/) |

## 4. The advert

Each node sends this about every 5 s, or sooner when something changes (it goes on battery, the user touches it). `caps` change rarely; `state` is live.

```json
{"id":"mac",
 "caps":{"arch":"aarch64-macos","cores":12,"ram_gb":24,"gpu":"metal","npu":"ane",
         "speed":2.1,"avail":"awake","usd_per_hr":0},
 "state":{"idle_pct":80,"ram_free_gb":9,"on_ac":true,"battery_pct":91,
          "user_active":true,"heat":0.1},
 "holds":["b3:26af…"], "time":"2026-11-27T20:00:00Z"}
```

- `holds` answers "which of *these* hashes do you hold?" for one job, not the node's whole store. At fleet scale this becomes a Bloom filter in the advert.
- `speed` comes from a 1-second benchmark run on first boot; backdesk = 1.0.
- `avail`: `always` (server, plugged-in Android), `awake` (laptop), `foreground` (iOS), or `rented` (cloud).
- `user_active` = any keyboard/mouse/touch input in the last 2 minutes (macOS: `HIDIdleTime`).

## 5. Placement

**Hard filters**, applied first: needs a GPU and has none → out; free RAM too small → out; on battery below 20% → out.

**v1 rules** (`place::Rules`, in the prototype). The first match wins:

| # | Rule | Why |
|---|---|---|
| 1 | `needs.near` is eligible → run there | the caller knows where the data or sensor is |
| 2 | node holding the most input bytes (ties → more free cores) | moving data is the main cost |
| 3 | else: not being touched > on AC > most free `cores × idle × speed` | don't steal the device you're using |

**v2 score** (`place::Scorer`, in the prototype). Lowest cost wins, all terms in seconds:

```
cost = missing_bytes / link_bps                     move the data
     + work_s / (cores · idle · speed)              run it
     + run · (1 − battery) · 2  + run · heat         energy, heat, battery
     + (30 s + run)  if user_active                 you're using it
     + $ · s_per_usd                                cloud money (default $1 = 6 min)
     + 5 s if not `near`
```

`work_s` is learned from earlier runs of the same `run[0]` (stored in the cache record), defaulting to 10 core-seconds. Test: a 5 GB input on backdesk stays on backdesk; a 1 KB input with 10 minutes of work goes to the Mac.

**Pull, not just push.** A node whose `idle_pct` stays above 70% for 30 s asks the queue owner for work it can do (BOINC). For fan-out jobs, idle nodes steal chunks. Placement then only decides what is offered first.

## 6. Bytes: inputs, outputs, cache

```
in/0 in/1 …  ◄── blobs fetched by hash (iroh-blobs), hard-linked, read-only by convention
out/…        ──► every file becomes a blob;  stdout, stderr too
cache/<key>.json = {key, node, exit, ms, outputs:[["stdout","b3:…"],["out/x.gz","b3:…"]]}
```

- **Key** = `Job::key()` = BLAKE3(run, inputs, env). `env` is the env of the node that runs the job: BLAKE3(os, arch, and for every tool the command calls, its resolved path + first line of `--version`, or the binary's hash). Tools inside `sh -c '…'` count too. Each node caches tool versions in `<home>/env.json` by path, size and mtime. So a Mac result is reused only for a job placed in the same env, never for a Linux one.
- `cache: false` jobs never read or write any cache, local or remote.
- **Cache records are tiny**, so they are gossiped as `job.done` events. Every node learns every result, and the output blobs stay where they are until someone asks for them.
- Only successful runs (exit 0) are cached. A miss checks the local cache, then the chosen node's cache (shown in test step 5), then runs.
- Outputs are fetched **lazily**. The prototype fetches eagerly because outputs are small. A result is also copied to backdesk, so a phone is never its only holder.
- Garbage collection: a blob is kept while some cache record or `Thing` points at it. Least-recently-used cache records past a size budget are dropped. Recomputing is always possible.

## 7. Sandbox = reproducibility, not security

Jobs get full access to the machine, as the user wants. Only the things that silently change results are pinned:

| Pinned | How |
|---|---|
| working dir | fresh temp dir; inputs at `in/N`, `$IN0…`; outputs at `out/` |
| env | cleared, except `PATH HOME USER`; `LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=0` |
| tools | in the key through `env` (§6): `gzip` on macOS and on Linux give different bytes, so they are different jobs |
| impure jobs | mark `do_not_cache` (REAPI has the same flag), e.g. anything reading the network or the clock |

## 8. Moving things when the world changes

**Agent session, Mac → backdesk when the lid closes**

```
every turn end:   transcript line (already on the wire, one writer)  +  workdir tree hash  ──► backdesk (blobs)
lid closing:      kIOMessageSystemWillSleep ─► finish the current tool call or abort it ─► final delta (KBs)
                  event agent.moved {agent:a7, to:backdesk, at_line:212, dir:b3:…, engine_session:b3:…}
backdesk:         materialise dir from b3:… ─► `claude -p --resume` with the engine's session file ─► becomes sole writer
lid opens:        same in reverse, if the Mac is now the better place (cost compare, hysteresis 60 s)
```

The checkpoint is continuous, so closing the lid costs only the last delta. Nothing is live-migrated: an agent session is a transcript plus a directory, and both are hashes.

**Node vanishes mid-job.** The owner's link to the node drops (an SSH error today, an iroh connection loss later) → mark the node down → re-place on the next best node → re-run. This is safe because jobs are pure. The budget is 3 tries, then a `job.failed` event. Shown in the unit test `node_dies_mid_job_then_cache_hit`, and in practice: when backdesk could not be reached, placement fell back to the Mac.

**Phones**

| Device | When it may compute | What it is good for |
|---|---|---|
| Android minis | always: on chargers, a foreground service or WorkManager with `RequiresCharging` + `DeviceIdle`; workers stop when a constraint breaks and get retried | NPU through LiteRT (NNAPI is deprecated since Android 15): OCR, embeddings, Whisper-small, YOLO on their own camera |
| iPhone / iPad | foreground; `BGProcessingTask` (minutes, can require power); iOS 26 `BGContinuedProcessingTask` (user-started, shows progress). Background GPU only on M3+ iPads, never on iPhone | ANE through Core ML on the photos **it** just took. The work goes to the data, and only the result (vectors, tags) leaves |

Sources: [WorkManager](https://developer.android.com/develop/background-work/background-tasks/persistent/getting-started/define-work), [NNAPI migration](https://developer.android.com/ndk/guides/neuralnetworks/migration-guide), [BGContinuedProcessingTask](https://developer.apple.com/documentation/backgroundtasks/bgcontinuedprocessingtask), [GPU entitlement thread](https://developer.apple.com/forums/thread/797538).

**Cloud burst + cost**

```
lease  = {node:"gpu-1", provider:"modal|skypilot", usd_per_hr, started, autostop_idle:300s}
ledger = events  cost.spent {node, job, usd, seconds}      (append-only, like everything)
budget = {per_job: $2, per_day: $10}   over budget ─► Scene choice "Rent an H100 for ~$1.40?"
```

A rented node joins with an advert whose `avail` is `rented` and whose `usd_per_hr` is non-zero, so the scorer prices it. It leaves when its lease ends. Checkpoints go into blobs, so a spot preemption only re-runs the work since the last checkpoint.

## 9. Proto changes wanted

Items 1–3 are now in proto and used. Still wanted:

- `Job.output` should carry names (item 4).
- The advert (`node::Node`: id, caps, state, holds, env) and `run::Outcome` (the cache record) as proto shapes, so other parts can read `job.done` events and adverts without depending on compute. The wire's own `caps` reply ({node, os, cpus, ram, gpu}) should become the same `caps` shape.

Done:

1. **The key needs the platform.** In the test, `gzip -6 -n` made 3 189 904 bytes on the Mac and 3 203 402 on backdesk, under the same `Job::key()`. Add an optional `Job.env: Option<Hash>` (a hash of the toolchain, or of the arch plus tool versions) to the key, as REAPI does with `platform`. The alternative is to reference tools by hash (`run[0] = "b3:…"`, the Unison/Nix style).
2. `Job.cache: bool` (default true) for impure jobs.
3. `Needs.kind: realtime|interactive|session|batch` and `Needs.max_usd`.
4. `Job.output` should carry names, e.g. `[["out/x.gz","b3:…"]]`. A bare hash list loses which output is which.

## 10. Prototype (`crates/compute`)

| Module | What |
|---|---|
| `node` | `Node {caps, state, holds, env}` + `probe()` (macOS and Linux: load, RAM, battery, HID idle) |
| `env` | the env hash: os, arch, tool paths + versions, cached per node |
| `place` | `pin` (realtime → the `near` node with the sensor, interactive → `near` or the asking device); `Placer` trait; `Rules` (v1), `Scorer` (v2) |
| `blob` | local CAS dir; streaming BLAKE3; verified `put` |
| `run` | `Runner` (temp dir, pinned env, outputs → blobs) + `Cache` keyed by `Job::key()` |
| `transport` | `Transport` trait; `Local`; `Ssh` (fallback: drives the same binary remotely: `advert/missing/put/cat/exec`); `Fleet::submit` = local cache → live adverts → pin → place → env → caches → push → run → fetch → retry |
| `wire` | `Wire` transport over crates/wire (iroh) + the RPC methods `compute.caps`, `compute.missing`, `compute.cache_get`, `compute.run` |

Over the wire the caller always dials: it pushes missing inputs into the runner's blob store (iroh-blobs push, accepted from paired peers only) and fetches outputs from it. The runner never dials back, so a short-lived CLI behind the macOS firewall works. Every byte is BLAKE3-verified in flight and again on entering the compute blob dir. The wire identity lives in `<home>/wire`, so one process per home: `serve` on the runner, and the CLI on the caller.

```sh
# on each node: pair once, then serve
entity-compute --home H pair          # prints a ticket;  other node: entity-compute --home H accept <ticket>
entity-compute --home H serve
# <home>/nodes.json: wire by default when the peer is paired; "via":"ssh" forces the fallback
[{"id":"backdesk"}]
[{"id":"backdesk","via":"ssh","ssh":"user01@backdesk"}]
entity-compute run --needs near=backdesk,kind=batch [--no-cache] --in big.txt -- sh -c 'gzip -9 -n -c in/0 > out/x.gz'
```

**Wire test** (16 MB generated number list, `sort | gzip -6`, Mac ↔ backdesk over slow Wi-Fi, debug builds):

| Step | Placed | What happened | Time |
|---|---|---|---|
| 1. near=backdesk | backdesk | 15.6 MB pushed (3.3 s), run 1.1 s, 4.6 MB fetched (13.4 s) | 18.5 s |
| 2. same again | backdesk | **cache hit** in backdesk's env, after live adverts | 0.47 s |
| 3. near=mac | mac | **ran**: Mac env differs, Linux result not reused (gzip bytes differ too) | 1.5 s |
| 4. same again | — | local cache hit, no wire started | 0 ms |
| 5–6. near=backdesk, cache=false, twice | backdesk | ran both times, nothing cached | 1.5 s each |

A CLI call also spends ~1–2 s starting and closing its iroh endpoint.

**Earlier SSH test** (63 MB generated number list, Mac ↔ backdesk; before `env` was in the key):

| Step | Placed | Why | Time |
|---|---|---|---|
| 1. gzip -9, near=mac | mac | asked near mac | 3.9 s run |
| 2. same job, near=backdesk | — | cache hit, because the key ignored the env (fixed since) | 0 ms |
| 3. gzip -6, near=backdesk | backdesk | asked near backdesk; 63 MB pushed | 1.4 s run, 35 s total (SSH push) |
| 4. same again | — | **cache hit** (computed on backdesk) | 0 ms |
| 5. Mac cache deleted | backdesk | backdesk's own cache answered | 178 ms |
| 6. sha256, no `near` | backdesk | holds the 63 MB input | 0.7 s |

