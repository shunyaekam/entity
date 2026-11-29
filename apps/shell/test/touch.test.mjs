// node --test apps/shell/test   (no dependencies)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const ctx = {};
vm.runInNewContext(readFileSync(new URL('../src/touch.js', import.meta.url), 'utf8'), ctx);
const K = ctx.TouchKernel;
const plain = v => JSON.parse(JSON.stringify(v)); // values from the vm context compare by shape

const SCENE = {
  caption: 'Two new things.',
  things: [
    { id: 'ravi', label: 'Ravi', kind: 'person', state: 'needs', body: 'could you build me a server?' },
    { id: 'bill', label: 'Power bill', kind: 'mail', state: 'idle', body: 'due Dec 12' },
    { id: 'ridge', label: 'Ridge photo', kind: 'photo', state: 'idle' },
    { id: 'sleep', label: 'Sleep', kind: 'view', state: 'idle', body: '<svg></svg>' },
  ],
  choices: [{ id: 'accept', label: 'Accept' }],
};
const GESTURES = [
  { gesture: 'tap', id: 'ravi' }, { gesture: 'hold', id: 'bill' }, { gesture: 'drag', id: 'ridge', x: 0.2, y: 0.7 },
  { gesture: 'throw', id: 'sleep', x: 0.9, y: 0.4 }, { gesture: 'flick-away', id: 'bill', x: 0.99, y: 0.5 },
  { gesture: 'stack', id: 'ridge', on: 'bill' }, { gesture: 'spread', id: 'sleep' }, { gesture: 'pinch', id: 'ravi', n: 2 },
];

test('every gesture is a hand patch, and its inverse restores the scene exactly', () => {
  for (const g of GESTURES) {
    const r = K.transform(SCENE, g);
    assert.ok(r, g.gesture);
    assert.ok(K.isHandPatch(SCENE, r.patch), g.gesture + ' touches only hand fields');
    const after = K.applyPatch(SCENE, r.patch);
    assert.notDeepEqual(plain(after), plain(SCENE), g.gesture + ' changes something');
    assert.deepEqual(plain(K.applyPatch(after, r.inverse)), plain(SCENE), g.gesture + ' undoes');
    // nothing a gesture does can pick a choice or change what a thing is
    for (const t of after.things) { const o = SCENE.things.find(x => x.id === t.id); for (const k of ['label', 'kind', 'state', 'body']) assert.equal(t[k], o[k]); }
    assert.deepEqual(plain(after.choices), plain(SCENE.choices));
  }
});

test('deterministic: the same gesture on the same scene gives the same patch', () => {
  for (const g of GESTURES) assert.deepEqual(plain(K.transform(SCENE, g)), plain(K.transform(SCENE, g)));
});

test('tap toggles open, hold toggles focus', () => {
  let s = K.applyPatch(SCENE, K.transform(SCENE, { gesture: 'tap', id: 'ravi' }).patch);
  assert.equal(s.things[0].open, true);
  s = K.applyPatch(s, K.transform(s, { gesture: 'tap', id: 'ravi' }).patch);
  assert.equal('open' in s.things[0], false, 'closed = the field is gone');
  s = K.applyPatch(s, K.transform(s, { gesture: 'hold', id: 'bill' }).patch);
  assert.equal(s.focus, 'bill');
  s = K.applyPatch(s, K.transform(s, { gesture: 'hold', id: 'bill' }).patch);
  assert.equal('focus' in s, false);
});

test('flick-away puts a thing far away, never deletes it, and drops the focus on it', () => {
  const s0 = K.applyPatch(SCENE, { focus: 'bill' });
  const r = K.transform(s0, { gesture: 'flick-away', id: 'bill', x: 1, y: 0.5 });
  const s = K.applyPatch(s0, r.patch);
  assert.equal(s.things.length, SCENE.things.length);
  assert.equal(s.things[1].z, K.FAR);
  assert.equal('focus' in s, false);
  assert.equal(r.wake, true, 'the mind hears about it (it may read it as "not now")');
  assert.deepEqual(plain(K.applyPatch(s, r.inverse)), plain(s0));
});

