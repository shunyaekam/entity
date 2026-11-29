//! The bridge to the shell: a websocket on 127.0.0.1:7878 (see apps/shell/README.md).
//!
//! Out: every event as `{"event":…}`, every `scene.set` also as `{"scene":…}`, every `scene.patch` as `{"patch":…}`, every `depth.set`
//! as `{"depth":…}`, every transcript line as `{"transcript":…}`. On connect: the current scene,
//! the last depth, and recent history for the debug layer.
//! In: `{"said":"…"}` → `you.said`, `{"choice":{"id"}}` → `you.chose`, `{"touch":{"thing","gesture"?,"patch"?,"quiet"?}}` → `you.touched`
//! (the patch is the hand patch the shell already applied; the mind's scene takes it too).
use crate::Mind;
use entity_kernel::read_jsonl;
use entity_proto::{Event, Scene, ScenePatch, TranscriptLine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
const HISTORY: usize = 60;

/// Reads new complete lines from files as they grow.
#[derive(Default)]
pub struct Follow { at: HashMap<PathBuf, u64> }

impl Follow {
    pub fn new_lines(&mut self, path: &Path) -> Vec<String> {
        let Ok(mut f) = std::fs::File::open(path) else { return vec![] };
        let at = self.at.entry(path.into()).or_insert(0);
        let mut buf = String::new();
        if f.seek(SeekFrom::Start(*at)).is_err() || f.read_to_string(&mut buf).is_err() { return vec![]; }
        let Some(end) = buf.rfind('\n') else { return vec![] };
        *at += end as u64 + 1;
        buf[..end].lines().map(String::from).collect()
    }
    pub fn skip_to_end(&mut self, path: &Path) { self.at.insert(path.into(), std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)); }
    /// Byte offset read up to in `path` (None = never read).
    pub fn offset(&self, path: &Path) -> Option<u64> { self.at.get(path).copied() }
    /// Resume `path` at byte offset `at` (the start of a line).
    pub fn seek(&mut self, path: &Path, at: u64) { self.at.insert(path.into(), at); }
}

pub fn jsonl_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    v.sort();
    v
}

/// Turn one message from the shell into an event, or None if it is not one we know.
pub fn inbound(mind: &Mind, m: &Value) -> Option<Event> {
    let k = &mind.k;
    let label = |id: &str, scene: &Scene| -> Value {
        scene.choices.iter().find(|c| c.id == id).map(|c| c.label.clone())
            .or_else(|| scene.things.iter().find(|t| t.id == id).map(|t| t.label.clone()))
            .map_or(Value::Null, Value::from)
    };
    if let Some(text) = m["said"].as_str() {
        return (!text.trim().is_empty()).then(|| k.event("shell", "you.said", json!({"text": text.trim()})));
    }
    if let Some(id) = m["choice"]["id"].as_str().or(m["choice"].as_str()) {
        return Some(k.event("shell", "you.chose", json!({"id": id, "label": label(id, &mind.scene())})));
    }
    if let Some(id) = m["touch"]["thing"].as_str() {
        // A gesture from the shell's touch kernel also carries the hand patch it already applied on
        // screen (docs/interaction.md). Only hand fields of known things are kept.
        let scene = mind.scene();
        let mut body = json!({"thing": id, "label": label(id, &scene)});
        if let Some(g) = m["touch"]["gesture"].as_str() { body["gesture"] = g.into(); }
        if m["touch"]["quiet"] == true { body["quiet"] = true.into(); }
        if let Ok(p) = serde_json::from_value::<ScenePatch>(m["touch"]["patch"].clone()) {
            let h = p.hand_only(&scene);
            if h != ScenePatch::default() { body["patch"] = serde_json::to_value(&h).unwrap_or_default(); }
        }
        return Some(k.event("shell", "you.touched", body));
    }
    None
}

/// What the shell gets for one event.
fn outbound(ev: &Event) -> Vec<String> {
    let mut out = vec![];
    match ev.kind.as_str() {
        "scene.set" => out.push(json!({"scene": ev.body}).to_string()),
        "scene.patch" => out.push(json!({"patch": ev.body}).to_string()),
        "depth.set" => out.push(json!({"depth": ev.body}).to_string()),
        _ => {}
    }
    out.push(json!({"event": ev}).to_string());
    out
}

/// What a newly connected shell gets: history first (for the debug layer), then the current scene.
fn hello(mind: &Mind) -> Vec<String> {
    let evs = mind.k.events();
    let mut lines: Vec<TranscriptLine> = jsonl_files(&mind.k.data.join("agents")).iter()
        .flat_map(|p| { let v: Vec<TranscriptLine> = read_jsonl(p); let n = v.len(); v.into_iter().skip(n.saturating_sub(HISTORY)) })
        .collect();
    lines.sort_by_key(|l| l.time);
    let mut out: Vec<String> = lines.iter().skip(lines.len().saturating_sub(HISTORY)).map(|l| json!({"transcript": l}).to_string()).collect();
    out.extend(evs.iter().skip(evs.len().saturating_sub(HISTORY)).map(|e| json!({"event": e}).to_string()));
    if let Some(d) = evs.iter().rev().find(|e| e.kind == "depth.set") { out.push(json!({"depth": d.body}).to_string()); }
    out.push(json!({"scene": mind.scene()}).to_string());
    out
}

/// Serve the shell on `addr` until the process ends.
pub async fn serve(mind: Arc<Mind>, addr: &str) -> anyhow::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let (tx, _) = broadcast::channel::<String>(1024);

    // events → shell
    let (mut rx, t) = (mind.k.subscribe(), tx.clone());
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => for m in outbound(&ev) { let _ = t.send(m); },
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    });

    // transcript lines → shell (each agent writes its own file; follow them all)
    let (agents, t) = (mind.k.data.join("agents"), tx.clone());
    tokio::spawn(async move {
        let mut f = Follow::default();
        for p in jsonl_files(&agents) { f.skip_to_end(&p); }
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            for p in jsonl_files(&agents) {
                for l in f.new_lines(&p) {
                    if let Ok(line) = serde_json::from_str::<TranscriptLine>(&l) { let _ = t.send(json!({"transcript": line}).to_string()); }
                }
            }
        }
    });

    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(client(mind.clone(), stream, tx.subscribe()));
    }
}

async fn client(mind: Arc<Mind>, stream: TcpStream, mut rx: broadcast::Receiver<String>) {
    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else { return };
    let (mut sink, mut source) = ws.split();
    for m in hello(&mind) { if sink.send(Message::text(m)).await.is_err() { return; } }
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Ok(m) => if sink.send(Message::text(m)).await.is_err() { return },
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
            msg = source.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    for line in t.as_str().lines().filter(|l| !l.trim().is_empty()) {
                        let ev = serde_json::from_str::<Value>(line).ok().and_then(|v| inbound(&mind, &v));
                        if let Some(ev) = ev { mind.hand(&ev); let _ = mind.k.emit(ev); }
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}
