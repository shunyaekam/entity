# Interaction: the hand

Part of the entity docs. Start at [../CLAUDE.md](../CLAUDE.md). Code: [`apps/shell/src/touch.js`](../apps/shell/src/touch.js) (one file, no dependencies). Tests: `node --test apps/shell/test/*.test.mjs`.

## The split

Generative UI puts a model in charge of **what** is on screen. That costs seconds: every `claude -p` call has a ~2 s floor and a real mind round takes 2–12 s ([research/generative-ui.md](research/generative-ui.md) §6). A hand cannot wait that long. When you touch a cup, it moves now; nobody thinks first.

So entity splits the screen in two:

| | decides | how fast | how |
|---|---|---|---|
| **the mind** | *what* is shown: which things, their kind, state, words, choices | seconds | a model writes a Scene or a patch |
| **the hand** | *how* the owner handles what is shown: open it, look at it, move it, stack it, put it away | the same frame (< 16 ms) | plain code, one fixed grammar, no model |

There is **no model on the interaction path** (decided 2026-11-29, see [decisions.md](decisions.md)). A small local model was measured first (best: Qwen3.5-0.8B on the M4 Pro, 210 ms median for a patch) and rejected: 13 frames is not "the same frame", it is non-deterministic in what it decides, and nothing about moving a thing needs understanding. Understanding is the mind's job, and it still gets every gesture as an event.

## The grammar

Each gesture means **one** transform. Each transform is a small ScenePatch that touches only **hand fields**, is applied locally in the frame it happens, is pushed on an undo stack, is logged as a `you.touched` event, and goes to the mind.

| Gesture | Input | Transform | Hand patch | Why (physical rule, [research/primate-interface.md](research/primate-interface.md)) | Wakes the mind |
|---|---|---|---|---|---|
| **tap** | press + release, still, < 450 ms | peek | `open` ↔ closed | touching a thing shows what it holds (affordance, rule 10) | yes |
| **hold** | press, still, ≥ 450 ms | focus | scene `focus` ↔ none; the rest recede | what you attend to comes near, the rest goes soft (rules 5, 6, 8) | yes |
| **drag** | press on a thing, move, slow release | place | `at` = where it was let go | a thing you put down stays there (rule 2) | no |
| **throw** | release faster than 0.9 px/ms | place | `at` = where friction stops it (release point + v·τ, τ = 280 ms) | thrown things slide and slow down (rule 10) | no |
| **flick-away** | release faster than 2.6 px/ms, or a throw that would leave the screen | put away | `z` = −3 (far, faint), `at` = the edge it went to, `open` closed, focus dropped | hidden means far, never deleted (rule 1); throwing away = "not now" (rule 10) | yes |
| **stack** | drag a thing and let go slowly over another | stack | `on` = that thing | drop one on another; a pile is one chunk (rules 9, 10) | yes |
| **pull-apart** | drag a stacked thing off; or spread (pinch out) on a pile's base | unstack | `on` = "" (+ `at`), for one thing or the whole pile fanned out | a pile comes apart into its things (rule 9) | no |
| **spread** | pinch out over a thing (trackpad: ctrl + wheel) | near | `z` + 1 (max 2) | bigger and sharper is nearer (rule 6) | no |
| **pinch** | pinch in over a thing | far | `z` − 1 (min −3) | smaller and fainter is farther (rule 6) | no |
| **push-in / pull-back** | scroll, drag or pinch on the empty ground | camera | none: depth today ↔ everything ↔ life is the camera, not the scene | depth is travel, not a new screen (rule 2) | no |
| **undo** | ⌘Z | inverse | the exact inverse of the last transform | everything is logged and reversible (principle 8) | no (logged) |

"Wakes the mind" means the `you.touched` event costs a model call. Quiet gestures (arranging, distance, undo) are logged and shown but carry `"quiet": true`, so moving five things around does not start five 3-second thinks. The ones that wake carry intent the mind may care about: you read it (tap), you are looking at it (hold), you don't want it now (flick-away), these belong together (stack).

### Hand fields

```json
{"focus": "ravi",
 "things": [{"id": "ravi", "open": true},
            {"id": "ridge", "at": [0.2, 0.7]},
            {"id": "bill", "on": "ridge"},
            {"id": "notes", "z": -3}]}
```

| Field | On | Meaning | Cleared by |
|---|---|---|---|
| `open` | thing | its own content is showing (a message's words, a note's excerpt; a view grows a little) | `false` |
| `at` | thing | where it was put, `[x, y]` as fractions of the screen (0..1), so it means the same on every screen size | `[]` (back to its own spot) |
| `z` | thing | distance: 0 normal, + nearer (bigger), − farther (smaller, fainter); −3 = put away | `0` |
| `on` | thing | the id of the thing it is stacked on | `""` |
| `focus` | scene | the thing the eye is on; everything else recedes | `""` |

