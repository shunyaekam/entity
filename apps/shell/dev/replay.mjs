#!/usr/bin/env node
// Replays the Ravi / Zoom-server demo from the mockup as Scene messages, so the shell
// can be shown without the backend. Speaks the same protocol as the core (see ../README.md).
//
//   node dev/replay.mjs [--port 7878] [--auto] [--loop] [--depth file.json] [--view [file.json]]
//
//   --auto   picks the choices by itself (accept, backdesk, tap zoom, approve)
//   --loop   starts again a few seconds after the demo ends
//   --depth  sends this {"depth":…} message instead of the sample, e.g. the output of
//            `entity-store depth` (crates/store)
//   --view   plays a generated view instead: a model-written HTML `view` thing appears, is patched
//            with a new body, then leaves. Default file: dev/views/sleep.json (recorded from a real
//            `claude -p` mind round: {said:[…], scene, patch}).
// Without --auto the demo waits for you at every choice. Tap the breathing point
// (or press space on the blank screen) to play it again.
import { readFileSync } from 'node:fs';
import { WebSocketServer } from 'ws';

const arg = n => process.argv.includes(n);
const port = Number(process.argv[process.argv.indexOf('--port') + 1]) || Number(process.env.PORT) || 7878;
const AUTO = arg('--auto'), LOOP = arg('--loop'), VIEW = arg('--view');
const viewAt = process.argv.indexOf('--view'), viewArg = process.argv[viewAt + 1];
const VIEWREC = VIEW ? JSON.parse(readFileSync(viewArg && !viewArg.startsWith('--') ? viewArg : new URL('./views/sleep.json', import.meta.url), 'utf8')) : null;

/* ---------- protocol helpers (shapes from crates/proto) */
const B32 = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
function ulid() {
  let t = Date.now(), s = '';
  for (let i = 0; i < 10; i++) { s = B32[t % 32] + s; t = Math.floor(t / 32); }
  for (let i = 0; i < 16; i++) s += B32[(Math.random() * 32) | 0];
  return s;
}
const iso = () => new Date().toISOString();
const event = (source, kind, body) => ({ event: { id: ulid(), time: iso(), node: 'mac', source, kind, body } });
const say = (agent, content, type = 'text') => ({ transcript: { time: iso(), agent, parent: 'mind', model: 'claude', type, content } });

/* ---------- the demo's things */
const MSG = 'hey! could you build me a server that runs 24/7 and sets up zoom meetings automatically?';
const ravi = state => ({ id: 'ravi', label: 'Ravi', sub: MSG, state, kind: 'person' });
const plan = { id: 'plan', label: 'backdesk · ~40 min · free', state: 'idle', kind: 'plan' };
const VARIANTS = [
  { id: 'backdesk', label: 'Backdesk', sub: 'free · runs while your desk is on', state: 'idle', kind: 'variant' },
  { id: 'cloud', label: 'Cloud', sub: '$5/mo · always on', state: 'idle', kind: 'variant' },
];
const NODE = [['trigger', 'Trigger'], ['server', 'Server'], ['zoom', 'Zoom'], ['link', 'Link']];
const WORKING = ['connecting calendar…', 'building…', 'wiring the API…', 'sending a test…'];
let host = 'backdesk';
function nodes(states) {
  const desc = ['calendar or message', host === 'cloud' ? 'runs 24/7 in the cloud' : 'runs 24/7 on backdesk', 'creates the meeting', 'sent back to Ravi'];
  return NODE.map(([id, label], i) => {
    const state = states[i] || 'idle';
    const sub = state === 'needs' ? 'Needs you\napprove Zoom login' : state === 'working' ? WORKING[i] : desc[i];
    return { id, label, sub, state, kind: 'node' };
  });
}
// a chain, plus the loop back to the trigger: it keeps running
const EDGES = [['trigger', 'server'], ['server', 'zoom'], ['zoom', 'link'], ['link', 'trigger']];
const scene = (o = {}) => ({ scene: { caption: null, status: null, things: [], edges: [], choices: [], ...o } });

