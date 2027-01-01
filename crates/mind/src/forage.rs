//! Bitter-Lesson `L0 / L1 / L2` memory engine (after Arjun Kumar's *The Bitter Lesson for Agent Memory*
//! and Truffle's stale-insight sweep):
//! - L2 (Immutable Event Log): `events.jsonl` incrementally mirrored into `forage.sqlite` (`events_raw` + FTS5)
//!   with zero lossy upfront compression.
//! - L1 (High-Scent Index): BM25 FTS5 search across raw events + `StoreIndex` (all indexed files) + read-only
//!   SQL epistemic foraging (`SELECT` / `WITH` only).
//! - L0 (Hot Cache): Materialized key/value facts with source-event provenance, TTL, and explicit invalidation.
use entity_store::Index as StoreIndex;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

const MAX_SQL_ROWS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct L0Fact {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub source: String,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated_by: Option<String>,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

fn open_rw(data: &Path) -> anyhow::Result<Connection> {
    let db = data.join("forage.sqlite");
    let conn = Connection::open(db)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS events_raw (
             id TEXT PRIMARY KEY,
             ts TEXT NOT NULL,
             node TEXT NOT NULL,
             source TEXT NOT NULL,
             kind TEXT NOT NULL,
             body TEXT NOT NULL
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(
             id UNINDEXED,
             ts UNINDEXED,
             kind,
             source,
             body,
             tokenize='porter unicode61'
         );
         CREATE TABLE IF NOT EXISTS media_vectors (
             hash TEXT PRIMARY KEY,
             kind TEXT NOT NULL,
             name TEXT NOT NULL,
             provenance_w REAL NOT NULL,
             dims INTEGER NOT NULL,
             vec BLOB NOT NULL,
             updated_at INTEGER NOT NULL
         );",
    )?;
    Ok(conn)
}

/// Incrementally tail all `events/*.jsonl` (plus optional `events.jsonl`) into `forage.sqlite`
/// using per-file saved byte offsets — lossless L2 indexing across every synced node (`backdesk`, `book`, etc.).
pub fn sync_log_index(data: &Path) -> anyhow::Result<usize> {
    let conn = open_rw(data)?;
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    let ev_dir = data.join("events");
    if let Ok(entries) = std::fs::read_dir(&ev_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    files.push((format!("events/{name}"), p));
                }
            }
        }
    }
    let root_log = data.join("events.jsonl");
    if root_log.is_file() {
        files.push(("events.jsonl".into(), root_log));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut total_added = 0usize;
    for (key_name, log_path) in files {
        let Ok(meta_fs) = std::fs::metadata(&log_path) else { continue };
        let file_len = meta_fs.len();
        let meta_key = format!("offset:{key_name}");
        let saved_off: u64 = conn
            .query_row("SELECT v FROM meta WHERE k=?1", params![meta_key], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let start_off = if saved_off > file_len { 0 } else { saved_off };
        if start_off == file_len {
            continue;
        }

        let mut f = File::open(&log_path)?;
        f.seek(SeekFrom::Start(start_off))?;
        let mut reader = BufReader::new(f);
        let mut offset = start_off;
        let mut line = String::new();

        let tx = conn.unchecked_transaction()?;
        {
            let mut ins_raw = tx.prepare_cached(
                "INSERT OR IGNORE INTO events_raw(id, ts, node, source, kind, body) VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            let mut ins_fts = tx.prepare_cached(
                "INSERT INTO events_fts(id, ts, kind, source, body) VALUES (?1,?2,?3,?4,?5)",
            )?;
            loop {
                line.clear();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    break;
                }
                if !line.ends_with('\n') && offset + (n as u64) < file_len {
                    break;
                }
                offset += n as u64;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else { continue };
                let id = v["id"].as_str().unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let ts = v["time"].as_str().unwrap_or("");
                let node = v["node"].as_str().unwrap_or("");
                let source = v["source"].as_str().unwrap_or("");
                let kind = v["kind"].as_str().unwrap_or("");
                let body = match &v["body"] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let inserted = ins_raw.execute(params![id, ts, node, source, kind, body])?;
                if inserted > 0 {
                    let _ = ins_fts.execute(params![id, ts, kind, source, body]);
                    total_added += 1;
                }
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta(k, v) VALUES (?1, ?2)",
            params![meta_key, offset.to_string()],
        )?;
        tx.commit()?;
    }
    Ok(total_added)
}

fn sanitize_fts_with(q: &str, joiner: &str) -> Option<String> {
    let terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|s| s.len() >= 2)
        .take(8)
        .map(|s| format!("\"{}\"", s.replace('"', "")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(joiner))
}

fn fts_candidates(q: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(and_q) = sanitize_fts_with(q, " AND ") {
        out.push(and_q);
    }
    if let Some(or_q) = sanitize_fts_with(q, " OR ") {
        if out.first().map(String::as_str) != Some(or_q.as_str()) {
            out.push(or_q);
        }
    }
    out
}

/// L1 High-Scent Search across L0 active facts, L2 immutable event log (FTS5), and StoreIndex files.
pub fn search(data: &Path, query: &str, limit: usize) -> Value {
    let _ = sync_log_index(data);
    let limit = limit.clamp(1, 50);
    let mut events_out: Vec<Value> = Vec::new();
    let mut total_events: i64 = 0;

    if let Ok(conn) = open_rw(data) {
        total_events = conn
            .query_row("SELECT count(*) FROM events_raw", [], |r| r.get(0))
            .unwrap_or(0);
        for fts_q in fts_candidates(query) {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, ts, kind, source, snippet(events_fts, 4, '[', ']', '…', 20)
                 FROM events_fts WHERE events_fts MATCH ?1 ORDER BY bm25(events_fts), ts DESC LIMIT ?2",
            ) {
                if let Ok(rows) = stmt.query_map(params![fts_q, limit as i64], |r| {
                    Ok(json!({
                        "ref": format!("event:{}", r.get::<_, String>(0)?),
                        "id": r.get::<_, String>(0)?,
                        "ts": r.get::<_, String>(1)?,
                        "kind": r.get::<_, String>(2)?,
                        "source": r.get::<_, String>(3)?,
                        "snippet": r.get::<_, String>(4)?,
                    }))
                }) {
                    for row in rows.flatten() {
                        events_out.push(row);
                    }
                }
            }
            if !events_out.is_empty() {
                break;
            }
        }
    }

    let mut files_out: Vec<Value> = Vec::new();
    if let Ok(idx) = StoreIndex::open(&data.join("index.sqlite")) {
        let terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.len() >= 2)
            .take(6)
            .map(|s| s.to_lowercase())
            .collect();
        if !terms.is_empty() {
            if let Ok(hits) = idx.fts_search(&terms, limit.min(20)) {
                for (hash, kind, path, name, snippet) in hits {
                    files_out.push(json!({
                        "ref": format!("hash:{hash}"),
                        "hash": hash,
                        "kind": kind,
                        "name": name,
                        "path": path,
                        "snippet": snippet,
                    }));
                }
            }
        }
    }

    let low = query.to_lowercase();
    let facts_out: Vec<L0Fact> = l0_active(data)
        .into_iter()
        .filter(|f| low.is_empty() || f.key.to_lowercase().contains(&low) || f.value.to_lowercase().contains(&low))
        .collect();

    json!({
        "query": query,
        "l2_total_events": total_events,
        "l0_facts": facts_out,
        "events": events_out,
        "files": files_out,
    })
}

