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
        DefaultBodyLimit, Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Router,
};
use entity_kernel::read_jsonl;
use entity_proto::{Event, Scene, ScenePatch, TranscriptLine};
use entity_sessions::{index, pack, project_name, FtsIndex, Index};
use entity_store::Index as StoreIndex;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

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

fn token_from_request(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(h) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(tok) = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")) {
            let t = tok.trim();
            if !t.is_empty() { return Some(t.to_string()); }
        }
    }
    query_token.map(str::trim).filter(|t| !t.is_empty()).map(String::from)
}

pub(crate) fn is_authorized(headers: &HeaderMap, query_token: Option<&str>, expected: Option<&str>) -> bool {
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
    if let Some(de) = m["draft_edit"].as_object() {
        let thing = de.get("thing").and_then(Value::as_str).unwrap_or("reply");
        let original = de.get("original").and_then(Value::as_str).unwrap_or("");
        let edited = de.get("edited").and_then(Value::as_str).unwrap_or("");
        if !edited.trim().is_empty() && edited.trim() != original.trim() {
            let _ = crate::dream::record_draft_edit(&k.data, thing, original, edited);
            return Some(k.event(&src, "you.edited", json!({"thing": thing, "original": original, "edited": edited})));
        }
    }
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
            out.push(json!({"event": ev, "replay": true}).to_string());
        }
    }
    out.extend(recent_evs.into_iter().map(|e| json!({"event": e, "replay": true}).to_string()));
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
pub(crate) struct BridgeState {
    pub(crate) mind: Arc<Mind>,
    pub(crate) tx: broadcast::Sender<String>,
    pub(crate) token: Option<String>,
    pub(crate) media: crate::media::MediaPipeline,
}

#[derive(Deserialize)]
struct AuthQuery {
    token: Option<String>,
    q: Option<String>,
    mode: Option<String>,
    kind: Option<String>,
    limit: Option<usize>,
    sql: Option<String>,
    machine: Option<String>,
    status: Option<String>,
    id: Option<String>,
    project: Option<String>,
    engine: Option<String>,
    all: Option<String>,
    budget: Option<usize>,
}