/* ---------- server */
const wss = new WebSocketServer({ host: '127.0.0.1', port });
const clients = new Set();
let lastScene = scene(), lastDepth = null;
function send(msg) {
  if (msg.scene) lastScene = msg;
  if (msg.patch && lastScene.scene) lastScene = { scene: patched(lastScene.scene, msg.patch) };
  if (msg.depth) lastDepth = msg;
  const s = JSON.stringify(msg);
  for (const c of clients) if (c.readyState === 1) c.send(s);
}
const show = o => send(scene(o));
// the same merge as Scene::apply in crates/proto: fields of things by id
function patched(s, p) {
  const out = { ...s, things: (s.things || []).map(t => ({ ...t })) };
  if (p.caption != null) out.caption = p.caption;
  for (const tp of p.things || []) { const t = out.things.find(x => x.id === tp.id); if (t) Object.assign(t, tp); else if (tp.label != null && tp.kind) out.things.push({ state: 'idle', ...tp }); }
  return out;
}

let run = 0, playing = false, pending = null;
const sleep = ms => new Promise(r => setTimeout(r, ms));
// wait for one of these choice/touch ids from the app (or pick one in --auto)
function want(ids, autoId, autoMs) {
  return new Promise(resolve => {
    pending = { ids, resolve };
    if (AUTO && autoId) { const r = run; setTimeout(() => { if (r === run && pending && pending.ids.includes(autoId)) answer(autoId, true); }, autoMs); }
  });
}
function answer(id, auto) {
  const p = pending; pending = null;
  if (auto) console.log(`   auto → ${id}`);
  p.resolve(id);
}

// a generated view: the recorded mind round, replayed with the same timing a real core would have
async function viewDemo() {
  const me = ++run; playing = true;
  const alive = () => me === run, wait = async ms => { await sleep(ms); return alive(); };
  const [ask, ask2] = VIEWREC.said || [];
  console.log('▶ view demo');
  if (ask) send(event('shell', 'you.said', { text: ask }));
  show({ status: '1 agent thinking' });
  if (!await wait(2500)) return;
  send({ scene: VIEWREC.scene });
  send(event('mind', 'scene.set', VIEWREC.scene));
  if (!await wait(6000)) return;
  if (ask2) send(event('shell', 'you.said', { text: ask2 }));
  if (!await wait(2500)) return;
  send({ patch: VIEWREC.patch });
  send(event('mind', 'scene.patch', VIEWREC.patch));
  if (!await wait(7000)) return;
  show({});
  playing = false;
  console.log('■ view demo done');
  if (LOOP) { await sleep(5000); if (alive() && !playing) viewDemo(); }
}

