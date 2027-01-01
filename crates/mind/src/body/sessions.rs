//! Agent sessions as part of the body (on by default; `--no-sessions` turns it off).
//!
//! - Watch: every `every`, refresh this node's session index (only changed files are read) and
//!   emit `session.seen` for each session that is new or changed status (on the very first pass,
//!   only the live ones: running, waiting, limited). Body = the Session + its Thing.
//! - Drive: a `session.continue` event (from the shell, the CLI, or a phone node over the wire)
//!   whose `node` is this node (or names a session found here) runs the handoff here:
//!   `{"session": "<id or engine:id>", "engine": "codex,agy", "text": "…", "node": "backdesk"}`.
//!   Steering a session = continue it on its own engine.
use crate::sessions::{handoff, homes_for, Handoff};
use entity_kernel::Kernel;
use entity_proto::{Event, SessionStatus};
use entity_sessions::{index, FtsIndex, Index};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn is_internal_session(s: &entity_proto::Session) -> bool {
    if s.parent.is_some() || s.headless() {
        return true;
    }
    s.cwd.as_deref().is_some_and(|c| {
        let t = c.trim_end_matches('/');
        t.ends_with("/.entity") || t.ends_with("/.entity/work")
    })
}

pub async fn run(k: Arc<Kernel>, every: Duration) {
    let path = Index::path(&k.data);
    let mut ix = Index::load(&path);
    let mut first = ix.is_empty();
    let mut last_emitted: HashMap<String, (SessionStatus, u64, Option<String>)> = HashMap::new();
    let rx = k.subscribe();
    tokio::spawn(drive(k.clone(), rx));
    loop {
        let node = k.node.clone();
        let data = k.data.clone();
        let p = path.clone();
        let res = tokio::task::spawn_blocking(move || {
            let changed = ix.refresh_homes(&homes_for(&data, &node), entity_proto::now());
            let _ = ix.save(&p);
            if let Ok(mut fts) = FtsIndex::open(&FtsIndex::path(&data)) {
                let _ = fts.sync(&ix.sessions());
            }
            (ix, changed)
        }).await;
        let Ok((back, changed)) = res else { eprintln!("entity: sessions refresh panicked"); return };
        ix = back;
        let mut n = 0;
        for s in changed {
            if is_internal_session(&s) { continue; }
            if first && s.status == SessionStatus::Done { continue; }
            let sig = (s.status, s.turns, s.title.clone());
            if last_emitted.get(&s.key()) == Some(&sig) { continue; }
            last_emitted.insert(s.key(), sig);
            n += 1;
            let _ = k.emit(k.event("sessions", "session.seen", json!({"session": s, "thing": s.thing()})));
        }
        if first { eprintln!("entity: sessions: {} found, {n} live", ix.sessions().len()); }
        first = false;
        tokio::time::sleep(every).await;
    }
}

/// Run `session.continue` requests meant for this node.
async fn drive(k: Arc<Kernel>, mut rx: entity_kernel::Receiver<Event>) {
    loop {
        let ev = match rx.recv().await {
            Ok(ev) => ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        };
        if ev.kind != "session.continue" { continue; }
        let b = &ev.body;
        if b["node"].as_str().is_some_and(|n| n != k.node) { continue; }
        let Some(q) = b["session"].as_str().map(String::from) else { continue };
        let ix = Index::load(&Index::path(&k.data));
        let Ok(s) = ix.find(&q) else {
            if b["node"].is_string() { let _ = k.emit(k.event("sessions", "session.continued", json!({"from": q, "ok": false, "error": "no such session on this node"}))); }
            continue;
        };
        let req = Handoff {
            engines: b["engine"].as_str().unwrap_or("claude,codex,agy").split(',').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect(),
            text: b["text"].as_str().map(String::from),
            native: b["native"] == true,
            ..Default::default()
        };
        let k2 = k.clone();
        tokio::spawn(async move {
            let Ok((full, lines)) = tokio::task::spawn_blocking(move || index::transcript(&s)).await.unwrap_or_else(|e| Err(anyhow::anyhow!("{e}"))) else { return };
            let emit = { let k = k2.clone(); move |e: Event| { let _ = k.emit(e); } };
            if let Err(e) = handoff(&k2.data, &k2.node, &full, &lines, &req, &entity_engines::by_name, &emit, &mut |_| {}).await {
                eprintln!("entity: session.continue {}: {e}", full.key());
            }
        });
    }
}