const WEB_APP_HTML: &str = include_str!("web_app.html");
const CHATS_APP_HTML: &str = include_str!("chats_app.html");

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

    let media = crate::media::MediaPipeline::new(mind.k.data.clone(), mind.k.node.clone());
    // Ensure artifact_meta is backfilled once asynchronously on startup for existing SQLite indexes.
    {
        let sqlite = mind.k.data.join("index.sqlite");
        tokio::task::spawn_blocking(move || {
            if sqlite.is_file() {
                if let Ok(ix) = StoreIndex::open(&sqlite) {
                    let _ = ix.ensure_artifact_meta_backfilled();
                }
            }
        });
    }

    let state = BridgeState { mind, tx, token, media };
    let app = Router::new()
        .route("/", get(ws_handler))
        .route("/app", get(web_app_handler))
        .route("/chats", get(chats_app_handler))
        .route("/vault", get(crate::vault::vault_app_handler))
        .route("/vault/manifest.json", get(crate::vault::vault_manifest_handler))
        .route("/vault/tokens.json", get(crate::vault::vault_tokens_handler))
        .route("/api/artifacts", get(crate::vault::api_artifacts_handler))
        .route("/api/artifacts/buckets", get(crate::vault::api_artifacts_buckets_handler))
        .route("/api/artifacts/folders", get(crate::vault::api_artifacts_folders_handler))
        .route("/api/upload/check", post(crate::vault::api_upload_check_handler))
        .route(
            "/api/upload",
            put(crate::vault::api_upload_handler)
                .post(crate::vault::api_upload_handler)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/notes",
            get(crate::vault::api_notes_get_handler).put(crate::vault::api_notes_put_handler),
        )
        .route("/api/vault/bake", post(crate::vault::api_vault_bake_handler))
        .route("/api/sessions", get(api_sessions_handler))
        .route("/api/sessions/search", get(api_sessions_search_handler))
        .route("/api/sessions/transcript", get(api_sessions_transcript_handler))
        .route("/api/sessions/pack", get(api_sessions_pack_handler))
        .route("/api/files", get(api_files_handler))
        .route("/api/live", get(api_live_handler))
        .route("/api/live/job-log", get(api_live_job_log_handler))
        .route("/blob/{hash}", get(crate::vault::blob_stream_handler))
        .route("/map", get(map_handler))
        .route("/dreams", get(dreams_handler))
        .route("/dreams/run", post(dreams_run_handler))
        .route("/desk", get(desk_get_handler))
        .route("/desk/snapshot", post(desk_post_handler).layer(DefaultBodyLimit::max(MAX_DESK_BYTES)))
        .route("/desk/media/{name}", get(desk_media_get_handler).put(desk_media_write_handler).post(desk_media_write_handler).layer(DefaultBodyLimit::max(MAX_DESK_MEDIA_BYTES)))
        .route("/workspace", get(workspace_get_handler))
        .route("/workspace/snapshot", post(workspace_post_handler))
        .route("/forage", get(forage_handler))
        .route("/forage/l0", post(forage_l0_handler))
        .route("/runs", get(runs_handler))
        .route("/delegation", get(delegation_get_handler).post(delegation_post_handler))
        .route("/ambient/diff", post(ambient_diff_handler))
        .route("/jobs", get(jobs_get_handler).post(jobs_post_handler))
        .route("/jobs/{id}/update", post(jobs_update_handler))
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
    if let Some(ws) = read_workspace(&mind.k.data) {
        let m = json!({"workspace": ws}).to_string();
        if sink.send(Message::Text(m.into())).await.is_err() { return; }
    }
    if let Some(d) = read_desk_snapshot(&mind.k.data) {
        if sink.send(Message::Text(json!({"desk": d}).to_string().into())).await.is_err() { return; }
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

pub(crate) fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" | "heif" => "image/heic",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" | "log" | "rs" | "py" | "swift" | "js" | "ts" | "toml" | "yaml" | "yml" | "csv" => "text/plain; charset=utf-8",
        "json" | "jsonl" => "application/json; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

async fn web_app_handler() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        WEB_APP_HTML,
    )
        .into_response()
}

async fn chats_app_handler() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        CHATS_APP_HTML,
    )
        .into_response()
}