/// Read-only SQL epistemic foraging over `events_raw` / `events_fts`.
pub fn query_sql(data: &Path, sql: &str) -> anyhow::Result<Value> {
    let trimmed = sql.trim();
    let head = trimmed.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if !matches!(head.as_str(), "SELECT" | "WITH" | "EXPLAIN") {
        anyhow::bail!("read-only SQL foraging accepts SELECT / WITH / EXPLAIN only");
    }
    let upper = trimmed.to_ascii_uppercase();
    for bad in ["INSERT ", "UPDATE ", "DELETE ", "DROP ", "ALTER ", "ATTACH ", "DETACH ", "PRAGMA ", "VACUUM", "CREATE ", "REPLACE "] {
        if upper.contains(bad) {
            anyhow::bail!("mutating SQL clause rejected: {}", bad.trim());
        }
    }
    let _ = sync_log_index(data);
    let conn = Connection::open_with_flags(data.join("forage.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(trimmed)?;
    let cols: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let mut rows_out: Vec<Vec<Value>> = Vec::new();
    let mut truncated = false;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if rows_out.len() >= MAX_SQL_ROWS {
            truncated = true;
            break;
        }
        let mut row = Vec::with_capacity(cols.len());
        for i in 0..cols.len() {
            let v = match r.get_ref(i)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(n) => json!(n),
                rusqlite::types::ValueRef::Real(x) => json!(x),
                rusqlite::types::ValueRef::Text(b) => json!(String::from_utf8_lossy(b)),
                rusqlite::types::ValueRef::Blob(b) => json!(format!("<blob {}B>", b.len())),
            };
            row.push(v);
        }
        rows_out.push(row);
    }
    Ok(json!({ "columns": cols, "rows": rows_out, "count": rows_out.len(), "truncated": truncated }))
}