test('stack, then pull the pile apart; no loops', () => {
  let s = K.applyPatch(SCENE, K.transform(SCENE, { gesture: 'stack', id: 'ridge', on: 'bill' }).patch);
  s = K.applyPatch(s, K.transform(s, { gesture: 'stack', id: 'sleep', on: 'ridge' }).patch);
  assert.equal(s.things[2].on, 'bill');
  assert.equal(s.things[3].on, 'ridge');
  assert.equal(K.transform(s, { gesture: 'stack', id: 'bill', on: 'sleep' }), null, 'a base cannot sit on its own pile');
  assert.equal(K.transform(s, { gesture: 'stack', id: 'bill', on: 'bill' }), null);
  const r = K.transform(s, { gesture: 'pull-apart', id: 'bill', x: 0.5, y: 0.5 });
  const fanned = K.applyPatch(s, r.patch);
  assert.ok(fanned.things.every(t => !t.on), 'the whole pile comes apart');
  assert.equal(r.patch.things.length, 2);
  assert.deepEqual(plain(K.applyPatch(fanned, r.inverse)), plain(s));
  // dragging the top thing off a pile is a pull-apart too
  const one = K.transform(s, { gesture: 'pull-apart', id: 'sleep', x: 0.1, y: 0.1 });
  assert.deepEqual(plain(one.patch), { things: [{ id: 'sleep', on: '', at: [0.1, 0.1] }] });
});

test('near and far are bounded', () => {
  let s = SCENE;
  for (let i = 0; i < 5; i++) { const r = K.transform(s, { gesture: 'spread', id: 'ridge' }); if (r) s = K.applyPatch(s, r.patch); }
  assert.equal(s.things[2].z, 2);
  assert.equal(K.transform(s, { gesture: 'spread', id: 'ridge' }), null);
});

test('unknown things and gestures do nothing', () => {
  assert.equal(K.transform(SCENE, { gesture: 'tap', id: 'ghost' }), null);
  assert.equal(K.transform(SCENE, { gesture: 'reply', id: 'ravi' }), null);
  assert.equal(K.isHandPatch(SCENE, { things: [{ id: 'ravi', state: 'done' }] }), false);
  assert.equal(K.isHandPatch(SCENE, { caption: 'hi' }), false);
  assert.equal(K.isHandPatch(SCENE, { focus: 'ghost' }), false);
});

test('mind wins field by field: what it leaves out is kept, what it sets wins', () => {
  const local = K.applyPatch(SCENE, { focus: 'ravi', things: [{ id: 'ravi', open: true, at: [0.3, 0.3] }, { id: 'bill', z: -1 }] });
  const fromMind = { caption: 'Building it.', things: [{ id: 'ravi', label: 'Ravi', kind: 'person', state: 'idle', open: false }, { id: 'bill', label: 'Power bill', kind: 'mail' }] };
  const s = K.keepHand(local, fromMind);
  assert.equal('open' in s.things[0], false, 'the mind closed it');
  assert.deepEqual(plain(s.things[0].at), [0.3, 0.3], 'the place the owner gave it stays');
  assert.equal(s.things[1].z, -1);
  assert.equal(s.focus, 'ravi');
  assert.equal(K.keepHand(local, { things: [{ id: 'new', label: 'N', kind: 'note' }] }).focus, undefined, 'focus on a thing that left is dropped');
  assert.equal(K.keepHand(local, { ...fromMind, focus: '' }).focus, undefined, 'the mind can clear the focus');
});