async fn api_sessions_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let include_all = q.all.as_deref() == Some("1") || q.all.as_deref() == Some("true");
    let proj_filter = q.project.clone();
    let eng_filter = q.engine.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let mut ix = Index::load(&Index::path(&data));
        if ix.is_empty() {
            ix.refresh_homes(&crate::sessions::homes_for(&data, &node), entity_proto::now());
            let _ = ix.save(&Index::path(&data));
        }
        let all = ix.sessions();
        let items: Vec<Value> = all.iter()
            .filter(|s| include_all || (s.parent.is_none() && !s.headless()))
            .filter(|s| eng_filter.as_deref().is_none_or(|e| s.engine == e))
            .filter(|s| proj_filter.as_deref().is_none_or(|p| {
                let pl = p.to_lowercase();
                project_name(s.cwd.as_deref(), &s.engine).to_lowercase().contains(&pl)
            }))
            .map(|s| json!({
                "key": s.key(),
                "id": s.id,
                "engine": s.engine,
                "node": s.node,
                "project": project_name(s.cwd.as_deref(), &s.engine),
                "cwd": s.cwd,
                "title": s.title,
                "first": s.first,
                "turns": s.turns,
                "steps": s.steps,
                "last": s.last,
                "started": s.started,
                "model": s.model,
                "parent": s.parent,
            }))
            .collect();
        Ok(json!({"count": items.len(), "sessions": items}))
    }).await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn api_sessions_search_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let query = q.q.unwrap_or_default();
    let include_all = q.all.as_deref() == Some("1") || q.all.as_deref() == Some("true");
    let proj = q.project.clone();
    let eng = q.engine.clone();
    let limit = q.limit.unwrap_or(40).min(100);
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let fts = FtsIndex::open(&FtsIndex::path(&data))?;
        let hits = fts.search(&query, proj.as_deref(), eng.as_deref(), include_all, limit)?;
        Ok(json!({"hits": hits}))
    }).await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn api_sessions_transcript_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Some(id) = q.id.filter(|s| !s.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "missing id").into_response();
    };
    let limit = q.limit.unwrap_or(300).min(1000);
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = Index::load(&Index::path(&data));
        let s = ix.find(&id)?;
        let (full, lines) = index::transcript(&s)?;
        let skip = lines.len().saturating_sub(limit);
        Ok(json!({
            "session": full,
            "total_lines": lines.len(),
            "lines": &lines[skip..],
        }))
    }).await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::NOT_FOUND, json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn api_sessions_pack_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Some(id) = q.id.filter(|s| !s.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "missing id").into_response();
    };
    let budget = q.budget.unwrap_or(pack::DEFAULT_BUDGET).min(80_000);
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let ix = Index::load(&Index::path(&data));
        let s = ix.find(&id)?;
        let (full, lines) = index::transcript(&s)?;
        Ok(json!({"key": full.key(), "pack": pack::pack(&full, &lines, budget)}))
    }).await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::NOT_FOUND, json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn api_files_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let query = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(60).min(200);
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let idx = StoreIndex::open(&data.join("index.sqlite"))?;
        let filter = entity_store::query::Filter::parse(&query);
        let things = idx.query(&filter, limit)?;
        let files: Vec<Value> = things.into_iter().map(|t| {
            let path = t.r#where.first().cloned().unwrap_or_default();
            let label = Path::new(&path).file_name().and_then(|n| n.to_str()).unwrap_or(&t.hash).to_string();
            json!({
                "hash": t.hash,
                "label": label,
                "path": path,
                "kind": t.kind,
                "size": t.size,
                "time": t.time,
            })
        }).collect();
        Ok(json!({"files": files}))
    }).await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

fn read_linux_system_stats() -> Value {
    let loadavg: Vec<f64> = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|s| s.split_whitespace().take(3).filter_map(|x| x.parse::<f64>().ok()).collect())
        .unwrap_or_default();
    let uptime_s: Option<f64> = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|x| x.parse::<f64>().ok()));
    let (mut mem_total_kb, mut mem_avail_kb) = (0u64, 0u64);
    if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
        for line in mem.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                mem_total_kb = rest.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                mem_avail_kb = rest.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            }
        }
    }
    let mem_total_gb = (mem_total_kb as f64) / 1048576.0;
    let mem_avail_gb = (mem_avail_kb as f64) / 1048576.0;
    let mem_used_pct = if mem_total_kb > 0 {
        ((mem_total_kb.saturating_sub(mem_avail_kb)) as f64 / mem_total_kb as f64) * 100.0
    } else {
        0.0
    };

    // Disk usage of `/` via `df -Pk /` (portable Linux + macOS)
    let (mut disk_total_gb, mut disk_avail_gb, mut disk_used_pct) = (0.0f64, 0.0f64, 0.0f64);
    if let Ok(out) = std::process::Command::new("df").args(["-Pk", "/"]).output() {
        if out.status.success() {
            if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 5 {
                    let tot = cols[1].parse::<f64>().unwrap_or(0.0);
                    let used = cols[2].parse::<f64>().unwrap_or(0.0);
                    let avail = cols[3].parse::<f64>().unwrap_or(0.0);
                    disk_total_gb = tot / 1048576.0;
                    disk_avail_gb = avail / 1048576.0;
                    if tot > 0.0 {
                        disk_used_pct = (used / tot) * 100.0;
                    }
                }
            }
        }
    }

    let immich_up = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], 2283)),
        Duration::from_millis(150),
    )
    .is_ok();

    json!({
        "loadavg": loadavg,
        "uptime_s": uptime_s,
        "mem_total_gb": (mem_total_gb * 10.0).round() / 10.0,
        "mem_avail_gb": (mem_avail_gb * 10.0).round() / 10.0,
        "mem_used_pct": (mem_used_pct * 10.0).round() / 10.0,
        "disk_total_gb": (disk_total_gb * 10.0).round() / 10.0,
        "disk_avail_gb": (disk_avail_gb * 10.0).round() / 10.0,
        "disk_used_pct": (disk_used_pct * 10.0).round() / 10.0,
        "immich_up": immich_up,
        "immich_url": "http://100.80.164.85:2283",
    })
}

