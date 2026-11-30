//! The bridge to shells and remote nodes: a websocket on 127.0.0.1:7878 (see apps/shell/README.md).
//!
//! Out: every event as `{"event":…}`, every `scene.set` also as `{"scene":…}`, every `scene.patch` as `{"patch":…}`,
//! every `depth.set` as `{"depth":…}`, every transcript line as `{"transcript":…}`, and on-demand session transcripts
//! as `{"session_transcript":{"session":…,"lines":[…]}}`. On connect: recent transcripts, recent events, indexed
//! sessions (as `session.seen` events), the last depth, and the current scene.
//! In:
//! - `{"hello":{"node":"ipad"}}` → identifies the client node (events emitted get `source: "node.<name>"`)
//! - `{"said":"…"}` or `{"said":{"text":"…","audio_ms":…,"latency_ms":…,"barge_in":…,"heard":…}}` → `you.said`
//! - `{"choice":{"id":"…"}}` → `you.chose`
//! - `{"touch":{"thing","gesture"?,"patch"?,"quiet"?}}` → `you.touched` (hand-only fields)
//! - `{"continue":{"session":"…","engine":"codex,agy","text":"…","node":"…","native":false}}` → `session.continue`
//! - `{"hush":true}` → `face.hush`
//! - `{"session_transcript":{"session":"<id or engine:id>"}}` → replies with `{"session_transcript":…}`
use crate::Mind;
use entity_kernel::read_jsonl;
use entity_proto::{Event, Scene, ScenePatch, TranscriptLine};
use entity_sessions::{index, Index};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    Message,
};

pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
const HISTORY: usize = 60;
const INITIAL_SESSIONS: usize = 120;

/// Optional shared bearer token for remote bridge connections (e.g. Tailscale `wss://`).
/// Checked from `ENTITY_BRIDGE_TOKEN` first, then `<data>/secrets/bridge_token`.
pub fn bridge_token(data: &Path) -> Option<String> {
    if let Ok(v) = std::env::var("ENTITY_BRIDGE_TOKEN") {
        let t = v.trim();
        if !t.is_empty() { return Some(t.to_string()); }
    }
    let s = std::fs::read_to_string(data.join("secrets").join("bridge_token")).ok()?;
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn eq_const_time(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() { return false; }
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn request_token(req: &Request) -> Option<String> {
    if let Some(h) = req.headers().get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(tok) = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")) {
            let t = tok.trim();
            if !t.is_empty() { return Some(t.to_string()); }
        }
    }
    let query = req.uri().query()?;
    for pair in query.split('&') {
        if let Some(v) = pair.strip_prefix("token=") {
            let t = v.trim();
            if !t.is_empty() { return Some(t.to_string()); }
        }
    }
    None
}

pub fn authorized(req: &Request, expected: Option<&str>) -> bool {
    let Some(exp) = expected else { return true };
    request_token(req).is_some_and(|got| eq_const_time(&got, exp))
}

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

