# Vision

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

## 0. One-paragraph summary

entity is a JARVIS-like personal operating system that is meant to *replace the user's computer*. It is one closed cybernetic loop — **SENSE → CORE → ACT → WORLD → SENSE**, with **MEMORY** and **THINK** attached to the core — hosted on one always-on Linux box ("backdesk", the home "datacenter"), with every other device (Mac, iPad, iPhones, Android minis, lamp, speakers…) acting as a node that senses, acts and lends compute. The core is a dumb, always-on daemon loop; the "mind" is one fresh model call (a headless subscription CLI run, `claude -p`) per meaningful event; workers are disposable agents with one append-only transcript file each. Memory is plain files plus a throwaway SQLite index (the "map"); lenses over the files are generated on demand. Devices are linked with iroh (replacing Tailscale + Syncthing). The interface is **a JARVIS-style tool you work through, not a calm screen you look at** (direction since 2026-11-29, mockup 8 under evaluation): the real work sits in the middle at full fidelity (the ad playing, the shop running, the paper page), you point at it and speak, agents are hands changing that object, results come back side by side to compare, numbers are instruments on the object, and one phrase fans out to many parallel jobs. The earlier calm "blank screen + one caption" direction (mockups 6/7) was rejected; see §1.3. Written in Rust (Cargo workspace), Tauri v2 shell, Python face prototype. Public, MIT OR Apache-2.0.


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
- Old "Tasks jarvis" notes (pasted): office work also doable through a live voice call; keep data local and stop depending on cloud accounts; "link data properly like a brain"; private local email; model-agnostic notes/chat with full context of all chats; uncensored models, "how to integrate uncensored models (crucial)", and "the central model should be uncensored, spawning agents"; a "super app" combining a photo library, an agent, documents, Obsidian-like notes, a smarter file explorer, a smarter resource manager, remote desktop built in; a first-principles agent architecture ("an agent as an individual economic utility": what tools, how it updates them, what tokens get sent, which model/provider).
- "This will be my computer and my life… there will be no more 'Computer' outside of it." Wants it to **holistically take over devices**, not live in a contained folder. "Full agentic control, not some Apple-like iOS toy software." "Unleash the fury onto the world." **Living devices**: always-on peripherals; turn spare Android mini phones into always-on cameras and agent interfaces; maybe leave the main phone behind.
- "I have this bet on custom software" → **everything modular**. "Meta-organism… cybernetic system." Works in physics → wants a custom physics workflow. Maybe **BCIs** later. "Ultimately it has to connect with some physical philosophical principle."
- Wanted to **replace Immich, Hermes ("hermex") and similar with own custom stuff** — avoid external dependencies.
- Future snippets: walking with headphones in a 24/7 call with the agent, which shows visuals on the phone; JARVIS-like explanation through diagrams, 3D animations or **diffusion imagery** ("the future is diffusion… the state of the screen updates with all the inputs"); an Android phone that logs life as it's lived and proactively brings things up.
- Notes: a large Apple Notes library of "grand theories" — some are ideas the agent should *try out or pick his brain on*, others are beliefs that should be context.
- Wants X browsing, bookmarks and YouTube watching saved as context.
- **"Permissionless"**: maximally agentic in the world, end-to-end tasks, coherent way of working.
- Today's pain (2026-11-26): "starting a ton of different chats/projects on different coding agents and shuffling through them using the vscode cramped UI"; "I do deep bouts of work with the claude chats/codex chats" → entity must carry that daily work first.
- Ideas are bigger than the words they can find; the agent often misinterprets → it must be "maximally aligned with whats in my head".
- "I want the entity everywhere, maximum recording." "Language should be the lowest level we can get to be incredibly fast and efficient and lean."
- Core: "Subagents can spawn subagents. It should use a specific model for a specific purpose to save tokens… chats should be interoperable." You can go in and see the actual chats individually.
- Pet peeve: the chat system. Wants any chat context usable with any harness; two chats on the same topic should merge into one view. "I don't know if chat is the way forward… maybe good for debug."
- Palmer Luckey point: software has become too Apple-like and dumbed down. **Lower cognitive load, but the purpose is to "do astronomically more than ever imaginable."** (The assistant's 11-26 answer, "fighter-jet cockpit: calm surface, everything one step away", drifted toward *calm* and away from *more*; it led to the blank-screen mockups and was dropped on 2026-11-29.)
- "I notice a trend with my thinking where doing less is more. But obv not taking that too extreme." → rule adopted: **don't build a part until its absence hurts.**
- Wants the entity to **replace how they use the internet** (own browser or connect to theirs); taking a note is just talking to the system; "replace my computer".
- On the canvas: "should have my entire interface… pull up a browser (and *be* one… I can't tell the difference)… replace notes, docs, PDF apps… talk to me through visuals, interactive, text, audio… basically replace my OS."
- "This is going to be proper grade software replacing my computer."
- Mind-calls must run on **subscriptions** (Claude, Codex, Gemini), not pay-per-token API: "I can't really be doing API calls if I have subs." Will rarely consider direct API pricing.
- Wants the voice face to be a **local state-of-the-art** solution — possibly something the world can use too.
- Wants **maximum access** for the system ("I already use most of my agents [with] full perms").
- Open-source everything; move fast; be organized; components synced with git.

**2026-11-29 (the direction-setting turns):**
- 00:35 the "monkey mind" test: "what would be the innate way a monkeys mind would think and interface with things visually spatially audibly"; structures must be representative of what they are.
- 01:20 generative UI: "We might just make the entire app this 'generative' experience rather than hardcoding. This allows for anyone to principally make their own neurally specific interfaces in real time… Maximum probability. This is where it is heading."
- 06:29 "small local model is nicer" · 06:37 "make something the entire community can benefit from. also dont sabotage me" (= build the real, frontier thing, not a safe watered-down one).
- 08:06 "I want us to push the frontier, even if it means having us train a small model."
- 08:09, on mockup 7: "Is this what the jarvis interface would look like? go back to the drawing board… Notice how tony start [stark] actually uses jarvis UI its enhancing his capability. high throughput low text software that he uses as a tool to enhance." → **the interface pivot** (§1.3).

### 1.3 Design principles (distilled; also in memory `physically-grounded-low-text.md`)
Kept from the start:
1. **Physically grounded.** Every part maps to something that physically exists: devices, bytes on disk, sensors, actuators, wires, compute, time. Reject invented abstractions ("Products", "values file", "model of you", "topics/beliefs" taxonomies, Gantt charts, chat lists, device "roles").
2. **Less is more / few moving parts.** Don't build a part until its absence hurts.
3. **Low text, visual.** Words only where they earn it ("you can have some words man"): a spoken/typed command shown once, tiny tags on objects. No chat log on the main surface; chats are for debugging only.
4. **Modular and swappable**, one fixed contract (the event/shape format — the STE idea applied to the system).
5. **Own your data, local first**; personal data never in git.
6. **Maximum access, no permission gates — but logged and reversible.** Outward-facing commitments (speaking as the user, spending, publishing, merging, logging in) get a ✓.

The interface (since 2026-11-29: "high throughput low text software that he uses as a tool to enhance"; tested in mockup 8, [interface.md](interface.md)):
7. **The work is the interface.** The real artifact at full fidelity in the middle, never an icon, card or summary.
8. **Point + speak.** Deictic commands ("this — three tighter hooks") on the thing you point at.
9. **Agents are hands on the object.** You watch the object change, not a log.
10. **Compare, don't read.** Results come back as side-by-side variants; choose by grabbing one.
11. **Instruments on the object.** Gauges attached to the thing, neutral when normal, coloured only by deviation.
12. **Throughput.** One phrase → many parallel jobs across several benches at once.
13. **Simulate, then ✓.** "What if" draws the predicted outcome first; outward actions need a physical ✓.

**Superseded (2026-11-29):** "show the error, not the state — blank when all is fine" and "one short first-person caption" (mockups 6/7). They came from the dark-cockpit reading of "lower cognitive load", which lost the owner's other half: *do astronomically more*.

### 1.4 Philosophical grounding used (kept as idea, not code)
- **Free Energy Principle (Friston) / Markov blankets / active inference.** Module = Markov blanket (touches the rest only via sense/act); blankets nest (cell → device → room → you → system); only *surprise* travels up (→ dark cockpit); precision: act alone where confident, route irreversible/outward actions through the user. The user found the full treatment "confusing" → kept only as background idea ("show only what's surprising, keep parts separate").
- **Stafford Beer's Viable System Model** maps ~1:1 (workers = operations, kernel = coordination, mind = control, sensing = intelligence, user + values = identity). **Variety engineering**: compress information going up, expand commands going down.
- **Kashmir Shaivism** (asked for by the user) → UI: *prakāśa* (one field of light, not boxes), *spanda* (activity as pulse, not progress bars), *ābhāsa* (agents/chats are brightenings within one field), *unmeṣa/nimeṣa* (things rise into view when they matter, dissolve when done — no archive lists), *tattvas* (zoom from subtle to gross), *pratyabhijñā* (recognition: the map is you, built from your own actions).
- **Figure/ground** (gestalt): ground = calm spatial memory; figure = the entity communicating, which dissolves back.
- Physics of compute: "Computing is energy turning data into data at a place. Move the work to the data, unless another place is much stronger."
