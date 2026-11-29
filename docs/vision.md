# Vision

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

## 0. One-paragraph summary

entity is a JARVIS-like personal operating system that is meant to *replace the user's computer*. It is one closed cybernetic loop — **SENSE → CORE → ACT → WORLD → SENSE**, with **MEMORY** and **THINK** attached to the core — hosted on one always-on Linux box ("backdesk", the home "datacenter"), with every other device (Mac, iPad, iPhones, Android minis, lamp, speakers…) acting as a node that senses, acts and lends compute. The core is a dumb, always-on daemon loop; the "mind" is one fresh model call (a headless subscription CLI run, `claude -p`) per meaningful event; workers are disposable agents with one append-only transcript file each. Memory is plain files plus a throwaway SQLite index (the "map"); lenses over the files are generated on demand. Devices are linked with iroh (replacing Tailscale + Syncthing). The interface is a blank screen that you "look into" by depth (today → everything → whole life), where things appear in their true form, agents are light moving on things, and the entity speaks in one short caption line plus optional voice. Written in Rust (Cargo workspace), Tauri v2 shell, Python face prototype. Public, MIT OR Apache-2.0.


## 1. Origin and vision

### 1.1 The trigger
The session began by studying an X thread (Steve Faulkner, `x.com/southpolesteve/status/2125676306591318299`): *"Increasingly frustrated with chat/threads as a medium for working with AI… I need something that focuses the chaos."* ~110 replies were read. Patterns found:
1. An **inbox of things that need you** instead of a chat log (Devin "Needs you 1/5" cards, Plannotator inbox: "Holding up work / Waiting on you / New since you looked").
2. **One chief-of-staff / mastermind agent** coordinating others.
3. **Graphs and canvases** (teej's dependency graph of threads; 2D canvas with nested regions).
4. **Physical/spatial separation** of contexts (several laptops; "object permanence cognitive overload").
5. **A live document/state instead of a transcript** ("a chat never reaches a final state").
6. Fringe: voice meta-agent, "delete the chat", harnesses are personal — build your own.
Open gaps nobody solved: a real *context switcher*, and *seeing behind the mastermind without being flooded*.

### 1.2 The user's own wishes (as stated, paraphrased faithfully)
- "Something visual. I hate clutter, visual noise, TEXT… I like charts, visuals, low cognitive load."
- It "comes down to something ontological." Likes **ASD-STE100** (Simplified Technical English: controlled vocabulary, one meaning per word) → applied as "a controlled vocabulary for events/reports".
- **Physical first principles.** "I lowkey don't like things not derived from physical first principles." Repeatedly rejected invented categories.
- JARVIS from Iron Man: synchronous, coherent, **one identity**, generates visuals/UI on the fly, conversational, has its own agentic processes, *engineeringly sound* (you can look into the actual specifics and live chats), and you can **swap models, providers, harnesses, chats, interfaces, databases** while staying coherent.
- Old "Tasks jarvis" notes (pasted): office work also doable through a live voice call; keep data local and stop depending on cloud accounts; "link data properly like a brain"; private local email; model-agnostic notes/chat with full context of all chats; a central (possibly uncensored) model spawning agents; a "super app" combining a photo library, an agent, documents, Obsidian-like notes, a smarter file explorer, a smarter resource manager, remote desktop built in; a first-principles agent architecture ("an agent as an individual economic utility": what tools, how it updates them, what tokens get sent, which model/provider).
- "This will be my computer and my life… there will be no more 'Computer' outside of it." Wants it to **holistically take over devices**, not live in a contained folder. "Full agentic control, not some Apple-like iOS toy software." "Unleash the fury onto the world." **Living devices**: always-on peripherals; turn spare Android mini phones into always-on cameras and agent interfaces; maybe leave the main phone behind.
- "I have this bet on custom software" → **everything modular**. "Meta-organism… cybernetic system." Works in physics → wants a custom physics workflow. Maybe **BCIs** later. "Ultimately it has to connect with some physical philosophical principle."
- Wanted to **replace Immich, Hermes ("hermex") and similar with own custom stuff** — avoid external dependencies.
- Future snippets: walking with headphones in a 24/7 call with the agent, which shows visuals on the phone; JARVIS-like explanation through diagrams, 3D animations or **diffusion imagery** ("the future is diffusion… the state of the screen updates with all the inputs"); an Android phone that logs life as it's lived and proactively brings things up.
- Notes: a large Apple Notes library of "grand theories" — some are ideas the agent should *try out or pick his brain on*, others are beliefs that should be context.
- Wants X browsing, bookmarks and YouTube watching saved as context.
- **"Permissionless"**: maximally agentic in the world, end-to-end tasks, coherent way of working.
- Pet peeve: the chat system. Wants any chat context usable with any harness; two chats on the same topic should merge into one view. "I don't know if chat is the way forward… maybe good for debug."
- Palmer Luckey point: software has become too Apple-like and dumbed down. **Lower cognitive load, but the purpose is to do astronomically more.** (Answer adopted: fighter-jet cockpit — calm surface, everything one step away.)
- "I notice a trend with my thinking where doing less is more. But obv not taking that too extreme." → rule adopted: **don't build a part until its absence hurts.**
- Wants the entity to **replace how they use the internet** (own browser or connect to theirs); taking a note is just talking to the system; "replace my computer".
- On the canvas: "should have my entire interface… pull up a browser (and *be* one… I can't tell the difference)… replace notes, docs, PDF apps… talk to me through visuals, interactive, text, audio… basically replace my OS."
- "This is going to be proper grade software replacing my computer."
- Mind-calls must run on **subscriptions** (Claude, Codex, Gemini), not pay-per-token API: "I can't really be doing API calls if I have subs." Will rarely consider direct API pricing.
- Wants the voice face to be a **local state-of-the-art** solution — possibly something the world can use too.
- Wants **maximum access** for the system ("I already use most of my agents [with] full perms").
- Open-source everything; move fast; be organized; components synced with git.

### 1.3 Design principles (distilled; also in memory `physically-grounded-low-text.md`)
1. **Physically grounded.** Every part maps to something that physically exists: devices, bytes on disk, sensors, actuators, wires, compute, time. Reject invented abstractions ("Products", "values file", "model of you", "topics/beliefs" taxonomies, Gantt charts, chat lists, device "roles").
2. **Less is more / few moving parts.** Don't build a part until its absence hurts.
3. **Visual, low text — but "you can have some words man."** After mockup 6 the user found a pure-visual UI hard to intuit; resolved as: *show the thing, and let the entity say in one short first-person line what's happening* (captions, optional voice, labels, status line only while active).
4. **Show the error, not the state** (dark cockpit / cybernetic controller): blank when all is fine; only change and "needs you" glow.
5. **Things, not chats.** What exists (files, notes, photos, people, places, web pages, projects) is shown in its true form; agents are *motion/light on things*, never objects. Chats are for debugging only.
6. **Modular and swappable**, one fixed contract (the event/shape format — the STE idea applied to the system).
7. **Own your data, local first**; personal data never in git.
8. **Max agency, no permission gates — but visible and reversible.** Outward-facing commitments (speaking as the user, taking on a job, spending, logging in) get a ✓.

### 1.4 Philosophical grounding used (kept as idea, not code)
- **Free Energy Principle (Friston) / Markov blankets / active inference.** Module = Markov blanket (touches the rest only via sense/act); blankets nest (cell → device → room → you → system); only *surprise* travels up (→ dark cockpit); precision: act alone where confident, route irreversible/outward actions through the user. The user found the full treatment "confusing" → kept only as background idea ("show only what's surprising, keep parts separate").
- **Stafford Beer's Viable System Model** maps ~1:1 (workers = operations, kernel = coordination, mind = control, sensing = intelligence, user + values = identity). **Variety engineering**: compress information going up, expand commands going down.
- **Kashmir Shaivism** (asked for by the user) → UI: *prakāśa* (one field of light, not boxes), *spanda* (activity as pulse, not progress bars), *ābhāsa* (agents/chats are brightenings within one field), *unmeṣa/nimeṣa* (things rise into view when they matter, dissolve when done — no archive lists), *tattvas* (zoom from subtle to gross), *pratyabhijñā* (recognition: the map is you, built from your own actions).
- **Figure/ground** (gestalt): ground = calm spatial memory; figure = the entity communicating, which dissolves back.
- Physics of compute: "Computing is energy turning data into data at a place. Move the work to the data, unless another place is much stronger."
