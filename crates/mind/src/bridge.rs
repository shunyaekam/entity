//! The bridge to shells and remote nodes: WebSocket + content-addressed blob fetch on 127.0.0.1:7878.
//!
//! WebSocket (`GET /`):
//! - Out: `{"event":…}`, `{"scene":…}`, `{"patch":…}`, `{"depth":…}`, `{"transcript":…}`, `{"session_transcript":…}`.
//! - In: `hello`, `said`, `choice`, `touch`, `continue`, `hush`, `session_transcript`.
//!
//! Blobs (`GET /blob/{hash}[?thumb=480]`):
//! - Content-addressed bytes by store hash (`b3:…` / `q:…`), behind the same bearer-token auth.
//! - Mirrors `iroh-blobs::fetch(hash)` over HTTP so iOS renders real photos, PDFs, and notes directly.
use crate::Mind;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use entity_kernel::read_jsonl;
use entity_proto::{Event, Scene, ScenePatch, TranscriptLine};
use entity_sessions::{index, Index};
use entity_store::Index as StoreIndex;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

pub const DEFAULT_ADDR: &str = "127.0.0.1:7878";
const HISTORY: usize = 60;
const INITIAL_SESSIONS: usize = 120;
const MAX_BLOB_BYTES: u64 = 50 * 1024 * 1024;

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

fn token_from_request(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(h) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(tok) = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")) {
            let t = tok.trim();
            if !t.is_empty() { return Some(t.to_string()); }
        }
    }
    query_token.map(str::trim).filter(|t| !t.is_empty()).map(String::from)
}

fn is_authorized(headers: &HeaderMap, query_token: Option<&str>, expected: Option<&str>) -> bool {
    let Some(exp) = expected else { return true };
    token_from_request(headers, query_token).is_some_and(|got| eq_const_time(&got, exp))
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

#[derive(Clone)]
struct BridgeState {
    mind: Arc<Mind>,
    tx: broadcast::Sender<String>,
    token: Option<String>,
}

#[derive(Deserialize)]
struct AuthQuery {
    token: Option<String>,
    thumb: Option<u32>,
}

/// Serve the shell bridge (WebSocket `/` + content-addressed `/blob/{hash}`) on `addr`.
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

    let state = BridgeState { mind, tx, token };
    let app = Router::new()
        .route("/", get(ws_handler))
        .route("/blob/{hash}", get(blob_handler))
        .with_state(state);

    axum::serve(listener, app).await?;
    Ok(())
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    ws.on_upgrade(move |socket| ws_client(st.mind, socket, st.tx.subscribe()))
}

async fn ws_client(mind: Arc<Mind>, socket: WebSocket, mut rx: broadcast::Receiver<String>) {
    let (mut sink, mut source) = socket.split();
    let mut client_node: Option<String> = None;
    for m in hello(&mind) {
        if sink.send(Message::Text(m.into())).await.is_err() { return; }
    }
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Ok(m) => if sink.send(Message::Text(m.into())).await.is_err() { return },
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
                            if sink.send(Message::Text(ack.into())).await.is_err() { return; }
                            continue;
                        }
                        if let Some(q) = v["session_transcript"]["session"].as_str() {
                            let reply = session_transcript_reply(mind.k.data.clone(), q.to_string()).await;
                            if sink.send(Message::Text(reply.into())).await.is_err() { return; }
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

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" | "heif" => "image/heic",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" | "log" | "rs" | "py" | "swift" | "js" | "ts" | "toml" | "yaml" | "yml" => "text/plain; charset=utf-8",
        "json" | "jsonl" => "application/json; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

fn is_thumbable_image(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" | "heif"
    )
}

fn make_thumbnail(src: &Path, cache_dir: &Path, hash: &str, max_px: u32) -> Option<PathBuf> {
    let safe: String = hash.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let dst = cache_dir.join(format!("{safe}_{max_px}.jpg"));
    if dst.is_file() { return Some(dst); }
    std::fs::create_dir_all(cache_dir).ok()?;
    let tmp = cache_dir.join(format!("{safe}_{max_px}.{}.tmp.jpg", ulid::Ulid::new()));
    let py = "import sys\nfrom PIL import Image, ImageOps\nim = Image.open(sys.argv[1])\nim = ImageOps.exif_transpose(im)\nif im.mode not in ('RGB', 'L'): im = im.convert('RGB')\ns = int(sys.argv[3])\nim.thumbnail((s, s))\nim.save(sys.argv[2], 'JPEG', quality=82, optimize=True)\n";
    let status = std::process::Command::new("python3")
        .args(["-c", py, &src.to_string_lossy(), &tmp.to_string_lossy(), &max_px.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    if status.success() && tmp.is_file() {
        let _ = std::fs::rename(&tmp, &dst);
        if dst.is_file() { return Some(dst); }
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

async fn blob_handler(
    AxumPath(raw_hash): AxumPath<String>,
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let hash = raw_hash.strip_prefix("hash:").unwrap_or(&raw_hash).trim().to_string();
    if hash.is_empty() || hash.len() > 160 {
        return (StatusCode::BAD_REQUEST, "invalid hash").into_response();
    }
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let thumb = q.thumb.map(|px| px.clamp(64, 1600));

    let res = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, &'static str), StatusCode> {
        let sqlite = data.join("index.sqlite");
        if !sqlite.is_file() { return Err(StatusCode::NOT_FOUND); }
        let ix = StoreIndex::open(&sqlite).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let Some((path_str, _kind)) = ix.path_for_hash(&hash, &node).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? else {
            return Err(StatusCode::NOT_FOUND);
        };
        let p = PathBuf::from(&path_str);
        let full = if p.is_absolute() { p } else { data.join(&p) };
        if !full.is_file() { return Err(StatusCode::NOT_FOUND); }

        if let Some(px) = thumb {
            if is_thumbable_image(&full) {
                if let Some(tpath) = make_thumbnail(&full, &data.join("cache/thumbs"), &hash, px) {
                    if let Ok(bytes) = std::fs::read(&tpath) {
                        return Ok((bytes, "image/jpeg"));
                    }
                }
            }
        }
        let len = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        if len > MAX_BLOB_BYTES { return Err(StatusCode::PAYLOAD_TOO_LARGE); }
        let bytes = std::fs::read(&full).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok((bytes, mime_for(&full)))
    })
    .await;

    match res {
        Ok(Ok((bytes, mime))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(code)) => (code, "").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}
