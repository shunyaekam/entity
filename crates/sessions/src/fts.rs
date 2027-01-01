//! Fast SQLite FTS5 search index over every session across all engines (throwaway cache at
//! `<entity data>/sessions/search.sqlite`). Incrementally indexes only sessions whose activity
//! changed, so queries stay sub-10ms even across thousands of sessions.
use crate::{index, text_of};
use entity_proto::{LineType, Session};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct FtsHit {
    pub session_key: String,
    pub engine: String,
    pub node: String,
    pub project: String,
    pub title: String,
    pub cwd: Option<String>,
    pub role: String,
    pub step_time: String,
    pub snippet: String,
}

/// Derive a clean project name from a session's working directory (e.g. `Documents/Redshift Curvature Theory` -> `Redshift Curvature Theory`).
pub fn project_name(cwd: Option<&str>, engine: &str) -> String {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return if engine == "hermes" { "Hermes".into() } else { "General".into() };
    };
    let clean = raw.trim_end_matches('/');
    if clean.is_empty() || clean == "/" {
        return "System".into();
    }
    let lower = clean.to_lowercase();
    if lower.contains("/.t3/scratch") || lower.contains("/private/tmp/") || lower.starts_with("/tmp/") {
        return "Scratch".into();
    }
    if lower.ends_with("/.entity") || lower.contains("/entity-dev") || lower.contains("/worktrees/entity") {
        return "Entity".into();
    }
    let base = Path::new(clean).file_name().and_then(|n| n.to_str()).unwrap_or(clean);
    if base.eq_ignore_ascii_case("entity") {
        return "Entity".into();
    }
    base.to_string()
}

pub struct FtsIndex {
    con: Connection,
}