/// Sanitize a node name to `[A-Za-z0-9_-]` (docs/contracts.md §1).
pub fn valid_node(name: &str) -> Option<String> {
    let s = name.trim();
    (!s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then(|| s.to_string())
}

/// Turn one message from a shell into an event, or None if it is not one we know.
pub fn inbound(mind: &Mind, m: &Value) -> Option<Event> {
    inbound_for(mind, m, None)
}

/// Same as `inbound`, tagging the event's `source` with the remote node name when known.
pub fn inbound_for(mind: &Mind, m: &Value, client_node: Option<&str>) -> Option<Event> {
    let k = &mind.k;
    let src = match client_node.and_then(valid_node) {
        Some(n) => format!("node.{n}"),
        None => "shell".into(),
    };
    let label = |id: &str, scene: &Scene| -> Value {
        scene.choices.iter().find(|c| c.id == id).map(|c| c.label.clone())
            .or_else(|| scene.things.iter().find(|t| t.id == id).map(|t| t.label.clone()))
            .map_or(Value::Null, Value::from)
    };
    if let Some(text) = m["said"].as_str() {
        return (!text.trim().is_empty()).then(|| k.event(&src, "you.said", json!({"text": text.trim()})));
    }
    if let Some(obj) = m["said"].as_object() {
        if let Some(text) = obj.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
            let mut body = json!({"text": text});
            for k_opt in ["audio_ms", "latency_ms", "barge_in", "heard"] {
                if let Some(v) = obj.get(k_opt) { body[k_opt] = v.clone(); }
            }
            return Some(k.event(&src, "you.said", body));
        }
    }
    if let Some(id) = m["choice"]["id"].as_str().or(m["choice"].as_str()) {
        return Some(k.event(&src, "you.chose", json!({"id": id, "label": label(id, &mind.scene())})));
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
        return Some(k.event(&src, "you.touched", body));
    }
    if let Some(c) = m["continue"].as_object() {
        if let Some(session) = c.get("session").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let mut body = json!({"session": session});
            if let Some(e) = c.get("engine").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) { body["engine"] = e.into(); }
            if let Some(t) = c.get("text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) { body["text"] = t.into(); }
            if let Some(n) = c.get("node").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) { body["node"] = n.into(); }
            if c.get("native").and_then(Value::as_bool) == Some(true) { body["native"] = true.into(); }
            return Some(k.event(&src, "session.continue", body));
        }
    }
    if m["hush"] == true {
        return Some(k.event(&src, "face.hush", json!({})));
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

/// What a newly connected shell/node gets: history first, indexed sessions, depth, then current scene.
fn hello(mind: &Mind) -> Vec<String> {
    let evs = mind.k.events();
    let mut lines: Vec<TranscriptLine> = jsonl_files(&mind.k.data.join("agents")).iter()
        .flat_map(|p| { let v: Vec<TranscriptLine> = read_jsonl(p); let n = v.len(); v.into_iter().skip(n.saturating_sub(HISTORY)) })
        .collect();
    lines.sort_by_key(|l| l.time);
    let mut out: Vec<String> = lines.iter().skip(lines.len().saturating_sub(HISTORY)).map(|l| json!({"transcript": l}).to_string()).collect();
    let recent_evs: Vec<&Event> = evs.iter().skip(evs.len().saturating_sub(HISTORY)).collect();
    let mut seen_sessions: HashSet<String> = HashSet::new();
    for e in &recent_evs {
        if e.kind == "session.seen" {
            if let (Some(eng), Some(id)) = (e.body["session"]["engine"].as_str(), e.body["session"]["id"].as_str()) {
                seen_sessions.insert(format!("{eng}:{id}"));
            }
        }
    }
    // Hydrate current indexed sessions so a freshly connected phone/iPad sees every session immediately.
    let ix = Index::load(&Index::path(&mind.k.data));
    for s in ix.sessions().into_iter().filter(|s| s.parent.is_none() && !s.headless()).take(INITIAL_SESSIONS) {
        if !seen_sessions.contains(&s.key()) {
            let ev = mind.k.event("sessions", "session.seen", json!({"session": s, "thing": s.thing()}));
            out.push(json!({"event": ev}).to_string());
        }
    }
    out.extend(recent_evs.into_iter().map(|e| json!({"event": e}).to_string()));
    if let Some(d) = evs.iter().rev().find(|e| e.kind == "depth.set") { out.push(json!({"depth": d.body}).to_string()); }
    out.push(json!({"scene": mind.scene()}).to_string());
    out
}

async fn session_transcript_reply(data: PathBuf, query: String) -> String {
    let res = tokio::task::spawn_blocking(move || {
        let ix = Index::load(&Index::path(&data));
        let s = ix.find(&query)?;
        let (full, lines) = index::transcript(&s)?;
        Ok::<_, anyhow::Error>((full, lines))
    }).await;
    match res {
        Ok(Ok((full, lines))) => json!({"session_transcript": {"session": full.key(), "info": full, "lines": lines}}).to_string(),
        Ok(Err(e)) => json!({"session_transcript": {"session": "", "error": e.to_string(), "lines": []}}).to_string(),
        Err(e) => json!({"session_transcript": {"session": "", "error": e.to_string(), "lines": []}}).to_string(),
    }
}

/// Serve the shell on `addr` until the process ends.
pub async fn serve(mind: Arc<Mind>, addr: &str) -> anyhow::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let token = bridge_token(&mind.k.data);
    serve_on(mind, listener, token).await
}

/// Serve the bridge on an already-bound listener with an explicit optional bearer token.
pub async fn serve_on(mind: Arc<Mind>, listener: TcpListener, token: Option<String>) -> anyhow::Result<()> {
    if token.is_some() {
        eprintln!("entity: bridge bearer-token auth enabled");
    } else if let Ok(local) = listener.local_addr() {
        if !local.ip().is_loopback() {
            eprintln!("entity: warning: bridge bound to {local} without ENTITY_BRIDGE_TOKEN or secrets/bridge_token");
        }
    }
    let token = Arc::new(token);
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
        tokio::spawn(client(mind.clone(), stream, tx.subscribe(), token.clone()));
    }
}

async fn client(mind: Arc<Mind>, stream: TcpStream, mut rx: broadcast::Receiver<String>, token: Arc<Option<String>>) {
    let expected = token.as_deref().map(String::from);
    let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        if authorized(req, expected.as_deref()) {
            Ok(resp)
        } else {
            let mut err = ErrorResponse::new(Some("unauthorized".into()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            Err(err)
        }
    }).await else { return };
    let (mut sink, mut source) = ws.split();
    let mut client_node: Option<String> = None;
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
                        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                        if let Some(node) = v["hello"]["node"].as_str().and_then(valid_node) {
                            client_node = Some(node);
                            let ack = json!({"hello": {"node": mind.k.node, "protocol": 1}}).to_string();
                            if sink.send(Message::text(ack)).await.is_err() { return; }
                            continue;
                        }
                        if let Some(q) = v["session_transcript"]["session"].as_str() {
                            let reply = session_transcript_reply(mind.k.data.clone(), q.to_string()).await;
                            if sink.send(Message::text(reply)).await.is_err() { return; }
                            continue;
                        }
                        if let Some(ev) = inbound_for(&mind, &v, client_node.as_deref()) {
                            mind.hand(&ev);
                            let _ = mind.k.emit(ev);
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}
