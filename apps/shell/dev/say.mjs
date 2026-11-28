#!/usr/bin/env node
// Talk to a running core (`entity run`) the way the shell does, and print what comes back.
//
//   node dev/say.mjs "plan a small server"     sends {"said": …}
//   node dev/say.mjs --choice build            sends {"choice": {"id": "build"}}
//   node dev/say.mjs --touch server            sends {"touch": {"thing": "server"}}
//   options: --ws ws://127.0.0.1:7878  --wait 120 (seconds to listen)  --until-done (stop after agents finish)
import WebSocket from 'ws';

const argv = process.argv.slice(2);
const opt = n => { const i = argv.indexOf(n); if (i < 0) return null; const v = argv[i + 1]; argv.splice(i, 2); return v; };
const flag = n => { const i = argv.indexOf(n); if (i < 0) return false; argv.splice(i, 1); return true; };
const url = opt('--ws') || process.env.ENTITY_WS_URL || 'ws://127.0.0.1:7878';
const wait = Number(opt('--wait') || 120) * 1000;
const choice = opt('--choice'), touch = opt('--touch'), untilDone = flag('--until-done');
const msg = choice ? { choice: { id: choice } } : touch ? { touch: { thing: touch } } : { said: argv.join(' ') };
if (!choice && !touch && !argv.length) { console.error('usage: node dev/say.mjs "<text>" | --choice <id> | --touch <id>'); process.exit(2); }

const ws = new WebSocket(url);
let hello = true, scenes = 0, running = 0, spawned = 0;
const show = s => {
  const things = (s.things || []).map(t => `${t.id}:${t.kind}/${t.state}${t.icon ? ' [' + t.icon + ']' : ''}`).join('  ');
  const choices = (s.choices || []).map(c => `${c.label}${c.icon ? ' [' + c.icon + ']' : ''} (${c.id})`).join(' | ');
  return [`  caption  ${s.caption ?? '—'}`, s.status && `  status   ${s.status}`, things && `  things   ${things}`,
    s.edges?.length && `  edges    ${s.edges.map(e => e.join('→')).join('  ')}`, choices && `  choices  ${choices}`].filter(Boolean).join('\n');
};
ws.on('open', () => {
  // the core first sends history + the current scene; send once that has settled
  setTimeout(() => { hello = false; console.log('→', JSON.stringify(msg)); ws.send(JSON.stringify(msg)); }, 400);
  setTimeout(() => { console.log(`(stopped listening after ${wait / 1000}s)`); process.exit(scenes ? 0 : 1); }, wait);
});
ws.on('message', d => {
  for (const line of String(d).split('\n')) {
    if (!line.trim()) continue;
    const m = JSON.parse(line);
    if (hello) { if (m.scene) console.log('current scene\n' + show(m.scene)); continue; }
    if (m.scene) { scenes++; console.log(`← scene\n${show(m.scene)}`); }
    if (m.event) {
      const e = m.event, b = e.body || {};
      if (e.kind === 'mind.said') console.log(`← said   ${b.text}`);
      if (e.kind === 'agent.spawned') { running++; spawned++; console.log(`← agent+ ${b.id} on ${b.node ?? '—'}: ${String(b.brief).slice(0, 100)}`); }
      if (e.kind === 'agent.done') { running--; console.log(`← agent${b.ok ? '✓' : '✗'} ${b.id} ${String(b.result ?? b.error).slice(0, 120).replace(/\n/g, ' ')}`); }
      if (e.kind === 'mind.failed') console.log(`← failed ${b.error}`);
    }
  }
  if (untilDone && spawned && running === 0) setTimeout(() => process.exit(0), 30000); // let the mind react once more
});
ws.on('error', e => { console.error('cannot reach', url, e.message); process.exit(1); });