async function demo() {
  if (VIEW) return viewDemo();
  const me = ++run; playing = true; host = 'backdesk';
  const alive = () => me === run;
  const wait = async ms => { await sleep(ms); return alive(); };
  console.log('▶ demo');

  // 1. something needs you: a warm glow at the edge
  show({ caption: 'Ravi messaged you on WhatsApp.', status: '1 agent reading · 1 new message', things: [ravi('needs')] });
  send(event('senses.whatsapp', 'message.in', { from: 'ravi', chat: 'dm', id: 'wamid.HBgM' + ((Math.random() * 1e8) | 0), text: MSG }));
  send(say('reader', 'intent → build_service{ trigger:[calendar,message], runtime:always_on, api:zoom, out:meeting_link→ravi }'));
  if (!await wait(3200)) return;

  // 2. he comes in, with a sketch of what I'd build
  // his message rides next to his face as a speech bubble while you read it
  const said = { id: 'ravi-msg', label: 'Ravi', state: 'idle', kind: 'message', body: MSG };
  show({ caption: "He wants a server that sets up Zoom meetings automatically, 24/7. Here's what I'd build.", status: '1 agent reading · 1 new message', things: [ravi('needs'), said, ...nodes([]), plan], edges: [...EDGES, ['ravi', 'ravi-msg']] });
  send(say('planner', 'sketch: 4 nodes · host=backdesk (idle 92%) · est 40 min · cost ≈ 0'));
  if (!await wait(5600)) return;

  // 3. the decision
  for (;;) {
    show({ caption: 'Should I take it on?', status: '1 thing needs you', things: [ravi('needs'), ...nodes([]), plan], edges: EDGES,
      choices: [{ id: 'decline', label: 'Decline' }, { id: 'talk', label: 'Talk' }, { id: 'accept', label: 'Accept' }] });
    const c = await want(['decline', 'talk', 'accept'], 'accept', 5200);
    if (!alive()) return;
    if (c === 'decline') {
      show({ caption: 'Okay. I told Ravi not right now.', status: 'replying to Ravi' });
      send(event('hands.whatsapp', 'message.out', { to: 'ravi', text: "can't take this one on right now, sorry!" }));
      if (!await wait(3400)) return;
      show({}); playing = false; return;
    }
    if (c === 'talk') {
      show({ caption: "I'm listening.", status: 'listening', things: [ravi('needs'), ...nodes([]), plan], edges: EDGES });
      if (!await wait(2600)) return;
      show({ caption: 'Got it: keep it simple and run it on backdesk.', status: 'listening', things: [ravi('needs'), ...nodes([]), plan], edges: EDGES });
      send(say('planner', 'user: "keep it simple, cheap" → prefer backdesk'));
      if (!await wait(2800)) return;
      continue;
    }
    break;
  }

  // 4. variants side by side
  show({ caption: 'Two ways to run it: on backdesk for free, or a $5/month cloud server that never goes down.', status: '1 thing needs you',
    things: [ravi('idle'), ...VARIANTS, ...nodes([])], edges: EDGES, choices: VARIANTS.map(v => ({ id: v.id, label: v.label })) });
  send(say('planner', 'offering variants  A: backdesk (local, free)   B: vps (€4/mo, independent of desk power)'));
  host = await want(['backdesk', 'cloud'], 'backdesk', 5200);
  if (!alive()) return;

  // 5. building
  const build = (states, caption, status, choices = []) => show({ caption, status, things: [ravi(states.every(s => s === 'done') ? 'done' : 'idle'), ...nodes(states)], edges: EDGES, choices });
  build(['idle', 'working', 'idle', 'idle'], (host === 'cloud' ? 'Cloud it is. ' : 'Backdesk it is. ') + 'Building the server now.', '1 agent working');
  send(say('builder', 'mkdir /srv/zoom-scheduler && init service', 'tool_call'));
  send(say('builder', 'writing systemd unit zoom-scheduler.service  (Restart=always)', 'tool_call'));
  if (!await wait(1700)) return;
  send(say('builder', 'health check :8787 → 200 ok', 'tool_result'));
  if (!await wait(2900)) return;

  // 6. Zoom needs you
  build(['idle', 'done', 'working', 'idle'], 'Server is up. Now wiring up Zoom.', '1 agent working');
  send(say('auth', 'creating zoom server-to-server app · scope meeting:write'));
  if (!await wait(2600)) return;
  build(['idle', 'done', 'needs', 'idle'], 'I need you to approve the Zoom login. Tap the amber node.', '1 thing needs you');
  send(event('mind', 'need.raised', { what: 'zoom.oauth.consent', thing: 'zoom' }));
  await want(['zoom'], 'zoom', 3200);
  if (!alive()) return;
  build(['idle', 'done', 'needs', 'idle'], "Tap Approve and I'll sign in for you.", '1 thing needs you', [{ id: 'approve', label: 'Approve' }]);
  await want(['approve'], 'approve', 2400);
  if (!alive()) return;

  // 7. finishing
  build(['idle', 'done', 'working', 'idle'], 'Thanks. Connecting Zoom.', '1 agent working');
  send(say('auth', 'token stored in keychain · refresh scheduled'));
  if (!await wait(2000)) return;
  build(['working', 'done', 'done', 'idle'], 'Hooking up your calendar and messages.', '1 agent working');
  send(say('wiring', 'watching calendar + whatsapp intent "meet <time>"'));
  if (!await wait(2200)) return;
  build(['done', 'done', 'done', 'working'], 'Sending a test meeting to make sure it works.', '1 agent working');
  send(say('tester', 'created test meeting → link ok → deleted', 'tool_result'));
  if (!await wait(2200)) return;

  // 8. done: the reply flies back to Ravi
  build(['done', 'done', 'done', 'done'], 'Done. I sent Ravi the link.', '1 reply sending');
  send(say('tester', 'all checks passed', 'done'));
  send(event('hands.whatsapp', 'message.out', { to: 'ravi', text: "done — message me 'meet tomorrow 3pm' and you'll get a zoom link" }));
  if (!await wait(3800)) return;

  // 9. it files itself next to Ravi, and the screen goes blank again
  show({ caption: "It keeps running 24/7. I've filed it next to Ravi.", status: '1 service running 24/7' });
  send(event('mind', 'thing.settled', { project: 'zoom-scheduler', near: 'people/ravi', host }));
  if (!await wait(4800)) return;
  show({});
  playing = false;
  console.log('■ demo done');
  if (LOOP) { await sleep(6000); if (alive() && !playing) demo(); }
}