async fn api_live_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let node = st.mind.k.node.clone();
    let res = tokio::task::spawn_blocking(move || -> Value {
        let sys = read_linux_system_stats();
        let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| data.clone());

        // iCloud Photos unpack status
        let unpack_path = home.join("in/icloud-photos-export/unpack-status.json");
        let unpack: Value = std::fs::read_to_string(&unpack_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null);

        // Fleet detached jobs (~/.entity/jobs/job-*.json)
        let mut job_files: Vec<PathBuf> = std::fs::read_dir(data.join("jobs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("job-") && n.ends_with(".json"))
            })
            .collect();
        job_files.sort();
        job_files.reverse();
        let jobs: Vec<Value> = job_files
            .into_iter()
            .take(20)
            .filter_map(|p| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()))
            .collect();

        // Session index summary
        let ix = Index::load(&Index::path(&data));
        let all = ix.sessions();
        let mut by_engine: HashMap<String, usize> = HashMap::new();
        let mut by_node: HashMap<String, usize> = HashMap::new();
        let mut visible = 0usize;
        for s in &all {
            if s.parent.is_none() && !s.headless() {
                visible += 1;
                *by_engine.entry(s.engine.clone()).or_insert(0) += 1;
                *by_node.entry(s.node.clone()).or_insert(0) += 1;
            }
        }

        // Mac chat relay freshness
        let mac_relay_age_min: Option<u64> = std::fs::metadata(data.join("in/mac-home"))
            .or_else(|_| std::fs::metadata(Index::path(&data)))
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs() / 60);

        json!({
            "node": node,
            "time": entity_proto::now(),
            "system": sys,
            "unpack": unpack,
            "jobs": jobs,
            "sessions": {
                "visible": visible,
                "total": all.len(),
                "by_engine": by_engine,
                "by_node": by_node,
                "mac_relay_age_min": mac_relay_age_min,
            },
        })
    })
    .await;

    match res {
        Ok(val) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn api_live_job_log_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Some(id) = q.id.filter(|s| {
        s.starts_with("job-")
            && s.len() <= 80
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }) else {
        return (StatusCode::BAD_REQUEST, "invalid job id").into_response();
    };
    let path = st.mind.k.data.join("jobs").join(format!("{id}.log"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "(no log output yet)".into());
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(150);
    let tail = lines[skip..].join("\n");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        json!({"id": id, "log": tail}).to_string(),
    )
        .into_response()
}

