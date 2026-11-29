#!/usr/bin/env node
// Drives the touch-kernel dev page in headless Chrome with real (CDP) mouse, wheel and key input,
// then writes the frame timings and a few screenshots.
//
//   node dev/touch-check.mjs [--out docs] [--chrome /path/to/chrome]
//   node dev/touch-check.mjs --core ws://127.0.0.1:7878   (against a running `entity run`: tap + drag, then wait for the mind)
//
// Needs Google Chrome and Python 3 (for a static file server). No npm packages (Node 22 WebSocket).
import { spawn } from 'node:child_process';
import { writeFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const arg = (n, d) => { const i = process.argv.indexOf(n); return i > 0 ? process.argv[i + 1] : d; };
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const OUT = resolve(ROOT, arg('--out', 'docs'));
const CHROME = arg('--chrome', '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome');
const HTTP = 8765 + Math.floor(Math.random() * 100), DBG = 9333 + Math.floor(Math.random() * 100);
const sleep = ms => new Promise(r => setTimeout(r, ms));

const server = spawn('python3', ['-m', 'http.server', String(HTTP), '--bind', '127.0.0.1'], { cwd: ROOT, stdio: 'ignore' });
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${DBG}`, `--user-data-dir=${mkdtempSync(join(tmpdir(), 'touch-'))}`,
  '--window-size=1280,800', '--hide-scrollbars', '--no-first-run', '--no-default-browser-check', 'about:blank'], { stdio: 'ignore' });
const stop = () => { try { chrome.kill(); } catch (_) {} try { server.kill(); } catch (_) {} };
process.on('exit', stop);

let ws, seq = 0; const waiting = new Map();
function cdp(method, params = {}) { const id = ++seq; ws.send(JSON.stringify({ id, method, params })); return new Promise((res, rej) => waiting.set(id, { res, rej })); }
const evaluate = async (expr, awaitPromise = false) => { const r = await cdp('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise }); if (r.exceptionDetails) throw new Error(expr.slice(0, 60) + ': ' + r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || '')); return r.result.value; };

async function main() {
  let targets;
  for (let i = 0; i < 50; i++) { try { targets = await (await fetch(`http://127.0.0.1:${DBG}/json/list`)).json(); if (targets.length) break; } catch (_) {} await sleep(200); }
  const page = targets.find(t => t.type === 'page');
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise(r => ws.addEventListener('open', r));
  ws.addEventListener('message', e => { const m = JSON.parse(e.data); const w = waiting.get(m.id); if (w) { waiting.delete(m.id); m.error ? w.rej(new Error(m.error.message)) : w.res(m.result); } });
  await cdp('Page.enable'); await cdp('Runtime.enable');
  await cdp('Emulation.setDeviceMetricsOverride', { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
  const CORE = arg('--core', null);
  await cdp('Page.navigate', { url: `http://127.0.0.1:${HTTP}/src/index.html?` + (CORE ? `ws=${CORE}` : 'demo=touch&ws=ws://127.0.0.1:9') });
  await sleep(3500);

  const at = async id => (await evaluate(`(()=>{const h=window.entity.hits.filter(h=>h.id==='t:${id}');return h.length?{x:h[0].x,y:h[0].y}:null})()`));
  const mouse = (type, x, y, extra = {}) => cdp('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, ...extra });
  const press = async (x, y) => { await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await mouse('mousePressed', x, y); };
  async function path(x0, y0, x1, y1, n, dt) { for (let i = 1; i <= n; i++) { await mouse('mouseMoved', x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n); await sleep(dt); } }
  const shot = async name => { const r = await cdp('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(OUT, name), Buffer.from(r.data, 'base64')); console.log('  wrote', name); };
  const scene = () => evaluate('JSON.stringify(window.entity.scene.things.map(t=>({id:t.id,open:t.open,at:t.at,z:t.z,on:t.on})).concat([{focus:window.entity.scene.focus||null}]))');
  const steps = [];
  async function step(name, fn) { await fn(); await sleep(800); const s = await scene(); steps.push({ name, scene: JSON.parse(s) }); console.log(`${name.padEnd(12)} ${s}`); }

  let p;
  if (CORE) {
    const t0 = Date.now();
    await step('tap', async () => { p = await at('ravi'); await press(p.x, p.y); await sleep(60); await mouse('mouseReleased', p.x, p.y); });
    await step('drag', async () => { p = await at('ridge'); await press(p.x, p.y); await path(p.x, p.y, 300, 560, 20, 25); await sleep(200); await mouse('mouseReleased', 300, 560); });
    await sleep(4000);
    const cap = await evaluate('window.entity.scene.caption');
    await step('mind', async () => {});
    console.log('caption now:', cap, `(${((Date.now() - t0) / 1000).toFixed(1)} s after the tap)`);
    console.log('timing', JSON.stringify((await evaluate('window.entity.touchLog')).filter(h => !/-move$/.test(h.gesture)).map(h => [h.gesture, h.ms, h.frames])));
    await shot('touch-6-live-core.png');
    return;
  }
  if (process.argv.includes('--trace')) await evaluate(`(()=>{const r=window.entity.recognizer;window.__tr=[];for(const k of ['down','move','up']){const f=r[k];r[k]=e=>{const o=f(e);window.__tr.push([k,Math.round(e.x),Math.round(e.y),+e.t.toFixed(1),o&&(o.gesture||o.type),performance.now().toFixed(1)]);return o}};addEventListener('pointerup',e=>window.__tr.push(['PU',0,0,0,e.target.tagName+'.'+e.target.className+' '+e.pointerType,''+(window.entity.recognizer.active)]),true);addEventListener('lostpointercapture',e=>window.__tr.push(['LOST',0,0,0,e.target.className,'']),true)})()`);
  await shot('touch-0-start.png');
  await step('tap', async () => { p = await at('ravi'); await press(p.x, p.y); await sleep(60); await mouse('mouseReleased', p.x, p.y); });
  await shot('touch-1-tap-open.png');
  await step('hold', async () => { p = await at('notes'); await press(p.x, p.y); await sleep(650); await mouse('mouseReleased', p.x, p.y); });
  await shot('touch-2-hold-focus.png');
  await step('hold again', async () => { p = await at('notes'); await press(p.x, p.y); await sleep(650); await mouse('mouseReleased', p.x, p.y); });
  await step('drag', async () => { p = await at('ridge'); await press(p.x, p.y); await path(p.x, p.y, 260, 560, 20, 25); await sleep(200); await mouse('mouseReleased', 260, 560); });
  await step('throw', async () => { p = await at('notes'); await press(p.x, p.y); await path(p.x, p.y, p.x + 180, p.y + 60, 6, 8); await mouse('mouseReleased', p.x + 180, p.y + 60); });
  await step('stack', async () => { p = await at('bill'); const q = await at('ridge'); await press(p.x, p.y); await path(p.x, p.y, q.x, q.y, 20, 25); await sleep(300); await mouse('mouseReleased', q.x, q.y); });
  await shot('touch-3-stack.png');
  await step('pull-apart', async () => { p = await at('bill'); await press(p.x, p.y); await path(p.x, p.y, p.x + 200, p.y - 120, 20, 25); await sleep(300); await mouse('mouseReleased', p.x + 200, p.y - 120); });
  await step('spread', async () => { p = await at('ridge'); await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); for (let i = 0; i < 6; i++) { await cdp('Input.dispatchMouseEvent', { type: 'mouseWheel', x: p.x, y: p.y, deltaX: 0, deltaY: -12, modifiers: 2 }); await sleep(16); } });
  await step('pinch', async () => { p = await at('bill'); await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); for (let i = 0; i < 6; i++) { await cdp('Input.dispatchMouseEvent', { type: 'mouseWheel', x: p.x, y: p.y, deltaX: 0, deltaY: 12, modifiers: 2 }); await sleep(16); } });
  await step('flick-away', async () => { p = await at('bill'); await press(p.x, p.y); await path(p.x, p.y, p.x + 420, p.y, 3, 4); await mouse('mouseReleased', p.x + 420, p.y); });
  await shot('touch-4-after-gestures.png');
  for (let i = 0; i < 3; i++) await step('undo', async () => { await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'z', code: 'KeyZ', modifiers: 2, windowsVirtualKeyCode: 90 }); await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'z', code: 'KeyZ', modifiers: 2, windowsVirtualKeyCode: 90 }); });
  await step('view tap', async () => { p = await evaluate(`(()=>{const f=document.querySelector('.view iframe.in')||document.querySelector('.view iframe');const r=f.getBoundingClientRect();return{x:r.left+r.width/2,y:r.top+r.height/2}})()`); await press(p.x, p.y); await sleep(60); await mouse('mouseReleased', p.x, p.y); });
  await step('view grip', async () => { p = await evaluate(`(()=>{const r=document.querySelector('.view').getBoundingClientRect();return{x:r.left+3,y:r.top+r.height/2}})()`); await press(p.x, p.y); await path(p.x, p.y, p.x - 160, p.y - 40, 20, 25); await sleep(200); await mouse('mouseReleased', p.x - 160, p.y - 40); });
  await shot('touch-5-view.png');

  if (process.argv.includes('--trace')) console.log(JSON.stringify(await evaluate('window.__tr')));
  const log = await evaluate('window.entity.touchLog');
  const fps = await evaluate('new Promise(r=>{let n=0,t0=performance.now(),f=()=>{if(++n<120)requestAnimationFrame(f);else r(+(1000*n/(performance.now()-t0)).toFixed(1))};requestAnimationFrame(f)})', true);
  const commits = log.filter(h => !/-move$/.test(h.gesture));
  const med = v => { const s = [...v].sort((a, b) => a - b); return s.length ? s[Math.floor((s.length - 1) / 2)] : null; };
  const p90 = v => { const s = [...v].sort((a, b) => a - b); return s.length ? s[Math.min(s.length - 1, Math.round(.9 * (s.length - 1)))] : null; };
  const summary = {
    when: new Date().toISOString(), browser: (await cdp('Browser.getVersion')).product, viewport: [1280, 800],
    gestures: commits.map(h => ({ gesture: h.gesture, id: h.id, input_to_applied_ms: h.apply_ms, input_to_drawn_ms: h.ms, frames: h.frames })),
    drag_moves: { n: log.filter(h => h.gesture === 'drag-move').length, median_ms: med(log.filter(h => h.gesture === 'drag-move').map(h => h.ms)) },
    input_to_drawn_ms: { median: med(commits.map(h => h.ms)), p90: p90(commits.map(h => h.ms)), max: Math.max(...commits.map(h => h.ms)) },
    all_in_first_frame: commits.every(h => h.frames === 1), rAF_fps: fps, steps,
  };
  writeFileSync(join(OUT, 'touch-timing.json'), JSON.stringify(summary, null, 1) + '\n');
  console.log(JSON.stringify(summary.input_to_drawn_ms), 'first frame:', summary.all_in_first_frame, 'gestures:', commits.map(h => h.gesture).join(' '));
}
main().then(() => { stop(); process.exit(0); }, e => { console.error(e); stop(); process.exit(1); });
