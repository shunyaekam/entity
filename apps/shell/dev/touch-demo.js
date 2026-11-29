// Dev page for the touch kernel: open src/index.html?demo=touch (no core needed).
// Seeds a scene of fake things and shows each gesture, its hand patch and its frame timing.
// Driven headless by dev/touch-check.mjs.
(() => {
  const E = window.entity, K = window.TouchKernel;
  const VIEW = `<svg viewBox="0 0 300 150" width="100%" height="100%"><g fill="#7ab3c9">${[5.2, 7.1, 6.0, 8.2, 5.5, 7.4, 6.6]
    .map((h, i) => `<rect x="${18 + i * 40}" y="${130 - h * 13}" width="24" height="${h * 13}" rx="3"><title>${h} h</title></rect>`).join('')}</g>
    <line x1="10" x2="290" y1="26" y2="26" stroke="#e8eef5" stroke-dasharray="3 4" opacity=".5"/></svg>
    <script>parent.postMessage({entity:{affords:['tap','hold']}},'*')<\/script>`;
  const SCENE = {
    caption: 'Ravi wants a server.',
    things: [
      { id: 'ravi', label: 'Ravi', kind: 'person', state: 'needs', body: 'hey! could you build me a server that runs 24/7 and sets up zoom meetings automatically?' },
      { id: 'bill', label: 'Power bill', kind: 'mail', state: 'idle', body: 'Your November bill is $84.20, due December 12.' },
      { id: 'ridge', label: 'Ridge photo', kind: 'photo', state: 'idle', sub: 'from Aiko' },
      { id: 'notes', label: 'Entropy notes', kind: 'note', state: 'idle', body: 'Is the arrow of time just coarse graining? Try the Ehrenfest urn with 100 balls.' },
      { id: 'sleep', label: 'Sleep this week', kind: 'view', state: 'idle', body: VIEW, size: [300, 150] },
    ],
    choices: [{ id: 'accept', label: 'Accept', icon: 'yes' }, { id: 'decline', label: 'Not now', icon: 'no' }],
  };
  E.applyScene(SCENE);

  const hud = document.createElement('div');
  hud.id = 'hud';
  hud.style.cssText = 'position:fixed;right:12px;top:40px;width:min(380px,calc(100% - 24px));font:11px/1.5 ui-monospace,Menlo,monospace;color:#9fb0c0;background:rgba(8,11,16,.72);border:1px solid rgba(255,255,255,.08);border-radius:10px;padding:10px 12px;z-index:8;pointer-events:none;white-space:pre-wrap';
  document.body.appendChild(hud);
  const rows = K.GRAMMAR.map(g => `${g.gesture.padEnd(19)} ${g.transform}`).join('\n');
  let seen = 0;
  function paint() {
    const log = E.touchLog.filter(h => h.gesture !== 'drag-move' && h.gesture !== 'pinch-move');
    if (log.length !== seen) {
      seen = log.length;
      const last = log.slice(-8).map(h => `${h.gesture.padEnd(11)} ${h.id.padEnd(6)} ${String(h.ms).padStart(6)} ms  ${h.frames} frame`).join('\n');
      const s = E.scene, st = s.things.filter(t => t.open || t.at || t.z || t.on).map(t => `${t.id}:${t.open ? ' open' : ''}${t.at ? ' at' : ''}${t.z ? ' z' + t.z : ''}${t.on ? ' on ' + t.on : ''}`).join('  ');
      hud.textContent = `the hand (no model)\n\n${rows}\n\ninput → drawn\n${last || '—'}\n\nfocus: ${s.focus || '—'}   undo: ${E.hand.steps.length}\n${st}`;
    }
    requestAnimationFrame(paint);
  }
  paint();
  window.touchDemo = { SCENE };
})();
