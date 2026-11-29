/* touch.js: a physical interaction kernel. No dependencies, no model, no network.

   The model decides WHAT is on screen (a Scene). This file decides, in plain code and in the same
   frame, what the owner's hand does to it. Every gesture maps to ONE deterministic, reversible
   transform, written as a ScenePatch that touches only "hand" fields:

     thing.open  bool        its own content is showing (peek)
     thing.at    [x, y]      where it was put, as fractions of the screen (0..1); [] = back to its own spot
     thing.z     number      how near it is: 0 normal, + nearer (bigger, sharper), - farther; -3 = put away
     thing.on    id          the thing it is stacked on; "" = not stacked
     scene.focus id          the thing the eye is on; the rest recede; "" = no focus

   A hand patch can never change what a thing is (label, kind, state, body) and never picks a choice,
   so a gesture alone can never send, reply, spend or approve: those still need the ✓.

   The grammar and why each gesture means what it means: docs/interaction.md.
   Works as a plain <script> (window.TouchKernel) and in node (vm or globalThis). */
(function (root) {
  'use strict';

  const FAR = -3, ZMIN = -3, ZMAX = 2;
  const HAND = ['open', 'at', 'z', 'on'];

  /* ---------------- the grammar: gesture → transform (see docs/interaction.md) */
  const GRAMMAR = [
    { gesture: 'tap', transform: 'peek', does: 'open ↔ closed', rule: 'touching a thing shows what it holds (affordance, rule 10)', wakes: true },
    { gesture: 'hold', transform: 'focus', does: 'focus ↔ none; the rest recede', rule: 'what you attend to comes near, the rest goes soft (rules 5, 6, 8)', wakes: true },
    { gesture: 'drag', transform: 'place', does: 'at = where you let go', rule: 'a thing you put down stays there (rule 2)', wakes: false },
    { gesture: 'throw', transform: 'place', does: 'at = where friction stops it', rule: 'thrown things slide and slow (rule 10)', wakes: false },
    { gesture: 'flick-away', transform: 'put away', does: 'z = -3, at = the edge it went to', rule: 'hidden means far, never deleted (rule 1)', wakes: true },
    { gesture: 'stack', transform: 'stack', does: 'on = the thing it was dropped on', rule: 'drop one on another; a pile is one chunk (rules 9, 10)', wakes: true },
    { gesture: 'pull-apart', transform: 'unstack', does: 'on = "" (and at), for one or the whole pile', rule: 'a pile comes apart into its things (rule 9)', wakes: false },
    { gesture: 'spread', transform: 'near', does: 'z + 1', rule: 'bigger and sharper is nearer (rule 6)', wakes: false },
    { gesture: 'pinch', transform: 'far', does: 'z - 1', rule: 'smaller and softer is farther (rule 6)', wakes: false },
    { gesture: 'push-in / pull-back', transform: 'camera', does: 'depth today ↔ everything ↔ life (not a patch)', rule: 'depth is travel, not a new screen (rule 2)', wakes: false },
    { gesture: 'undo', transform: 'inverse', does: 'the last transform, reversed', rule: 'everything is logged and reversible (principle 8)', wakes: false },
  ];
  const WAKES = Object.fromEntries(GRAMMAR.map(g => [g.gesture, g.wakes]));

  /* ---------------- pure scene helpers (mirror proto::Scene::apply) */
  const clamp = (v, a, b) => v < a ? a : v > b ? b : v;
  const round3 = v => Math.round(v * 1000) / 1000;
  const thingOf = (s, id) => (s.things || []).find(t => t && String(t.id) === String(id)) || null;
  const has = (o, k) => o != null && Object.prototype.hasOwnProperty.call(o, k);

  // the "cleared" value of each hand field: storing it is the same as not having the field
  const CLEAR = { open: false, at: [], z: 0, on: '' };
  const isClear = (k, v) => v == null || (k === 'at' ? !Array.isArray(v) || v.length !== 2 : v === CLEAR[k]);
  const sameV = (a, b) => JSON.stringify(a) === JSON.stringify(b);

  function setHand(t, k, v) { if (isClear(k, v)) delete t[k]; else t[k] = k === 'at' ? [round3(+v[0]), round3(+v[1])] : v; }

  /** Merge a patch into a scene, returning a new scene. Same rules as `Scene::apply` in crates/proto. */
  function applyPatch(scene, p) {
    const s = { ...scene, things: (scene.things || []).map(t => ({ ...t })) };
    if (!p || typeof p !== 'object') return s;
    if (p.caption != null) s.caption = p.caption;
    for (const tp of Array.isArray(p.things) ? p.things : []) {
      if (!tp || tp.id == null) continue;
      let t = thingOf(s, tp.id);
      if (!t) { if (tp.label != null && tp.kind) { t = { id: String(tp.id), label: tp.label, kind: tp.kind, state: 'idle' }; s.things.push(t); } else continue; }
      for (const k of Object.keys(tp)) { if (k === 'id') continue; if (HAND.includes(k)) setHand(t, k, tp[k]); else t[k] = tp[k]; }
    }
    if (has(p, 'focus')) { if (p.focus && thingOf(s, p.focus)) s.focus = String(p.focus); else delete s.focus; }
    return s;
  }

  /** A patch is a hand patch if it only touches hand fields of things already in the scene. */
  function isHandPatch(scene, p) {
    if (!p || typeof p !== 'object') return false;
    for (const k of Object.keys(p)) if (k !== 'things' && k !== 'focus') return false;
    if (has(p, 'focus') && p.focus && !thingOf(scene, p.focus)) return false;
    for (const tp of p.things || []) {
      if (!tp || !thingOf(scene, tp.id)) return false;
      for (const k of Object.keys(tp)) if (k !== 'id' && !HAND.includes(k)) return false;
    }
    return true;
  }

  /** The patch that undoes `p` on `scene` (only the hand fields `p` touches). */
  function inverseOf(scene, p) {
    const inv = {};
    if (has(p, 'focus')) inv.focus = scene.focus || '';
    const things = [];
    for (const tp of p.things || []) {
      const t = thingOf(scene, tp.id) || {}, back = { id: String(tp.id) };
      for (const k of HAND) if (has(tp, k)) back[k] = has(t, k) ? t[k] : CLEAR[k];
      things.push(back);
    }
    if (things.length) inv.things = things;
    return inv;
  }

  /** Mind wins, field by field: a new scene from the mind keeps the hand fields it leaves out
      (for things that are still there), and its own values win where it sets them. */
  function keepHand(prev, next) {
    const s = { ...next, things: (next.things || []).map(t => ({ ...t })) };
    for (const t of s.things) {
      const old = thingOf(prev || {}, t && t.id);
      for (const k of HAND) { if (!has(t, k) && old && has(old, k)) t[k] = old[k]; if (has(t, k)) setHand(t, k, t[k]); }
    }
    if (!has(next, 'focus') && prev && prev.focus && thingOf(s, prev.focus)) s.focus = prev.focus;
    if (has(s, 'focus') && !(s.focus && thingOf(s, s.focus))) delete s.focus;
    return s;
  }

  // the things stacked (directly or not) on `id`, bottom first
  function pileOf(scene, id) {
    const out = [], seen = new Set([String(id)]);
    let grew = true;
    while (grew) { grew = false; for (const t of scene.things || []) if (t.on && seen.has(String(t.on)) && !seen.has(String(t.id))) { seen.add(String(t.id)); out.push(t); grew = true; } }
    return out;
  }
  const baseOf = (scene, id) => { let t = thingOf(scene, id), n = 0; while (t && t.on && n++ < 64) { const b = thingOf(scene, t.on); if (!b) break; t = b; } return t; };

  /** One gesture → { patch, inverse, wake } or null when it means nothing here.
      g: { gesture, id, x?, y? (fractions 0..1), on? (stack target), n? (pinch steps) } */
  function transform(scene, g) {
    if (!g || !g.gesture) return null;
    const t = g.id != null ? thingOf(scene, g.id) : null;
    if (!t) return null;
    const id = String(t.id), z = typeof t.z === 'number' ? t.z : 0;
    const at = (has(g, 'x') && has(g, 'y')) ? [clamp(+g.x, -0.1, 1.1), clamp(+g.y, -0.1, 1.1)] : null;
    let patch = null;
    switch (g.gesture) {
      case 'tap': patch = { things: [{ id, open: !t.open }] }; break;
      case 'hold': patch = { focus: scene.focus === id ? '' : id }; break;
      case 'drag': case 'throw':
        if (!at) return null;
        patch = { things: [{ id, at, ...(t.on ? { on: '' } : {}) }] }; break;
      case 'flick-away':
        patch = { things: [{ id, z: FAR, open: false, ...(at ? { at } : {}), ...(t.on ? { on: '' } : {}) }] };
        if (scene.focus === id) patch.focus = '';
        break;
      case 'stack': {
        const b = g.on != null ? thingOf(scene, g.on) : null;
        if (!b || String(b.id) === id) return null;
        const base = baseOf(scene, b.id);
        if (!base || String(base.id) === id || pileOf(scene, id).some(x => String(x.id) === String(b.id))) return null; // no loops
        patch = { things: [{ id, on: String(b.id), at: [], open: false }] }; break;
      }
      case 'pull-apart': {
        // on a stacked thing: take it off (to where it was let go). On a pile's base: fan the whole pile out.
        if (t.on) { patch = { things: [{ id, on: '', ...(at ? { at } : {}) }] }; break; }
        const pile = pileOf(scene, id);
        if (!pile.length) return null;
        const c = at || [0.5, 0.5], n = pile.length;
        patch = { things: pile.map((p, i) => ({ id: String(p.id), on: '', at: [c[0] + (i - (n - 1) / 2) * 0.13 + 0.07, c[1] + 0.02] })) };
        break;
      }
      case 'spread': case 'pinch': {
        const step = (g.gesture === 'spread' ? 1 : -1) * Math.max(1, Math.round(Math.abs(g.n || 1)));
        const nz = clamp(z + step, ZMIN, ZMAX);
        if (nz === z) return null;
        patch = { things: [{ id, z: nz }] }; break;
      }
      default: return null;
    }
    const inverse = inverseOf(scene, patch);
    return { patch, inverse, wake: !!WAKES[g.gesture] };
  }

  /* ---------------- the recognizer: pointer samples → gestures (pure; px and ms in, events out) */
  function recognizer(o = {}) {
    const opt = { W: 1280, H: 800, slop: 8, holdMs: 450, throwV: 0.9, flickV: 2.6, tau: 280, edge: 24, pinchIdle: 220, ...o };
    let p = null, pin = null;
    const vel = d => {
      const s = d.samples, last = s[s.length - 1];
      let i = s.length - 1; while (i > 0 && last.t - s[i - 1].t <= 80) i--;
      const a = s[i], dt = Math.max(1, last.t - a.t);
      return i === s.length - 1 ? [0, 0] : [(last.x - a.x) / dt, (last.y - a.y) / dt];
    };
    return {
      opt,
      get active() { return !!p; },
      /** down({x, y, t, id, stacked}) — id: the thing under the pointer (null = ground); stacked: it sits on another */
      down(e) { p = { ...e, samples: [{ x: e.x, y: e.y, t: e.t }], moved: false, held: false }; return null; },
      move(e) {
        if (!p) return null;
        p.samples.push({ x: e.x, y: e.y, t: e.t }); if (p.samples.length > 32) p.samples.shift();
        if (!p.moved && Math.hypot(e.x - p.x, e.y - p.y) > opt.slop) p.moved = true;
        if (p.moved && p.id != null && !p.held) return { type: 'drag-move', id: p.id, x: e.x, y: e.y };
        return null;
      },
      /** call every frame: a still press becomes a hold; a quiet pinch commits */
      tick(t) {
        if (p && !p.moved && !p.held && p.id != null && t - p.t >= opt.holdMs) { p.held = true; return { gesture: 'hold', id: p.id }; }
        if (pin && t - pin.t >= opt.pinchIdle) { const g = pin; pin = null; const n = Math.round(g.dz); return n ? { gesture: n > 0 ? (g.pile ? 'pull-apart' : 'spread') : 'pinch', id: g.id, n: Math.abs(n), x: g.x, y: g.y } : { gesture: 'cancel', id: g.id }; }
        return null;
      },
      /** up({x, y, t, over}) — over: the thing under the pointer other than the dragged one */
      up(e) {
        if (!p) return null;
        const d = p; p = null;
        if (d.id == null) return null;
        if (d.held) return null;
        if (!d.moved) return { gesture: 'tap', id: d.id };
        d.samples.push({ x: e.x, y: e.y, t: e.t });
        const [vx, vy] = vel(d);
        const sp = Math.hypot(vx, vy), lx = e.x + vx * opt.tau, ly = e.y + vy * opt.tau;
        const off = lx < -opt.edge || lx > opt.W + opt.edge || ly < -opt.edge || ly > opt.H + opt.edge;
        if (e.over != null && e.over !== d.id && sp < opt.throwV) return { gesture: 'stack', id: d.id, on: e.over };
        if (sp >= opt.flickV || (sp >= opt.throwV && off)) {
          // put away toward the edge it was thrown at
          const k = Math.max(Math.abs(vx) / (opt.W / 2), Math.abs(vy) / (opt.H / 2)) || 1;
          return { gesture: 'flick-away', id: d.id, x: clamp(opt.W / 2 + vx / k, 8, opt.W - 8), y: clamp(opt.H / 2 + vy / k, 8, opt.H - 8), v: sp };
        }
        const gesture = d.stacked ? 'pull-apart' : sp >= opt.throwV ? 'throw' : 'drag';
        // a thrown thing stops inside the screen (it slid, it did not leave); a dragged one stays where it was let go
        const m = gesture === 'throw' ? Math.min(opt.W, opt.H) * 0.08 : 8;
        return { gesture, id: d.id, x: clamp(lx, m, opt.W - m), y: clamp(ly, m, opt.H - m), v: sp };
      },
      cancel() { p = null; },
      /** pinch({id, dz, t, pile, x, y}) — trackpad pinch (ctrl+wheel) over a thing; dz > 0 = spread */
      pinch(e) {
        if (!pin || pin.id !== e.id) pin = { id: e.id, dz: 0, pile: !!e.pile, x: e.x, y: e.y };
        pin.dz = clamp(pin.dz + e.dz, -6, 6); pin.t = e.t;
        return { type: 'pinch-move', id: e.id, dz: pin.dz };
      },
    };
  }

  /* ---------------- the kernel: transforms applied locally, logged, sent, undoable */
  function kernel(io) {
    // io: { scene() → current Scene, apply(patch, gesture), send(msg), log(text), W(), H() }
    const undo = [];
    const LIMIT = 100;
    function commit(g) {
      const s = io.scene();
      const r = transform(s, g);
      if (!r) return null;
      if (!isHandPatch(s, r.patch)) throw new Error('not a hand patch: ' + JSON.stringify(r.patch)); // can never happen; keeps the promise checkable
      io.apply(r.patch, g.gesture);
      undo.push({ gesture: g.gesture, id: String(g.id), patch: r.patch, inverse: r.inverse });
      if (undo.length > LIMIT) undo.shift();
      io.send({ touch: { thing: String(g.id), gesture: g.gesture, patch: r.patch, quiet: !r.wake } });
      io.log && io.log(`[hand]  ${g.gesture} ${g.id} → ${JSON.stringify(r.patch)}`);
      return r;
    }
    return {
      GRAMMAR, steps: undo,
      /** a recognized gesture (px coordinates) → its transform, applied now */
      gesture(e) {
        if (!e || !e.gesture || e.gesture === 'cancel') return null;
        const g = { ...e };
        if (has(e, 'x') && has(e, 'y')) { g.x = e.x / io.W(); g.y = e.y / io.H(); }
        return commit(g);
      },
      undo() {
        const u = undo.pop();
        if (!u) return null;
        const s = io.scene();
        const patch = { ...u.inverse, things: (u.inverse.things || []).filter(t => thingOf(s, t.id)) };
        if (!patch.things.length) delete patch.things;
        if (has(patch, 'focus') && patch.focus && !thingOf(s, patch.focus)) patch.focus = '';
        io.apply(patch, 'undo');
        io.send({ touch: { thing: u.id, gesture: 'undo', patch, quiet: true } });
        io.log && io.log(`[hand]  undo ${u.gesture} ${u.id} → ${JSON.stringify(patch)}`);
        return { undid: u.gesture, patch };
      },
      /** a new scene arrived from the mind: forget undo steps for things that are gone */
      scene(s) { for (let i = undo.length - 1; i >= 0; i--) if (!thingOf(s, undo[i].id)) undo.splice(i, 1); },
    };
  }

  /* ---------------- views: what a model-written view may hand over (postMessage from its sandbox) */
  // A view's inside is its own (its hover, its buttons). Its frame edge is always a grip for every gesture.
  // A view can hand gestures on its inside to the kernel by posting {entity:{affords:["tap","drag",…]}}.
  const VIEW_GESTURES = ['tap', 'hold', 'drag', 'throw', 'flick-away', 'stack', 'spread', 'pinch'];
  function affords(thing, gesture, inside) {
    if (!inside || !thing || thing.kind !== 'view') return true;
    const a = Array.isArray(thing.affords) ? thing.affords : [];
    return a.includes(gesture) && VIEW_GESTURES.includes(gesture);
  }

  const api = { GRAMMAR, HAND, FAR, applyPatch, isHandPatch, inverseOf, keepHand, transform, recognizer, kernel, affords, pileOf };
  root.TouchKernel = api;
})(typeof window !== 'undefined' ? window : globalThis);