async fn map_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let query = q.q.clone();
    let mode = q.mode.unwrap_or_else(|| "all".into());
    let kind_filter = q.kind.clone();
    let limit = q.limit.unwrap_or(420);
    let res = tokio::task::spawn_blocking(move || crate::map::build_map(&data, query.as_deref(), &mode, kind_filter.as_deref(), limit)).await;
    match res {
        Ok(val) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn dreams_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || crate::dream::list_dreams(&data)).await;
    match res {
        Ok(val) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            val.to_string(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn dreams_run_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match crate::dream::run_dream(st.mind.clone()).await {
        Ok(rec) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            serde_json::to_string(&rec).unwrap_or_else(|_| "{}".into()),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            json!({"error": e.to_string()}).to_string(),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------------------------
// Living Artifact Desk snapshots and media.
const MAX_DESK_BYTES: usize = 2 * 1024 * 1024;
const MAX_DESK_MEDIA_BYTES: usize = 8 * 1024 * 1024;

fn read_desk_snapshot(data: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(data.join("desk/latest.json")).ok()?).ok()
}

fn valid_desk_media_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.contains("..")
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

// Create the temporary file in the destination directory so rename is atomic. Unique names
// prevent concurrent requests from modifying one another's temporary files.
fn desk_atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent"))?;
    std::fs::create_dir_all(dir)?;
    let (tmp, mut file) = loop {
        let tmp = dir.join(format!(".desk-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file.write_all(bytes).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result
}

fn write_desk_snapshot(data: &Path, v: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(v)?;
    desk_atomic_write(&data.join("desk/latest.json"), &bytes)
}

async fn desk_get_handler(State(st): State<BridgeState>, headers: HeaderMap, Query(q): Query<AuthQuery>) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let v = tokio::task::spawn_blocking(move || read_desk_snapshot(&data)).await.ok().flatten()
        .unwrap_or_else(|| json!({"generated_at":0,"machine":"mac","status_line":"entity is working...","working":false,"live_context":{},"cards":[]}));
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

async fn desk_post_handler(State(st): State<BridgeState>, headers: HeaderMap, Query(q): Query<AuthQuery>, body: axum::body::Bytes) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    if body.len() > MAX_DESK_BYTES { return StatusCode::PAYLOAD_TOO_LARGE.into_response(); }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return (StatusCode::BAD_REQUEST, "bad json").into_response() };
    if !v.is_object() || !v.get("cards").is_some_and(Value::is_array) {
        return (StatusCode::BAD_REQUEST, "cards array required").into_response();
    }
    let data = st.mind.k.data.clone();
    let snapshot = v.clone();
    match tokio::task::spawn_blocking(move || write_desk_snapshot(&data, &snapshot)).await {
        Ok(Ok(())) => {
            let _ = st.tx.send(json!({"desk": v}).to_string());
            (StatusCode::OK, "ok").into_response()
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn desk_media_write_handler(AxumPath(name): AxumPath<String>, State(st): State<BridgeState>, headers: HeaderMap, Query(q): Query<AuthQuery>, body: axum::body::Bytes) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    if !valid_desk_media_name(&name) { return (StatusCode::BAD_REQUEST, "invalid filename").into_response(); }
    if body.len() > MAX_DESK_MEDIA_BYTES { return StatusCode::PAYLOAD_TOO_LARGE.into_response(); }
    let path = st.mind.k.data.join("desk/media").join(&name);
    match tokio::task::spawn_blocking(move || desk_atomic_write(&path, &body)).await {
        Ok(Ok(())) => (StatusCode::OK, axum::Json(json!({"url": format!("/desk/media/{name}")}))).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn desk_media_get_handler(AxumPath(name): AxumPath<String>, State(st): State<BridgeState>, headers: HeaderMap, Query(q): Query<AuthQuery>) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    if !valid_desk_media_name(&name) { return (StatusCode::BAD_REQUEST, "invalid filename").into_response(); }
    let content_type = match Path::new(&name).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp",
        "gif" => "image/gif", "svg" => "image/svg+xml", _ => "application/octet-stream",
    };
    let path = st.mind.k.data.join("desk/media").join(name);
    match tokio::task::spawn_blocking(move || std::fs::read(path)).await {
        Ok(Ok(bytes)) => (StatusCode::OK, [(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "public, max-age=3600")], bytes).into_response(),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod desk_tests {
    use super::*;
    #[test]
    fn snapshot_round_trip_and_media_names() {
        let dir = std::env::temp_dir().join(format!("entity-desk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read_desk_snapshot(&dir).is_none());
        let snapshot = json!({"generated_at": 123, "cards": [{"title": "Roe"}]});
        write_desk_snapshot(&dir, &snapshot).unwrap();
        assert_eq!(read_desk_snapshot(&dir), Some(snapshot));
        assert!(!valid_desk_media_name("../etc/passwd"));
        assert!(valid_desk_media_name("roe_cover.png"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ---------------------------------------------------------------------------------------------
// Workspace: real projects + live agent hands, pushed by each machine (`scripts/sync_workspaces.py`).
// Stored per machine under `<data>/workspace/<machine>.json`; merged on read.

const MAX_WORKSPACE_BYTES: usize = 512 * 1024;

fn valid_machine(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .then(|| s.to_string())
}

/// Merge every machine's snapshot: projects and hands sorted by recency.
pub fn read_workspace(data: &Path) -> Option<Value> {
    let dir = data.join("workspace");
    let mut projects: Vec<Value> = Vec::new();
    let mut hands: Vec<Value> = Vec::new();
    let mut inbox: Vec<Value> = Vec::new();
    let mut machines: Vec<Value> = Vec::new();
    let mut world_model: Value = Value::Null;
    let mut latest_ts: i64 = 0;
    let mut primary_machine = String::from("mac");
    for entry in std::fs::read_dir(&dir).ok()?.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") { continue; }
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let ts = v["generated_at"].as_i64().unwrap_or(0);
        if ts >= latest_ts {
            latest_ts = ts;
            if let Some(m) = v["machine"].as_str() { primary_machine = m.to_string(); }
        }
        machines.push(json!({"machine": v["machine"], "generated_at": v["generated_at"]}));
        if let Some(a) = v["projects"].as_array() { projects.extend(a.iter().cloned()); }
        if let Some(a) = v["hands"].as_array() { hands.extend(a.iter().cloned()); }
        if let Some(a) = v["inbox"].as_array() { inbox.extend(a.iter().cloned()); }
        if !v["world_model"].is_null() { world_model = v["world_model"].clone(); }
    }
    if projects.is_empty() && hands.is_empty() { return None; }
    let rank = |s: &str| match s { "needs" => 0, "working" => 1, "active" => 2, _ => 3 };
    projects.sort_by(|a, b| {
        rank(a["state"].as_str().unwrap_or("")).cmp(&rank(b["state"].as_str().unwrap_or("")))
            .then(b["updated_at"].as_i64().cmp(&a["updated_at"].as_i64()))
    });
    hands.sort_by(|a, b| b["updated_at"].as_i64().cmp(&a["updated_at"].as_i64()));
    hands.truncate(40);
    inbox.truncate(12);
    Some(json!({
        "generated_at": latest_ts,
        "machine": primary_machine,
        "machines": machines,
        "world_model": world_model,
        "projects": projects,
        "hands": hands,
        "inbox": inbox
    }))
}

/// Compact text for the mind's context: unified briefing, one line per project, top hands.
pub fn workspace_snapshot_text(data: &Path) -> Option<String> {
    let ws = read_workspace(data)?;
    let mut out = String::new();
    if let Some(b) = ws["world_model"]["briefing"].as_str() {
        out.push_str(&format!("briefing: {b}\n"));
    }
    for p in ws["projects"].as_array().into_iter().flatten().take(14) {
        out.push_str(&format!(
            "- [{}] {} ({}, {}, touched {}): {}\n",
            p["state"].as_str().unwrap_or("idle"),
            p["name"].as_str().unwrap_or("?"),
            p["path"].as_str().unwrap_or(""),
            p["machine"].as_str().unwrap_or(""),
            p["age"].as_str().unwrap_or("?"),
            p["summary"].as_str().unwrap_or("").chars().take(160).collect::<String>(),
        ));
        for l in p["open_loops"].as_array().into_iter().flatten().take(3) {
            if let Some(s) = l.as_str() { out.push_str(&format!("    · {}\n", s.chars().take(110).collect::<String>())); }
        }
    }
    out.push_str("hands (agent sessions):\n");
    for h in ws["hands"].as_array().into_iter().flatten().take(10) {
        out.push_str(&format!(
            "- {} · {} · {} · {} ago: {}\n",
            h["engine"].as_str().unwrap_or("?"),
            h["machine"].as_str().unwrap_or("?"),
            h["project_name"].as_str().unwrap_or("?"),
            h["age"].as_str().unwrap_or("?"),
            h["title"].as_str().unwrap_or("").chars().take(90).collect::<String>(),
        ));
    }
    Some(out)
}

async fn workspace_get_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let v = tokio::task::spawn_blocking(move || read_workspace(&data)).await.ok().flatten()
        .unwrap_or_else(|| json!({"machines": [], "projects": [], "hands": []}));
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], v.to_string()).into_response()
}

async fn workspace_post_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    if body.len() > MAX_WORKSPACE_BYTES { return (StatusCode::PAYLOAD_TOO_LARGE, "").into_response(); }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return (StatusCode::BAD_REQUEST, "bad json").into_response() };
    let Some(machine) = v["machine"].as_str().and_then(valid_machine) else {
        return (StatusCode::BAD_REQUEST, "machine required").into_response();
    };
    if !v["projects"].is_array() { return (StatusCode::BAD_REQUEST, "projects required").into_response(); }
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> std::io::Result<Option<Value>> {
        let dir = data.join("workspace");
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!(".{machine}.json.tmp"));
        std::fs::write(&tmp, serde_json::to_vec(&v).unwrap_or_default())?;
        std::fs::rename(&tmp, dir.join(format!("{machine}.json")))?;
        Ok(read_workspace(&data))
    }).await;
    match res {
        Ok(Ok(merged)) => {
            if let Some(m) = merged { let _ = st.tx.send(json!({"workspace": m}).to_string()); }
            (StatusCode::OK, "ok").into_response()
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    #[test]
    fn merges_and_ranks_machines() {
        let dir = std::env::temp_dir().join(format!("entity-ws-{}", std::process::id()));
        let ws = dir.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("mac.json"), json!({"machine":"mac","projects":[
            {"name":"A","state":"idle","updated_at":5},{"name":"B","state":"needs","updated_at":1}],
            "hands":[{"title":"h1","updated_at":3}]}).to_string()).unwrap();
        std::fs::write(ws.join("backdesk.json"), json!({"machine":"backdesk","projects":[
            {"name":"C","state":"working","updated_at":9}],"hands":[{"title":"h2","updated_at":7}]}).to_string()).unwrap();
        let v = read_workspace(&dir).unwrap();
        let names: Vec<&str> = v["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["B", "C", "A"]);
        assert_eq!(v["hands"][0]["title"], "h2");
        assert!(workspace_snapshot_text(&dir).unwrap().contains("[needs] B"));
        assert_eq!(valid_machine("../etc"), None);
        assert_eq!(valid_machine("mac-1").as_deref(), Some("mac-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------------------------
// Bitter-Lesson Foraging (L0/L1/L2), AMS Runs, Graduated Delegation, and Ambient Diff Intake

async fn forage_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    if let Some(sql) = q.sql.clone().filter(|s| !s.trim().is_empty()) {
        let res = tokio::task::spawn_blocking(move || crate::forage::query_sql(&data, &sql)).await;
        return match res {
            Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
            Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"error": e.to_string()}).to_string()).into_response(),
            Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
        };
    }
    let query = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(16);
    let res = tokio::task::spawn_blocking(move || crate::forage::search(&data, &query, limit)).await;
    match res {
        Ok(val) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn forage_l0_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        if v["action"].as_str() == Some("sweep") {
            let n = crate::forage::sweep_stale(&data)?;
            return Ok(json!({"swept": n}));
        }
        if v["action"].as_str() == Some("invalidate") {
            let key = v["key"].as_str().unwrap_or("");
            let reason = v["reason"].as_str().unwrap_or("invalidated");
            let n = crate::forage::l0_invalidate(&data, key, reason)?;
            return Ok(json!({"invalidated": n}));
        }
        let key = v["key"].as_str().unwrap_or("");
        let val = v["value"].as_str().unwrap_or("");
        let src = v["source"].as_str().unwrap_or("api");
        let ttl = v["ttl_hours"].as_i64();
        let fact = crate::forage::l0_set(&data, key, val, src, ttl)?;
        Ok(serde_json::to_value(fact)?)
    })
    .await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn runs_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let limit = q.limit.unwrap_or(20);
    let res = tokio::task::spawn_blocking(move || crate::ams::list_runs(&data, limit)).await;
    match res {
        Ok(runs) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"runs": runs}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn delegation_get_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || crate::ams::list_delegations(&data)).await;
    match res {
        Ok(rules) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"rules": rules}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn delegation_post_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        if v["action"].as_str() == Some("delete") {
            let deleted = crate::ams::delete_delegation(&data, v["id"].as_str().unwrap_or(""))?;
            return Ok(json!({"deleted": deleted}));
        }
        let rule = crate::ams::upsert_delegation(
            &data,
            v["id"].as_str(),
            v["rule"].as_str().unwrap_or(""),
            v["scope"].as_str().unwrap_or(""),
            v["auto"].as_bool().unwrap_or(true),
        )?;
        Ok(serde_json::to_value(rule)?)
    })
    .await;
    match res {
        Ok(Ok(val)) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], val.to_string()).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn ambient_diff_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let source = v["source"].as_str().unwrap_or("ambient").to_string();
    let ev = st.mind.k.event(&source, "ambient.diff", v);
    let id = ev.id.clone();
    let _ = st.mind.k.emit(ev);
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"ok": true, "event_id": id}).to_string()).into_response()
}