test('recognizer: tap, hold, drag, throw, flick-away, stack, pull-apart, pinch', () => {
  const R = K.recognizer({ W: 1000, H: 800 });
  const press = (id, x, y, t, extra = {}) => R.down({ x, y, t, id, ...extra });
  // tap
  press('a', 100, 100, 0); assert.deepEqual(plain(R.up({ x: 101, y: 100, t: 120 })), { gesture: 'tap', id: 'a' });
  // hold fires from tick, then the release is silent
  press('a', 100, 100, 0); assert.equal(R.tick(200), null); assert.deepEqual(plain(R.tick(460)), { gesture: 'hold', id: 'a' }); assert.equal(R.up({ x: 100, y: 100, t: 900 }), null);
  // slow drag
  press('a', 100, 100, 0);
  for (let i = 1; i <= 20; i++) { const m = R.move({ x: 100 + i * 10, y: 100, t: i * 40 }); assert.equal(m.type, 'drag-move'); }
  R.move({ x: 300, y: 100, t: 1000 });
  let g = R.up({ x: 300, y: 100, t: 1100 }); assert.equal(g.gesture, 'drag'); assert.equal(g.x, 300);
  // throw: fast, lands on screen further along (friction)
  press('a', 100, 400, 0); for (let i = 1; i <= 5; i++) R.move({ x: 100 + i * 20, y: 400, t: i * 16 });
  g = R.up({ x: 200, y: 400, t: 80 }); assert.equal(g.gesture, 'throw'); assert.ok(g.x > 300 && g.x < 1000, 'slides on: ' + g.x);
  // flick-away: very fast toward the right edge
  press('a', 500, 400, 0); for (let i = 1; i <= 4; i++) R.move({ x: 500 + i * 60, y: 400, t: i * 16 });
  g = R.up({ x: 740, y: 400, t: 64 }); assert.equal(g.gesture, 'flick-away'); assert.ok(g.x > 900);
  // stack: slow release over another thing
  press('a', 100, 100, 0); R.move({ x: 200, y: 100, t: 300 }); R.move({ x: 210, y: 100, t: 500 });
  assert.deepEqual(plain(R.up({ x: 210, y: 100, t: 700, over: 'b' })), { gesture: 'stack', id: 'a', on: 'b' });
  // pull-apart: dragging a stacked thing off
  press('c', 100, 100, 0, { stacked: true }); R.move({ x: 160, y: 100, t: 300 });
  assert.equal(R.up({ x: 160, y: 100, t: 600 }).gesture, 'pull-apart');
  // ground presses are not the kernel's (depth stays the camera's)
  press(null, 10, 10, 0); assert.equal(R.up({ x: 10, y: 10, t: 50 }), null);
  // pinch: wheel steps accumulate, commit when quiet
  R.pinch({ id: 'a', dz: 0.6, t: 0 }); R.pinch({ id: 'a', dz: 0.6, t: 30 });
  assert.equal(R.tick(100), null); assert.deepEqual(plain(R.tick(300)), { gesture: 'spread', id: 'a', n: 1 });
});

test('kernel: applies, sends, logs and undoes; quiet gestures do not wake the mind', () => {
  let scene = SCENE; const sent = [], logs = [];
  const k = K.kernel({ scene: () => scene, apply: p => { scene = K.applyPatch(scene, p); }, send: m => sent.push(m), log: l => logs.push(l), W: () => 1000, H: () => 800 });
  k.gesture({ gesture: 'tap', id: 'ravi' });
  k.gesture({ gesture: 'drag', id: 'ridge', x: 500, y: 400 });
  assert.equal(scene.things[0].open, true);
  assert.deepEqual(plain(scene.things[2].at), [0.5, 0.5]);
  assert.equal(sent[0].touch.quiet, false); assert.equal(sent[1].touch.quiet, true);
  assert.equal(sent[0].touch.gesture, 'tap'); assert.deepEqual(plain(sent[0].touch.patch), { things: [{ id: 'ravi', open: true }] });
  k.undo(); k.undo();
  assert.deepEqual(plain(scene), plain(SCENE));
  assert.equal(sent[3].touch.gesture, 'undo');
  assert.equal(logs.length, 4);
  assert.equal(k.undo(), null);
  // undo steps for things the mind removed are dropped
  k.gesture({ gesture: 'tap', id: 'bill' }); k.scene({ things: [] }); assert.equal(k.undo(), null);
});

test('views: the frame is always a grip; the inside only what the view hands over', () => {
  const v = { id: 'v', kind: 'view' };
  assert.equal(K.affords(v, 'drag', false), true);
  assert.equal(K.affords(v, 'drag', true), false);
  assert.equal(K.affords({ ...v, affords: ['tap', 'drag', 'send'] }, 'drag', true), true);
  assert.equal(K.affords({ ...v, affords: ['send'] }, 'send', true), false, 'a view cannot hand over an outward act');
  assert.equal(K.affords({ id: 'n', kind: 'note' }, 'tap', true), true);
});

test('the grammar is complete: every recognized gesture has a row', () => {
  const rows = new Set(K.GRAMMAR.map(g => g.gesture));
  for (const g of ['tap', 'hold', 'drag', 'throw', 'flick-away', 'stack', 'pull-apart', 'spread', 'pinch', 'undo']) assert.ok(rows.has(g), g);
});
