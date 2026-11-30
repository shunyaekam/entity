//! The index: one SQLite file, throwaway, rebuilt by rescanning.
//! things = one row per content hash; locations = where each hash lives; fts = names, paths, text.
use anyhow::Result;
use chrono::{TimeZone, Utc};
use entity_proto::Thing;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use std::collections::HashMap;
use std::path::Path;

const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS things(
  hash TEXT PRIMARY KEY, kind TEXT NOT NULL, arrived INTEGER, time INTEGER,
  source TEXT NOT NULL, made INTEGER NOT NULL, size INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS things_kind ON things(kind);
CREATE INDEX IF NOT EXISTS things_source ON things(source);
CREATE TABLE IF NOT EXISTS locations(
  id INTEGER PRIMARY KEY, node TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, UNIQUE(node, path));
CREATE INDEX IF NOT EXISTS locations_hash ON locations(hash);
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(name, path, text, tokenize='unicode61 remove_diacritics 2');
";

/// Placeholder hashes written by `scan --quick` start with "q:" (see scan::quick_hash).
pub fn is_quick(hash: &str) -> bool {
    hash.starts_with("q:")
}

/// One indexed file at one location.
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub node: String,
    pub path: String,
    pub size: u64,
    /// nanoseconds since the epoch
    pub mtime: i64,
    pub hash: String,
    pub kind: String,
    /// seconds since the epoch
    pub arrived: i64,
    pub time: Option<i64>,
    pub source: String,
    pub made: bool,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    New,
    Changed,
    Same,
}

pub struct Index {
    pub conn: Connection,
}