async fn jobs_get_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let data = st.mind.k.data.clone();
    let machine = q.machine.clone();
    let status = q.status.clone();
    let limit = q.limit.unwrap_or(25);
    let res = tokio::task::spawn_blocking(move || crate::jobs::list_jobs(&data, machine.as_deref(), status.as_deref(), limit)).await;
    match res {
        Ok(jobs) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"jobs": jobs}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn jobs_post_handler(
    State(st): State<BridgeState>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let data = st.mind.k.data.clone();
    let res = tokio::task::spawn_blocking(move || {
        crate::jobs::create_job(
            &data,
            v["machine"].as_str().unwrap_or("mac"),
            v["project_id"].as_str().unwrap_or(""),
            v["project_name"].as_str().unwrap_or(""),
            v["cwd"].as_str().unwrap_or("~/Documents"),
            v["engine"].as_str().unwrap_or("auto"),
            v["brief"].as_str().unwrap_or(""),
        )
    })
    .await;
    match res {
        Ok(Ok(job)) => {
            let jv = serde_json::to_value(&job).unwrap_or_default();
            let _ = st.tx.send(json!({"job": jv}).to_string());
            let _ = st.mind.k.emit(st.mind.k.event("bridge", "job.queued", jv.clone()));
            (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], jv.to_string()).into_response()
        }
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}

async fn jobs_update_handler(
    State(st): State<BridgeState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !is_authorized(&headers, q.token.as_deref(), st.token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    let data = st.mind.k.data.clone();
    let id_clone = id.clone();
    let v_clone = v.clone();
    let res = tokio::task::spawn_blocking(move || crate::jobs::update_job(&data, &id_clone, &v_clone)).await;
    match res {
        Ok(Ok(job)) => {
            let jv = serde_json::to_value(&job).unwrap_or_default();
            let _ = st.tx.send(json!({"job": jv}).to_string());
            if matches!(job.status.as_str(), "done" | "failed") {
                let _ = st.mind.k.emit(st.mind.k.event("executor", "job.done", jv.clone()));
            }
            (StatusCode::OK, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], jv.to_string()).into_response()
        }
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], json!({"error": e.to_string()}).to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }
}
