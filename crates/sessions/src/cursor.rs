//! Cursor (IDE): every chat lives in one SQLite key-value table, `cursorDiskKV` in
//! `…/Cursor/User/globalStorage/state.vscdb`: `composerData:<id>` (name, createdAt, lastUpdatedAt,
//! status, `fullConversationHeadersOnly` = ordered bubble ids) and `bubbleId:<composer>:<bubble>`
//! (`type` 1 = owner, 2 = model, `text`). The database can be many GB and Cursor may be writing to
//! it, so it is opened read-only and `immutable` (no locks taken, nothing written, no WAL replay).
//! Its token counts are known to be 0, so usage is not read.
use crate::{seen, step, time};
use entity_proto::{LineType, Session, TranscriptLine};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The Cursor databases under a home dir (macOS and Linux layouts).
pub fn dbs(home: &Path) -> Vec<PathBuf> {
    ["Library/Application Support/Cursor/User/globalStorage/state.vscdb", ".config/Cursor/User/globalStorage/state.vscdb"]
        .iter().map(|p| home.join(p)).filter(|p| p.is_file()).collect()
}

/// Open an SQLite file read-only, without locks (safe on a file another program is using).
pub fn ro(path: &Path) -> anyhow::Result<Connection> {
    let uri = format!("file:{}?mode=ro&immutable=1", path.display().to_string().replace('?', "%3f").replace('#', "%23"));
    Ok(Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)?)
}

/// Open an SQLite file read-only while still seeing live WAL changes; falls back to `immutable=1`
/// if the directory is read-only or shm cannot be mapped.
pub fn ro_live(path: &Path) -> anyhow::Result<Connection> {
    let escaped = path.display().to_string().replace('?', "%3f").replace('#', "%23");
    let uri = format!("file:{escaped}?mode=ro");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    match Connection::open_with_flags(&uri, flags) {
        Ok(c) => {
            let _ = c.busy_timeout(std::time::Duration::from_millis(500));
            Ok(c)
        }
        Err(_) => ro(path),
    }
}

fn rows(c: &Connection, lo: &str, hi: &str) -> anyhow::Result<Vec<(String, Value)>> {
    let mut q = c.prepare("select key, cast(value as text) from cursorDiskKV where key >= ?1 and key < ?2")?;
    let it = q.query_map([lo, hi], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
    Ok(it.flatten().filter_map(|(k, v)| Some((k, serde_json::from_str(&v?).ok()?))).collect())
}

/// Every chat in one database. `path` of each is `<db>#<composerId>`.
pub fn sessions(db: &Path, node: &str) -> anyhow::Result<Vec<Session>> {
    let c = ro(db)?;
    let mut out = vec![];
    for (_, v) in rows(&c, "composerData:", "composerData;")? {
        let Some(id) = v["composerId"].as_str() else { continue };
        let n = v["fullConversationHeadersOnly"].as_array().map_or(0, Vec::len) as u64;
        if n == 0 { continue; } // never used
        let mut s = Session { id: id.into(), engine: "cursor".into(), node: node.into(), path: format!("{}#{id}", db.display()), ..Default::default() };
        s.title = v["name"].as_str().filter(|t| !t.is_empty()).map(String::from);
        seen(&mut s, time(&v["createdAt"]));
        seen(&mut s, time(&v["lastUpdatedAt"]));
        s.steps = n;
        s.turns = v["fullConversationHeadersOnly"].as_array().map_or(0, |a| a.iter().filter(|h| h["type"] == 1).count()) as u64;
        s.open = v["status"] == "generating";
        out.push(s);
    }
    Ok(out)
}

/// One chat's steps, in order.
pub fn transcript(db: &Path, s: &mut Session) -> anyhow::Result<Vec<TranscriptLine>> {
    let c = ro(db)?;
    let id = s.id.clone();
    let lo = format!("bubbleId:{id}:");
    let hi = format!("bubbleId:{id};");
    let bubbles: std::collections::HashMap<String, Value> = rows(&c, &lo, &hi)?.into_iter().map(|(k, v)| (k[lo.len()..].to_string(), v)).collect();
    let order: Vec<String> = rows(&c, &format!("composerData:{id}"), &format!("composerData:{id}\u{1}"))?.first()
        .and_then(|(_, v)| v["fullConversationHeadersOnly"].as_array().cloned()).unwrap_or_default()
        .iter().filter_map(|h| h["bubbleId"].as_str().map(String::from)).collect();
    let mut out = vec![];
    for b in order.iter().filter_map(|id| bubbles.get(id)) {
        let text = b["text"].as_str().unwrap_or_default();
        let t = time(&b["createdAt"]);
        if b["type"] == 1 {
            crate::prompt(s, text);
            out.push(step(s, t, LineType::User, json!(text)));
        } else {
            if !text.is_empty() { out.push(step(s, t, LineType::Text, json!(text))); }
            let tool = &b["toolFormerData"];
            if tool.is_object() { out.push(step(s, t, LineType::ToolCall, json!({"id": tool["toolCallId"], "name": tool["name"], "input": tool["rawArgs"]}))); }
        }
    }
    Ok(out)
}