// --- L0 Hot Cache with Source Provenance & Stale Invalidation ---

pub fn l0_all(data: &Path) -> Vec<L0Fact> {
    let p = data.join("l0_cache.json");
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn l0_active(data: &Path) -> Vec<L0Fact> {
    let now = now_unix();
    l0_all(data)
        .into_iter()
        .filter(|f| f.invalidated_by.is_none() && f.expires_at.is_none_or(|e| e > now))
        .collect()
}

fn save_l0(data: &Path, facts: &[L0Fact]) -> anyhow::Result<()> {
    let tmp = data.join(".l0_cache.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(facts)?)?;
    std::fs::rename(tmp, data.join("l0_cache.json"))?;
    Ok(())
}

pub fn l0_set(data: &Path, key: &str, value: &str, source: &str, ttl_hours: Option<i64>) -> anyhow::Result<L0Fact> {
    let key = key.trim();
    if key.is_empty() {
        anyhow::bail!("empty L0 fact key");
    }
    let now = now_unix();
    let mut facts = l0_all(data);
    for f in &mut facts {
        if f.key.eq_ignore_ascii_case(key) && f.invalidated_by.is_none() {
            f.invalidated_by = Some(format!("superseded@{now}"));
        }
    }
    let fact = L0Fact {
        key: key.to_string(),
        value: value.trim().to_string(),
        source: source.trim().to_string(),
        updated_at: now,
        expires_at: ttl_hours.filter(|h| *h > 0).map(|h| now + h * 3600),
        invalidated_by: None,
    };
    facts.push(fact.clone());
    // Keep last 200 entries (audit trail of superseded facts included)
    if facts.len() > 200 {
        let drop = facts.len() - 200;
        facts.drain(0..drop);
    }
    save_l0(data, &facts)?;
    Ok(fact)
}

pub fn l0_invalidate(data: &Path, key: &str, reason: &str) -> anyhow::Result<usize> {
    let mut facts = l0_all(data);
    let mut count = 0;
    for f in &mut facts {
        if f.key.eq_ignore_ascii_case(key.trim()) && f.invalidated_by.is_none() {
            f.invalidated_by = Some(if reason.trim().is_empty() { "invalidated".into() } else { reason.trim().into() });
            count += 1;
        }
    }
    if count > 0 {
        save_l0(data, &facts)?;
    }
    Ok(count)
}

/// Remove expired L0 facts and compact old invalidated entries older than 30 days.
pub fn sweep_stale(data: &Path) -> anyhow::Result<usize> {
    let now = now_unix();
    let mut facts = l0_all(data);
    let before = facts.len();
    for f in &mut facts {
        if f.invalidated_by.is_none() && f.expires_at.is_some_and(|e| e <= now) {
            f.invalidated_by = Some("expired".into());
        }
    }
    facts.retain(|f| f.invalidated_by.is_none() || (now - f.updated_at) < 30 * 86400);
    let removed = before.saturating_sub(facts.len());
    save_l0(data, &facts)?;
    Ok(removed)
}

/// Compact `<l0>` block injected into the Mind's live context (zero-hop hot facts with provenance).
pub fn l0_prompt_block(data: &Path) -> Option<String> {
    let active = l0_active(data);
    if active.is_empty() {
        return None;
    }
    let lines: Vec<String> = active
        .iter()
        .rev()
        .take(20)
        .map(|f| {
            if f.source.is_empty() {
                format!("- {}: {}", f.key, f.value)
            } else {
                format!("- {}: {} [{}]", f.key, f.value, f.source)
            }
        })
        .collect();
    Some(lines.join("\n"))
}

/// High-scent L1 event pointers for a user query (supplements `memory::recall`).
pub fn event_scent_for(data: &Path, query: &str) -> Option<String> {
    let _ = sync_log_index(data);
    let candidates = fts_candidates(query);
    if candidates.is_empty() {
        return None;
    }
    let conn = open_rw(data).ok()?;
    let mut stmt = conn
        .prepare(
            "SELECT id, ts, kind, snippet(events_fts, 4, '[', ']', '…', 16)
             FROM events_fts WHERE events_fts MATCH ?1 AND kind NOT IN ('scene.set','scene.patch','mind.thinking','mind.done')
             ORDER BY bm25(events_fts), ts DESC LIMIT 6",
        )
        .ok()?;
    for fts_q in candidates {
        let rows: Vec<String> = stmt
            .query_map(params![fts_q], |r| {
                Ok(format!(
                    "- [event:{} {} {}] {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?.chars().take(16).collect::<String>(),
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .ok()?
            .flatten()
            .collect();
        if !rows.is_empty() {
            return Some(rows.join("\n"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_forage_sql_and_l0_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("events.jsonl");
        std::fs::write(
            &log,
            concat!(
                r#"{"id":"e1","time":"2026-12-05T10:00:00Z","node":"backdesk","source":"you","kind":"you.said","body":{"text":"Dad oncology appointment moved to Tuesday 2pm"}}"#, "\n",
                r#"{"id":"e2","time":"2026-12-05T11:00:00Z","node":"backdesk","source":"mind","kind":"mind.said","body":{"text":"Noted Tuesday 2pm for Dad oncology."}}"#, "\n"
            ),
        )
        .unwrap();

        assert_eq!(sync_log_index(dir.path()).unwrap(), 2);
        assert_eq!(sync_log_index(dir.path()).unwrap(), 0); // idempotent

        let hit = search(dir.path(), "oncology Tuesday", 10);
        assert_eq!(hit["l2_total_events"], 2);
        assert!(!hit["events"].as_array().unwrap().is_empty());

        let sql_res = query_sql(dir.path(), "SELECT id, kind FROM events_raw ORDER BY id").unwrap();
        assert_eq!(sql_res["count"], 2);
        assert!(query_sql(dir.path(), "DROP TABLE events_raw").is_err());

        l0_set(dir.path(), "dad_appt", "Monday 10am", "event:e0", None).unwrap();
        l0_set(dir.path(), "dad_appt", "Tuesday 2pm", "event:e1", None).unwrap();
        let active = l0_active(dir.path());
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].value, "Tuesday 2pm");
        assert_eq!(l0_invalidate(dir.path(), "dad_appt", "completed").unwrap(), 1);
        assert!(l0_active(dir.path()).is_empty());
    }
}