Cleared values are stored as absent, so "closed", "back in its spot", "normal distance" and "not stacked" look exactly like "never touched". That makes every inverse exact: `apply(apply(s, p), inverse(s, p)) == s` (tested for every gesture, in JS and in Rust).

These five fields are the whole vocabulary. They map to physical facts a body already knows (is it open, where is it, how near is it, what is it resting on, what am I looking at), not to app concepts.

## Guarantees

1. **Same frame.** A gesture is recognized in the input event (or, for hold and pinch, in the next animation-frame tick), transformed and merged before the next frame is drawn. Measured in headless Chrome with real CDP mouse/wheel/key input: input → drawn **6.5 ms median, 11.5 ms p90, 14 ms max**, every gesture in the first frame; a drag follows the pointer at 7 ms (88 moves). Numbers: [`apps/shell/docs/touch-timing.json`](../apps/shell/docs/touch-timing.json).
2. **Deterministic.** The same gesture on the same scene always gives the same patch (pure functions; tested).
3. **Reversible.** Every transform carries its inverse; ⌘Z walks back up to 100 steps. Undo steps for things the mind removed are dropped.
4. **Logged.** Every transform and undo is a `you.touched` event in the append-only log, with the patch. A restarted mind replays them after the last scene.
5. **No outward act.** A hand patch can only contain the five hand fields of things already on screen. It cannot change a label, a state or a body, cannot add a thing, and cannot pick a choice. So no gesture alone can send, reply, spend, log in or approve; those still go through a choice (the ✓). The shell checks this before applying (`isHandPatch`) and the core checks it again (`ScenePatch::hand_only`) before the mind's scene takes it.
6. **Mind wins, field by field.** A new Scene from the mind keeps the hand fields it leaves out (for things still there) and its own values win where it sets them. So the place you put a thing survives the mind's next scene, and the mind can still close, move or unfocus anything on purpose (`open: false`, `at: []`, `"focus": ""`).

## Things the model drew itself (`view`)

A view (model-written HTML in a sandbox) is a thing like any other: it has a place, a distance, can be opened, stacked and thrown. Two rules keep its inside its own:

- **The frame is a grip.** An 8 px edge around every view takes every gesture, with no help from the view.
- **The inside is the view's** (its hover, its clicks), unless the view hands gestures over:
  ```js
  parent.postMessage({entity: {affords: ["tap", "hold", "drag"]}}, "*")
  ```
  The shell wraps every view with a tiny script that forwards pointer events to it; they are used only for the gestures the view handed over, and never for anything outside the grammar (a view cannot hand over "send").

Everything else is generic: the transforms read nothing but the thing's id and hand fields, and the renderer applies the hand after each form's own layout (a person, a flow node, a message bubble, a view), so a new kind gets every gesture for free.

## Motion

The renderer (`apps/shell/src/app.js`, `handPose`) turns hand fields into motion with the existing rules: nothing pops (positions ease like a body with weight, rate 7/s; 30/s while in the hand), a thrown thing slides out on an exponential whose start speed is the release speed (rate 1/τ), distance is drawn as size `2^(0.42·z)` and haze (alpha `1 + 0.28·z` below 0), and focus adds +0.75 to the focused thing and −0.55 to the rest. Canvas blur was tried and dropped: it stalls software rendering, and blur alone is a weak depth cue (rule 6 note); views still blur, on the GPU.

## Using it elsewhere

`touch.js` knows nothing about entity's renderer. To adopt it:

1. Keep your screen as data: a list of things with ids (any shape; the kernel only reads `id` and the five hand fields).
2. Feed pointer samples to `TouchKernel.recognizer({W, H})`: `down({x, y, t, id, stacked})`, `move(...)`, `up({..., over})`, `pinch({id, dz, t})`, and `tick(now)` once per frame. It returns gestures.
3. Give gestures to `TouchKernel.kernel({scene, apply, send, log, W, H})`: it computes the transform, applies it through your `apply(patch)`, pushes the inverse, and calls `send` with `{touch: {thing, gesture, patch, quiet}}` for whoever does the slow thinking.
4. Draw the hand fields: `at` → position, `z` → size and haze, `on` → rest on the base, `open` → show contents, `focus` → near + others recede.
5. When your model sends a new screen, merge it with `keepHand(prev, next)`.

The pure parts (`transform`, `applyPatch`, `inverseOf`, `keepHand`, `isHandPatch`) need no DOM and run in node.

## Not done yet

- Two-finger touch pinch on touchscreens (only trackpad pinch, which browsers deliver as ctrl + wheel). Phones and the iPad need `pointer` pairs.
- Throwing a thing *onto* another (stack by momentum) and the bounce/thud on drop.
- A "where did it go" cue for things put away (they sit faint at the edge; spread or ⌘Z brings them back).
- Spatial sound for gestures (rule 11).