impl FtsIndex {
    pub fn path(data: &Path) -> PathBuf { data.join("sessions/search.sqlite") }

    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(p) = path.parent() { std::fs::create_dir_all(p)?; }
        let con = Connection::open(path)?;
        con.busy_timeout(std::time::Duration::from_millis(2000))?;
        con.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS meta (
                 session_key TEXT PRIMARY KEY,
                 last_ts INTEGER NOT NULL,
                 steps INTEGER NOT NULL,
                 turns INTEGER NOT NULL,
                 engine TEXT NOT NULL,
                 node TEXT NOT NULL,
                 project TEXT NOT NULL,
                 title TEXT NOT NULL,
                 cwd TEXT NOT NULL,
                 is_subagent INTEGER NOT NULL,
                 headless INTEGER NOT NULL
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS steps_fts USING fts5(
                 session_key UNINDEXED,
                 engine UNINDEXED,
                 node UNINDEXED,
                 project,
                 title,
                 cwd,
                 role UNINDEXED,
                 step_time UNINDEXED,
                 text,
                 tokenize = 'unicode61 remove_diacritics 2'
             );",
        )?;
        Ok(Self { con })
    }

    /// Incrementally sync `sessions` into FTS5. Returns the number of sessions re-indexed.
    pub fn sync(&mut self, sessions: &[Session]) -> anyhow::Result<usize> {
        let mut existing: HashMap<String, (i64, i64, i64)> = HashMap::new();
        {
            let mut q = self.con.prepare("SELECT session_key, last_ts, steps, turns FROM meta")?;
            let rows = q.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
            })?;
            for (k, lt, st, tu) in rows.flatten() {
                existing.insert(k, (lt, st, tu));
            }
        }

        let live_keys: HashSet<String> = sessions.iter().map(Session::key).collect();
        let mut reindexed = 0usize;

        let tx = self.con.transaction()?;
        for old_key in existing.keys() {
            if !live_keys.contains(old_key) {
                tx.execute("DELETE FROM meta WHERE session_key = ?1", [old_key])?;
                tx.execute("DELETE FROM steps_fts WHERE session_key = ?1", [old_key])?;
            }
        }

        for s in sessions {
            let key = s.key();
            let last_ts = s.last.map(|t| t.timestamp()).unwrap_or(0);
            let steps = s.steps as i64;
            let turns = s.turns as i64;
            if existing.get(&key) == Some(&(last_ts, steps, turns)) {
                continue;
            }
            let project = project_name(s.cwd.as_deref(), &s.engine);
            let title = s.title.as_deref().or(s.first.as_deref()).unwrap_or("").to_string();
            let cwd = s.cwd.as_deref().unwrap_or("").to_string();
            let is_sub = i64::from(s.parent.is_some());
            let headless = i64::from(s.headless());

            tx.execute("DELETE FROM steps_fts WHERE session_key = ?1", [&key])?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (session_key, last_ts, steps, turns, engine, node, project, title, cwd, is_subagent, headless) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![key, last_ts, steps, turns, s.engine, s.node, project, title, cwd, is_sub, headless],
            )?;

            // Always index the session metadata row so title/project/cwd queries match even if transcript is empty.
            let meta_text = format!("{title} {project} {cwd} {}", s.first.as_deref().unwrap_or(""));
            let meta_time = s.last.map(|t| t.to_rfc3339()).unwrap_or_default();
            tx.execute(
                "INSERT INTO steps_fts (session_key, engine, node, project, title, cwd, role, step_time, text) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'meta', ?7, ?8)",
                params![key, s.engine, s.node, project, title, cwd, meta_time, meta_text],
            )?;

            if let Ok((_, lines)) = index::transcript(s) {
                for l in lines {
                    let role = match l.r#type {
                        LineType::User => "user",
                        LineType::Text => "assistant",
                        LineType::ToolCall => "tool",
                        LineType::ToolResult => continue,
                        _ => continue,
                    };
                    let txt = text_of(&l);
                    let trimmed = txt.trim();
                    if trimmed.is_empty() { continue; }
                    let clipped = crate::clip(trimmed, 8000);
                    tx.execute(
                        "INSERT INTO steps_fts (session_key, engine, node, project, title, cwd, role, step_time, text) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![key, s.engine, s.node, project, title, cwd, role, l.time.to_rfc3339(), clipped],
                    )?;
                }
            }
            reindexed += 1;
        }
        tx.commit()?;
        Ok(reindexed)
    }

    /// Build a safe FTS5 MATCH query from user words (quoted terms ANDed together).
    fn match_expr(query: &str) -> Option<String> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-'))
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{}\"*", w.replace('"', "")))
            .collect();
        (!terms.is_empty()).then(|| terms.join(" "))
    }

    pub fn search(
        &self,
        query: &str,
        project: Option<&str>,
        engine: Option<&str>,
        include_all: bool,
        limit: usize,
    ) -> anyhow::Result<Vec<FtsHit>> {
        let Some(expr) = Self::match_expr(query) else { return Ok(vec![]) };
        let sql = "SELECT f.session_key, f.engine, f.node, f.project, f.title, f.cwd, f.role, f.step_time, \
                          snippet(steps_fts, 8, '', '', '…', 24) \
                   FROM steps_fts f \
                   JOIN meta m ON m.session_key = f.session_key \
                   WHERE steps_fts MATCH ?1 \
                     AND (?2 IS NULL OR lower(m.project) LIKE '%' || lower(?2) || '%' OR lower(m.cwd) LIKE '%' || lower(?2) || '%') \
                     AND (?3 IS NULL OR m.engine = ?3) \
                     AND (?4 = 1 OR (m.is_subagent = 0 AND m.headless = 0)) \
                   ORDER BY m.last_ts DESC, bm25(steps_fts) ASC \
                   LIMIT ?5";
        let mut q = self.con.prepare(sql)?;
        let rows = q.query_map(
            params![expr, project, engine, i64::from(include_all), (limit * 3) as i64],
            |r| {
                let cwd: String = r.get(5)?;
                Ok(FtsHit {
                    session_key: r.get(0)?,
                    engine: r.get(1)?,
                    node: r.get(2)?,
                    project: r.get(3)?,
                    title: r.get(4)?,
                    cwd: (!cwd.is_empty()).then_some(cwd),
                    role: r.get(6)?,
                    step_time: r.get(7)?,
                    snippet: r.get::<_, String>(8).unwrap_or_default().replace(['\n', '\r', '\t'], " "),
                })
            },
        )?;
        // Cap to at most 2 hits per session so one chat doesn't drown out others.
        let mut out = vec![];
        let mut per_session: HashMap<String, usize> = HashMap::new();
        for h in rows.flatten() {
            let cnt = per_session.entry(h.session_key.clone()).or_insert(0);
            if *cnt >= 2 { continue; }
            *cnt += 1;
            out.push(h);
            if out.len() >= limit { break; }
        }
        Ok(out)
    }
}
