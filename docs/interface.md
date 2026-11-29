# Interface

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). [?] = uncertain or unverified.

The mockups are local HTML files on the owner's Mac (`~/Documents/entity-metaphors/`), not in this repo. The real shell is `apps/shell`.

## 5. UI mockup evolution (all local HTML; never publish as artifacts)
| # | File | What it was | User reaction |
|---|---|---|---|
| map | `~/Documents/entity-map.html` | Interactive architecture diagram (first built by a haiku subagent as a claude.ai artifact, then copied local). Iterations: (a) core with loops + Inputs/Products/Outputs/Engines/Nodes + Tailscale band; (b) "Products" removed → Sense/Act/Think/Memory/Core; (c) one closed loop through WORLD, devices as filter buttons, wires as lines, core rings = time scales (FACE 0.2 s / MIND s / WORKERS h / SLEEP day). | (a) "don't like Products"; (b) "why are devices separate, why is Tailscale a thing"; (c) "closer". |
| 0 | `~/Documents/entity-ui-mockup.html` | Gantt/flame view: time × agent tree, striped running bars, loss chart placed by MIND, right deep panel Talk/Files/Terminal, one input bar. | **"this isn't physically intuitive at all"** |
| 1 | `entity-metaphors/1-gravity.html` | You at center; work orbits; closer = needs you; moons = sub-agents. | "all interesting" — cleanest, sparsest |
| 2 | `2-desk.html` | Desk/room: thing that needs you held in a hand, done on shelves. | most physically obvious; fake 3D |
| 3 | `3-map.html` | Living map (Google Earth-like zoom life → place → agent). | **"seems the most intuitive"** → but should be the *underlying* layer with canvas on top |
| 4 | `4-organism.html` | Body; pulses inward = needs you; breathing. | strongest signals; abstract blob |
| 5 | `5-surface.html` | Map as light field ground (merge pill for two "entropy pricing" chats, fork icon on messages) + floating canvas cards (browser, doc, note, slider, agent view), caption+waveform+loss curve. | "nice and very close… something is off… not as intuitive"; wanted blank default, everything not just agents, project as artifact, chats only debug, fork not explicit |
| 6 | `6-blank.html` | **Accepted direction.** Near-black with one breathing point; depth: today (photo, note, web page with agent light, face, project diagram, map) → all things as labelled clusters (people, physics, ML, places, web, photos 2007–2026) → whole life as slowly turning galaxy with "now". Demo: amber edge glow → sender face + dashed sketch (trigger→server→Zoom→link) with plan chip + cost bar → ✕ / 🎙 / ✓ (Decline/Talk/Accept) → variants (Backdesk · free · runs while your desk is on / Cloud · $5/mo · always on) → solid diagram with cyan agent light → Zoom node amber "Needs you / approve Zoom login" → reply light flies back "✓✓ sent" → project shrinks into a dot near the person → blank. Revision 2 added first-person captions word-by-word ("Ravi messaged you on WhatsApp." … "Done. I sent Ravi the link." "It keeps running 24/7. I've filed it next to Ravi."), depth captions ("Today. The things you touched." / "Everything you have, grouped by meaning." / "Your whole life, 2007 to now."), optional speech (off by default), labels, status line only while active. Controls: scroll/pinch/+/−, space step, top-right dot autoplay, v variants, d debug (event log + transcripts, the only place chats appear), Esc blank; extras: depth snaps, 40 s idle → blank, white pulse around a 24/7 loop. | **"I really really like this, but you can have some words man lol"** → after captions: **"very very good, even better than I imagined. We will upgrade it further."** |
| index | `entity-metaphors/index.html` | "One entity, four bodies" cards 1–6. | — |

Then the real shell (`apps/shell`) was built from 6-blank (play button and v/space shortcuts removed; dot shows connection).

Design ideas not yet in any mockup: position computed from meaning (embeddings); project shown as *its actual artifact* (running app, live sim, design file); browser/notes/docs/PDF surfaces as the shell; generated visuals and future diffusion rendering of the whole screen; phone live activities / it calls you.