const THING_SELECT: &str = "SELECT t.hash, t.kind, t.arrived, t.time, t.source, t.made, t.size,
  group_concat(l.node || ':' || l.path, char(10)) FROM things t JOIN locations l ON l.hash = t.hash";

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// path -> (size, mtime, quick) for every known location of `node` under `prefix`.
    /// `quick` is true while the row still carries a placeholder hash (see `is_quick`).
    pub fn known(&self, node: &str, prefix: &str) -> Result<HashMap<String, (u64, i64, bool)>> {
        let mut st = self.conn.prepare(
            "SELECT path, size, mtime, substr(hash, 1, 2) = 'q:' FROM locations WHERE node = ?1 AND substr(path, 1, length(?2)) = ?2",
        )?;
        let rows = st.query_map(params![node, prefix], |r| Ok((r.get(0)?, (r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The (size, mtime, hash) recorded for one location.
    pub fn stamp(&self, node: &str, path: &str) -> Result<Option<(u64, i64, String)>> {
        Ok(self
            .conn
            .query_row("SELECT size, mtime, hash FROM locations WHERE node = ?1 AND path = ?2", params![node, path], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?))
            })
            .optional()?)
    }

    pub fn location(&self, node: &str, path: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .conn
            .query_row("SELECT id, hash FROM locations WHERE node = ?1 AND path = ?2", params![node, path], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// Insert or update one location (and its thing). Call inside a transaction for speed.
    pub fn put(&self, r: &Record) -> Result<Change> {
        let old = self.location(&r.node, &r.path)?;
        self.conn.execute(
            "INSERT INTO things(hash, kind, arrived, time, source, made, size) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(hash) DO UPDATE SET arrived = min(arrived, excluded.arrived),
               time = coalesce(time, excluded.time), made = max(made, excluded.made)",
            params![r.hash, r.kind, r.arrived, r.time, r.source, r.made, r.size as i64],
        )?;
        self.conn.execute(
            "INSERT INTO locations(node, path, hash, mtime, size) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(node, path) DO UPDATE SET hash = excluded.hash, mtime = excluded.mtime, size = excluded.size",
            params![r.node, r.path, r.hash, r.mtime, r.size as i64],
        )?;
        let id: i64 = self.conn.query_row("SELECT id FROM locations WHERE node = ?1 AND path = ?2", params![r.node, r.path], |x| x.get(0))?;
        self.conn.execute("DELETE FROM fts WHERE rowid = ?1", [id])?;
        let name = Path::new(&r.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.conn.execute("INSERT INTO fts(rowid, name, path, text) VALUES(?1, ?2, ?3, ?4)", params![id, name, r.path, r.text])?;
        Ok(match old {
            None => Change::New,
            Some((_, h)) if h != r.hash => {
                self.drop_orphan(&h)?;
                Change::Changed
            }
            Some(_) => Change::Same,
        })
    }

    /// Forget one location, or every location under it if it was a directory.
    /// Returns the (path, hash) pairs that were removed.
    pub fn remove(&self, node: &str, path: &str) -> Result<Vec<(String, String)>> {
        let dir = format!("{}/", path.trim_end_matches('/'));
        let mut st = self.conn.prepare(
            "SELECT id, path, hash FROM locations WHERE node = ?1 AND (path = ?2 OR substr(path, 1, length(?3)) = ?3)",
        )?;
        let gone: Vec<(i64, String, String)> =
            st.query_map(params![node, path, dir], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        for (id, _, hash) in &gone {
            self.conn.execute("DELETE FROM locations WHERE id = ?1", [id])?;
            self.conn.execute("DELETE FROM fts WHERE rowid = ?1", [id])?;
            self.drop_orphan(hash)?;
        }
        Ok(gone.into_iter().map(|(_, p, h)| (p, h)).collect())
    }

    fn drop_orphan(&self, hash: &str) -> Result<()> {
        self.conn.execute("DELETE FROM things WHERE hash = ?1 AND NOT EXISTS (SELECT 1 FROM locations WHERE hash = ?1)", [hash])?;
        Ok(())
    }

    pub fn thing(&self, hash: &str) -> Result<Option<Thing>> {
        Ok(self.things(&format!("{THING_SELECT} WHERE t.hash = ?1 GROUP BY t.hash"), &[&hash])?.pop())
    }

    /// Run a SELECT that starts with THING_SELECT-shaped columns.
    pub fn things(&self, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<Thing>> {
        let mut st = self.conn.prepare(sql)?;
        let ts = |s: Option<i64>| s.and_then(|s| Utc.timestamp_opt(s, 0).single());
        let rows = st.query_map(params_from_iter(args.iter()), |r| {
            Ok(Thing {
                hash: r.get(0)?,
                kind: r.get(1)?,
                arrived: ts(r.get(2)?),
                time: ts(r.get(3)?),
                source: r.get(4)?,
                made: r.get(5)?,
                size: r.get::<_, i64>(6)? as u64,
                r#where: r.get::<_, String>(7)?.split('\n').map(String::from).collect(),
                ..Default::default()
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Things matching a filter (see query.rs), newest first.
    pub fn query(&self, f: &crate::query::Filter, limit: usize) -> Result<Vec<Thing>> {
        let (cond, args) = f.sql();
        let sql = format!("{THING_SELECT} WHERE {cond} GROUP BY t.hash ORDER BY coalesce(t.time, t.arrived) DESC LIMIT {limit}");
        let refs: Vec<&dyn ToSql> = args.iter().map(|a| a as &dyn ToSql).collect();
        self.things(&sql, &refs)
    }

    /// Hashes with more than one location: (hash, size, locations).
    pub fn dups(&self) -> Result<Vec<(String, u64, Vec<String>)>> {
        let mut st = self.conn.prepare(
            "SELECT hash, max(size), group_concat(node || ':' || path, char(10)) FROM locations
             GROUP BY hash HAVING count(*) > 1 ORDER BY max(size) * (count(*) - 1) DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, String>(2)?.split('\n').map(String::from).collect()))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Fast FTS5 recall over `fts(name, path, text)` for any of `terms` (OR-joined prefix phrases),
    /// with optional `kind` (`photo`, `note`, `doc`, `mail`, ...) and `year` (`"2024"`) filters.
    /// Returns `(hash, kind, name, path, snippet)` ordered by BM25 rank.
    pub fn fts_search_filtered(
        &self,
        terms: &[String],
        kind: Option<&str>,
        year: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, String, String, String, String)>> {
        if terms.is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let match_expr = terms
            .iter()
            .map(|t| crate::query::fts_phrase(t))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut conds = vec!["fts MATCH ?1".to_string()];
        let mut vals: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Text(match_expr)];
        if let Some(k) = kind {
            conds.push(format!("t.kind = ?{}", vals.len() + 1));
            vals.push(rusqlite::types::Value::Text(k.to_lowercase()));
        }
        if let Some(y) = year {
            conds.push(format!("strftime('%Y', coalesce(t.time, t.arrived), 'unixepoch') = ?{}", vals.len() + 1));
            vals.push(rusqlite::types::Value::Text(y.to_string()));
        }
        let lim_idx = vals.len() + 1;
        vals.push(rusqlite::types::Value::Integer(limit as i64));
        let sql = format!(
            "SELECT t.hash, t.kind, fts.name, l.path, coalesce(snippet(fts, 2, '', '', '…', 28), '')
             FROM fts
             JOIN locations l ON l.id = fts.rowid
             JOIN things t ON t.hash = l.hash
             WHERE {}
             ORDER BY bm25(fts)
             LIMIT ?{lim_idx}",
            conds.join(" AND ")
        );
        let mut st = self.conn.prepare(&sql)?;
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v as &dyn ToSql).collect();
        let rows = st.query_map(params_from_iter(refs.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn fts_search(&self, terms: &[String], limit: usize) -> Result<Vec<(String, String, String, String, String)>> {
        self.fts_search_filtered(terms, None, None, limit)
    }

    /// Resolve a content hash (`b3:...` or `q:...`) to a local file path and kind on `node`.
    pub fn path_for_hash(&self, hash: &str, node: &str) -> Result<Option<(String, String)>> {
        let mut st = self.conn.prepare(
            "SELECT l.path, t.kind FROM locations l JOIN things t ON t.hash = l.hash
             WHERE l.hash = ?1 ORDER BY (l.node = ?2) DESC, l.mtime DESC LIMIT 1",
        )?;
        Ok(st.query_row(params![hash, node], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// Sample indexed items `(hash, kind, path, date_iso)` filtered by optional `kinds` and `year`.
    pub fn sample_items(&self, kinds: &[&str], year: Option<&str>, limit: usize) -> Result<Vec<(String, String, String, String)>> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let mut conds: Vec<String> = vec!["1=1".into()];
        let mut vals: Vec<rusqlite::types::Value> = vec![];
        if !kinds.is_empty() {
            let mut ph = Vec::new();
            for k in kinds {
                vals.push(rusqlite::types::Value::Text(k.to_lowercase()));
                ph.push(format!("?{}", vals.len()));
            }
            conds.push(format!("t.kind IN ({})", ph.join(",")));
            if kinds.len() == 1 && kinds[0] == "photo" {
                conds.push("(lower(l.path) LIKE '%.jpg' OR lower(l.path) LIKE '%.jpeg' OR lower(l.path) LIKE '%.png')".into());
            }
        }
        if let Some(y) = year {
            vals.push(rusqlite::types::Value::Text(y.to_string()));
            conds.push(format!("strftime('%Y', coalesce(t.time, t.arrived), 'unixepoch') = ?{}", vals.len()));
        }
        vals.push(rusqlite::types::Value::Integer(limit as i64));
        let sql = format!(
            "SELECT t.hash, t.kind, l.path, coalesce(strftime('%Y-%m-%d', coalesce(t.time, t.arrived), 'unixepoch'), '')
             FROM things t
             JOIN locations l ON l.hash = t.hash
             WHERE {}
             ORDER BY RANDOM()
             LIMIT ?{}",
            conds.join(" AND "),
            vals.len()
        );
        let mut st = self.conn.prepare(&sql)?;
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v as &dyn ToSql).collect();
        let rows = st.query_map(params_from_iter(refs.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Sample renderable indexed photos `(hash, path)` for instant media recall.
    pub fn sample_photos(&self, limit: usize) -> Result<Vec<(String, String)>> {
        Ok(self.sample_items(&["photo"], None, limit)?.into_iter().map(|(h, _, p, _)| (h, p)).collect())
    }

    /// Distinct values for a lens directory, e.g. years, kinds, sources.
    pub fn distinct(&self, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(params_from_iter(args.iter()), |r| r.get::<_, Option<String>>(0))?;
        Ok(rows.filter_map(|r| r.ok().flatten()).collect())
    }
}