/* ---------- sample depth: what a core would send for the depth view */
const SAMPLE_DEPTH = { depth: {
  today: [
    { id: 'photo-morning', kind: 'photo', label: 'Photo · this morning' },
    { id: 'note-entropy', kind: 'note', label: 'Note · entropy ideas' },
    { id: 'page-reading', kind: 'web', label: "Page · I'm reading it", state: 'working' },
    { id: 'maya', kind: 'person', label: 'Maya' },
    { id: 'ml-project', kind: 'code', label: 'ML project' },
    { id: 'cafe', kind: 'place', label: 'Café · lunch' },
  ],
  clusters: [
    { id: 'people', name: 'People', count: 1284, kind: 'person' },
    { id: 'physics', name: 'Physics', count: 3912, kind: 'paper' },
    { id: 'ml', name: 'ML project', count: 6407, kind: 'code' },
    { id: 'web', name: 'Web', count: 21330, kind: 'web' },
    { id: 'places', name: 'Places', count: 2155, kind: 'place' },
    { id: 'photos', name: 'Photos', count: 48210, kind: 'photo', size: 260 },
  ],
  span: [2007, 2026],
} };
const depthAt = process.argv.indexOf('--depth');
const DEPTH = depthAt > 0 ? JSON.parse(readFileSync(process.argv[depthAt + 1], 'utf8')) : SAMPLE_DEPTH;

wss.on('connection', ws => {
  clients.add(ws);
  console.log(`+ app connected (${clients.size})`);
  ws.send(JSON.stringify(DEPTH));
  if (lastScene) ws.send(JSON.stringify(lastScene));
  for (const m of [
    say('indexer', 'embedded 38 new things since 07:00 (photos 21, notes 9, web 8)'),
    say('indexer', 'cluster drift: physics ↔ ML similarity 0.41 → 0.44'),
    say('reader', 'web page "attention is not all you need?" → note linked to ML'),
    event('keeper', 'backup.done', { to: 'vps', size: '2.1 GB', took: '4 min' }),
  ]) ws.send(JSON.stringify(m));
  ws.on('message', data => {
    let m; try { m = JSON.parse(String(data)); } catch { return console.log('? not json:', String(data)); }
    console.log('←', JSON.stringify(m));
    if (m.choice) {
      send(event('shell', 'you.chose', { id: m.choice.id }));
      if (pending && pending.ids.includes(m.choice.id)) answer(m.choice.id);
    } else if (m.touch) {
      const id = m.touch.thing;
      send(event('shell', 'you.touched', { thing: id }));
      if (pending && pending.ids.includes(id)) answer(id);
      else if (id === 'point' && !playing) demo();
    } else if (m.said) {
      send(event('shell', 'you.said', { text: m.said }));
      if (!playing) {
        show({ caption: `Heard you: “${m.said}”. I'll keep it in mind.` });
        const r = run; setTimeout(() => { if (r === run && !playing) show({}); }, 4500);
      }
    }
  });
  ws.on('close', () => { clients.delete(ws); console.log(`- app left (${clients.size})`); });
  if (!playing && clients.size === 1) setTimeout(() => { if (!playing && clients.size) demo(); }, 2500);
});
setInterval(() => { if (!playing) send(event('mind', 'mind.pulse', { state: 'idle', agents_parked: 2 + ((Math.random() * 3) | 0), field: 'steady' })); }, 6000);
console.log(`replay on ws://127.0.0.1:${port}${AUTO ? '  (auto)' : ''}${LOOP ? '  (loop)' : ''}`);
