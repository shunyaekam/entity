//! The index: one SQLite file, throwaway, rebuilt by rescanning.
//! things = one row per content hash; locations = where each hash lives; fts = names, paths, text.
use crate::detect;
use anyhow::Result;
use chrono::{TimeZone, Utc};
use entity_proto::Thing;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS things(
  hash TEXT PRIMARY KEY, kind TEXT NOT NULL, arrived INTEGER, time INTEGER,
  source TEXT NOT NULL, made INTEGER NOT NULL, size INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS things_kind ON things(kind);
CREATE INDEX IF NOT EXISTS things_source ON things(source);
CREATE INDEX IF NOT EXISTS things_sort_idx ON things(coalesce(time, arrived) DESC, hash);
CREATE TABLE IF NOT EXISTS locations(
  id INTEGER PRIMARY KEY, node TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, UNIQUE(node, path));
CREATE INDEX IF NOT EXISTS locations_hash ON locations(hash);
CREATE INDEX IF NOT EXISTS locations_path_idx ON locations(path);
CREATE TABLE IF NOT EXISTS artifact_meta(
  hash TEXT PRIMARY KEY,
  sort_time INTEGER NOT NULL,
  form TEXT NOT NULL DEFAULT 'other',
  width INTEGER,
  height INTEGER,
  orientation INTEGER,
  duration_ms INTEGER,
  lat REAL,
  lng REAL,
  camera TEXT,
  excerpt TEXT,
  thumb_color TEXT,
  thumb_ready INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS artifact_meta_sort ON artifact_meta(sort_time DESC, hash);
CREATE INDEX IF NOT EXISTS artifact_meta_form_sort ON artifact_meta(form, sort_time DESC, hash);
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(name, path, text, tokenize='unicode61 remove_diacritics 2');
";

/// Filter out internal engine caches, Immich internals, raw export archives, and build trees from Vault views.
const VAULT_NOISE_SQL: &str = "
  l.path NOT LIKE '%/.entity/%'
  AND l.path NOT LIKE '%/Immich_Internal/%'
  AND l.path NOT LIKE '%/in/icloud-photos-export/%'
  AND l.path NOT LIKE '%Recently Deleted%'
  AND l.path NOT LIKE '%/.git/%'
  AND l.path NOT LIKE '%/node_modules/%'
  AND l.path NOT LIKE '%/target/%'
  AND l.path NOT LIKE '%/.Trash/%'
  AND l.path NOT LIKE '%/__MACOSX/%'
  AND l.path NOT LIKE '%/.cache/%'
  AND l.path NOT LIKE '%/cache/thumbs/%'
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
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub orientation: Option<u32>,
    pub duration_ms: Option<u64>,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub camera: Option<String>,
    pub excerpt: Option<String>,
}

/// Unified first-principles Artifact DTO returned by Vault APIs.
#[derive(Debug, Clone, Serialize)]
pub struct ArtifactRow {
    pub hash: String,
    pub form: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub node: String,
    pub origin: String,
    pub size: u64,
    pub sort_time: i64,
    pub time: Option<i64>,
    pub arrived: Option<i64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub orientation: Option<u32>,
    pub duration_ms: Option<u64>,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub camera: Option<String>,
    pub excerpt: Option<String>,
    pub thumb_color: Option<String>,
    pub thumb_ready: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ArtifactFilter {
    /// "all", "visual", "photo", "video", "pdf", "doc", "audio", "code"
    pub form: Option<String>,
    /// "media", "inbox", "mac", "projects"
    pub origin: Option<String>,
    /// Restrict to paths starting with this prefix (used for folder drill-down)
    pub path_prefix: Option<String>,
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub q: Option<String>,
    pub before_time: Option<i64>,
    pub before_hash: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct BucketRow {
    pub ym: String,
    pub count: usize,
    pub min_time: i64,
    pub max_time: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactBuckets {
    pub total: usize,
    pub by_form: HashMap<String, usize>,
    pub by_origin: HashMap<String, usize>,
    pub buckets: Vec<BucketRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    pub count: usize,
    pub latest_time: i64,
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
        let sort_time = r.time.unwrap_or(r.arrived);
        let form = detect::artifact_form(&r.kind, &r.path);
        self.conn.execute(
            "INSERT INTO artifact_meta(hash, sort_time, form, width, height, orientation, duration_ms, lat, lng, camera, excerpt)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(hash) DO UPDATE SET
               sort_time = CASE WHEN excluded.sort_time > 0 THEN excluded.sort_time ELSE artifact_meta.sort_time END,
               form = excluded.form,
               width = coalesce(excluded.width, artifact_meta.width),
               height = coalesce(excluded.height, artifact_meta.height),
               orientation = coalesce(excluded.orientation, artifact_meta.orientation),
               duration_ms = coalesce(excluded.duration_ms, artifact_meta.duration_ms),
               lat = coalesce(excluded.lat, artifact_meta.lat),
               lng = coalesce(excluded.lng, artifact_meta.lng),
               camera = coalesce(excluded.camera, artifact_meta.camera),
               excerpt = coalesce(excluded.excerpt, artifact_meta.excerpt)",
            params![
                r.hash,
                sort_time,
                form,
                r.width.map(|v| v as i64),
                r.height.map(|v| v as i64),
                r.orientation.map(|v| v as i64),
                r.duration_ms.map(|v| v as i64),
                r.lat,
                r.lng,
                r.camera,
                r.excerpt,
            ],
        )?;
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
        self.conn.execute("DELETE FROM artifact_meta WHERE hash = ?1 AND NOT EXISTS (SELECT 1 FROM locations WHERE hash = ?1)", [hash])?;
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

    /// Total count and per-kind counts in `things` for the semantic Map overview.
    pub fn kind_counts(&self) -> Result<(i64, Vec<(String, i64)>)> {
        let total: i64 = self.conn.query_row("SELECT count(*) FROM things", [], |r| r.get(0))?;
        let mut st = self.conn.prepare("SELECT kind, count(*) FROM things GROUP BY kind ORDER BY count(*) DESC")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok((total, rows.filter_map(|r| r.ok()).collect()))
    }

    /// Recent non-trash items `(hash, kind, path, unix_time)` for a set of kinds, newest first.
    pub fn recent_by_kinds(&self, kinds: &[&str], min_time: i64, limit: usize) -> Result<Vec<(String, String, String, i64)>> {
        if kinds.is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        let mut ph = Vec::new();
        for k in kinds {
            vals.push(rusqlite::types::Value::Text(k.to_lowercase()));
            ph.push(format!("?{}", vals.len()));
        }
        let t_idx = vals.len() + 1;
        vals.push(rusqlite::types::Value::Integer(min_time));
        let l_idx = vals.len() + 1;
        vals.push(rusqlite::types::Value::Integer(limit as i64));
        let sql = format!(
            "SELECT t.hash, t.kind, l.path, coalesce(t.time, t.arrived, 0)
             FROM things t
             JOIN locations l ON l.hash = t.hash
             WHERE t.kind IN ({})
               AND l.path NOT LIKE '%Recently Deleted%'
               AND coalesce(t.time, t.arrived, 0) >= ?{t_idx}
             GROUP BY t.hash
             ORDER BY coalesce(t.time, t.arrived, 0) DESC
             LIMIT ?{l_idx}",
            ph.join(",")
        );
        let mut st = self.conn.prepare(&sql)?;
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v as &dyn ToSql).collect();
        let rows = st.query_map(params_from_iter(refs.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Path substring search `(hash, kind, path, unix_time)` when FTS has sparse hits (e.g. filenames/photos).
    pub fn search_paths(&self, needle: &str, limit: usize) -> Result<Vec<(String, String, String, i64)>> {
        if needle.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let pat = format!("%{}%", needle.trim().to_lowercase());
        let mut st = self.conn.prepare(
            "SELECT t.hash, t.kind, l.path, coalesce(t.time, t.arrived, 0)
             FROM things t
             JOIN locations l ON l.hash = t.hash
             WHERE lower(l.path) LIKE ?1 AND l.path NOT LIKE '%Recently Deleted%'
             GROUP BY t.hash
             ORDER BY coalesce(t.time, t.arrived, 0) DESC
             LIMIT ?2",
        )?;
        let rows = st.query_map(params![pat, limit as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Distinct values for a lens directory, e.g. years, kinds, sources.
    pub fn distinct(&self, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(params_from_iter(args.iter()), |r| r.get::<_, Option<String>>(0))?;
        Ok(rows.filter_map(|r| r.ok().flatten()).collect())
    }

    /// Ensure every row in `things` has an `artifact_meta` row so existing indexes immediately support O(log N) Vault queries.
    pub fn ensure_artifact_meta_backfilled(&self) -> Result<usize> {
        let missing: i64 = self.conn.query_row(
            "SELECT count(*) FROM things t LEFT JOIN artifact_meta m ON m.hash = t.hash WHERE m.hash IS NULL",
            [],
            |r| r.get(0),
        )?;
        if missing == 0 {
            return Ok(0);
        }
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO artifact_meta(hash, sort_time, form)
             SELECT t.hash, coalesce(t.time, t.arrived, 0),
               CASE
                 WHEN lower(coalesce((SELECT path FROM locations l WHERE l.hash = t.hash LIMIT 1), '')) LIKE '%.pdf' THEN 'pdf'
                 WHEN t.kind = 'photo' THEN 'photo'
                 WHEN t.kind = 'video' THEN 'video'
                 WHEN t.kind = 'audio' THEN 'audio'
                 WHEN t.kind IN ('note', 'doc') THEN 'doc'
                 WHEN t.kind = 'code' THEN 'code'
                 WHEN t.kind = 'archive' THEN 'archive'
                 WHEN t.kind = 'web' THEN 'web'
                 WHEN t.kind = 'mail' THEN 'mail'
                 ELSE 'other'
               END
             FROM things t
             WHERE NOT EXISTS (SELECT 1 FROM artifact_meta m WHERE m.hash = t.hash)",
            [],
        )?;
        Ok(n)
    }

    fn map_artifact_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRow> {
        let path: String = r.get(3)?;
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let origin = detect::origin_for(&path).to_string();
        Ok(ArtifactRow {
            hash: r.get(0)?,
            form: r.get(1)?,
            kind: r.get(2)?,
            name,
            path,
            node: r.get(4)?,
            origin,
            size: r.get::<_, i64>(5)? as u64,
            sort_time: r.get(6)?,
            time: r.get(7)?,
            arrived: r.get(8)?,
            width: r.get::<_, Option<i64>>(9)?.map(|v| v as u32),
            height: r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
            orientation: r.get::<_, Option<i64>>(11)?.map(|v| v as u32),
            duration_ms: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
            lat: r.get(13)?,
            lng: r.get(14)?,
            camera: r.get(15)?,
            excerpt: r.get(16)?,
            thumb_color: r.get(17)?,
            thumb_ready: r.get::<_, i64>(18)? != 0,
        })
    }

    /// Fetch one artifact by content hash, preferring a location on `prefer_node`.
    pub fn artifact_by_hash(&self, hash: &str, prefer_node: &str) -> Result<Option<ArtifactRow>> {
        let mut st = self.conn.prepare(
            "SELECT t.hash, coalesce(m.form, t.kind), t.kind, l.path, l.node, t.size,
                    coalesce(m.sort_time, t.time, t.arrived, 0), t.time, t.arrived,
                    m.width, m.height, m.orientation, m.duration_ms, m.lat, m.lng,
                    m.camera, m.excerpt, m.thumb_color, coalesce(m.thumb_ready, 0)
             FROM things t
             JOIN locations l ON l.hash = t.hash
             LEFT JOIN artifact_meta m ON m.hash = t.hash
             WHERE t.hash = ?1
             ORDER BY (l.node = ?2) DESC, l.mtime DESC
             LIMIT 1",
        )?;
        Ok(st.query_row(params![hash, prefer_node], Self::map_artifact_row).optional()?)
    }

    /// Keyset-paginated universal Artifact query for Vault Desk, Field, and Search.
    pub fn artifacts_page(&self, f: &ArtifactFilter, prefer_node: &str) -> Result<Vec<ArtifactRow>> {
        let limit = f.limit.clamp(1, 200);
        let mut conds: Vec<String> = vec![VAULT_NOISE_SQL.to_string()];
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        let mut push_val = |v: rusqlite::types::Value| -> usize {
            vals.push(v);
            vals.len()
        };

        // Search mode: FTS5 + path substring match
        let q_clean = f.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(q) = q_clean {
            let fts_expr = q
                .split_whitespace()
                .filter(|w| !w.is_empty())
                .map(crate::query::fts_phrase)
                .collect::<Vec<_>>()
                .join(" ");
            let p_fts = push_val(rusqlite::types::Value::Text(fts_expr));
            let p_like = push_val(rusqlite::types::Value::Text(format!("%{}%", q.to_lowercase())));
            conds.push(format!(
                "(l.id IN (SELECT rowid FROM fts WHERE fts MATCH ?{p_fts}) OR lower(l.path) LIKE ?{p_like})"
            ));
        }

        if let Some(form) = f.form.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            match form {
                "visual" => conds.push("m.form IN ('photo', 'video')".into()),
                "papers" | "pdf" => conds.push("m.form = 'pdf'".into()),
                "docs" | "doc" => conds.push("m.form IN ('doc', 'pdf', 'web', 'mail')".into()),
                "notes" => conds.push("m.form = 'doc'".into()),
                other => {
                    let idx = push_val(rusqlite::types::Value::Text(other.to_lowercase()));
                    conds.push(format!("m.form = ?{idx}"));
                }
            }
        }

        if let Some(origin) = f.origin.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            match origin {
                "inbox" => conds.push("lower(l.path) LIKE '%/vault-inbox/%'".into()),
                "media" => conds.push("lower(l.path) LIKE '%/media/%'".into()),
                "mac" => conds.push("lower(l.path) LIKE '%/mac-live/%'".into()),
                "projects" => conds.push("lower(l.path) LIKE '%/projects/%'".into()),
                _ => {}
            }
        }

        if let Some(prefix) = f.path_prefix.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let normalized = if prefix.ends_with('/') { prefix.to_string() } else { format!("{prefix}/") };
            let idx = push_val(rusqlite::types::Value::Text(normalized));
            conds.push(format!("substr(l.path, 1, length(?{idx})) = ?{idx}"));
        }

        if let Some(y) = f.year {
            let (start, end) = if let Some(mo) = f.month.filter(|&m| (1..=12).contains(&m)) {
                let s = Utc.with_ymd_and_hms(y, mo, 1, 0, 0, 0).single().map(|d| d.timestamp()).unwrap_or(0);
                let (ny, nm) = if mo == 12 { (y + 1, 1) } else { (y, mo + 1) };
                let e = Utc.with_ymd_and_hms(ny, nm, 1, 0, 0, 0).single().map(|d| d.timestamp()).unwrap_or(i64::MAX);
                (s, e)
            } else {
                let s = Utc.with_ymd_and_hms(y, 1, 1, 0, 0, 0).single().map(|d| d.timestamp()).unwrap_or(0);
                let e = Utc.with_ymd_and_hms(y + 1, 1, 1, 0, 0, 0).single().map(|d| d.timestamp()).unwrap_or(i64::MAX);
                (s, e)
            };
            let is = push_val(rusqlite::types::Value::Integer(start));
            let ie = push_val(rusqlite::types::Value::Integer(end));
            conds.push(format!("m.sort_time >= ?{is} AND m.sort_time < ?{ie}"));
        }

        if let Some(bt) = f.before_time {
            let it = push_val(rusqlite::types::Value::Integer(bt));
            if let Some(bh) = f.before_hash.as_deref().filter(|s| !s.is_empty()) {
                let ih = push_val(rusqlite::types::Value::Text(bh.to_string()));
                conds.push(format!("(m.sort_time < ?{it} OR (m.sort_time = ?{it} AND m.hash < ?{ih}))"));
            } else {
                conds.push(format!("m.sort_time < ?{it}"));
            }
        }

        let p_node = push_val(rusqlite::types::Value::Text(prefer_node.to_string()));
        let p_lim = push_val(rusqlite::types::Value::Integer(limit as i64));

        // Use GROUP BY t.hash with preferred-node tie-breaking via subquery/order.
        let sql = format!(
            "SELECT m.hash, m.form, t.kind, l.path, l.node, t.size,
                    m.sort_time, t.time, t.arrived,
                    m.width, m.height, m.orientation, m.duration_ms, m.lat, m.lng,
                    m.camera, m.excerpt, m.thumb_color, m.thumb_ready
             FROM artifact_meta m
             JOIN things t ON t.hash = m.hash
             JOIN locations l ON l.id = (
               SELECT l2.id FROM locations l2
               WHERE l2.hash = m.hash
               ORDER BY (l2.node = ?{p_node}) DESC, l2.mtime DESC
               LIMIT 1
             )
             WHERE {}
             ORDER BY m.sort_time DESC, m.hash DESC
             LIMIT ?{p_lim}",
            conds.join(" AND ")
        );
        let mut st = self.conn.prepare(&sql)?;
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v as &dyn ToSql).collect();
        let rows = st.query_map(params_from_iter(refs.iter()), Self::map_artifact_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Monthly timeline scrubber buckets + per-form/per-origin counts for Vault.
    pub fn artifact_buckets(&self, form: Option<&str>, origin: Option<&str>) -> Result<ArtifactBuckets> {
        let mut conds: Vec<String> = vec![VAULT_NOISE_SQL.to_string()];
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(fm) = form.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            match fm {
                "visual" => conds.push("m.form IN ('photo', 'video')".into()),
                "papers" | "pdf" => conds.push("m.form = 'pdf'".into()),
                "docs" | "doc" => conds.push("m.form IN ('doc', 'pdf', 'web', 'mail')".into()),
                other => {
                    vals.push(rusqlite::types::Value::Text(other.to_lowercase()));
                    conds.push(format!("m.form = ?{}", vals.len()));
                }
            }
        }
        if let Some(orig) = origin.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            match orig {
                "inbox" => conds.push("lower(l.path) LIKE '%/vault-inbox/%'".into()),
                "media" => conds.push("lower(l.path) LIKE '%/media/%'".into()),
                "mac" => conds.push("lower(l.path) LIKE '%/mac-live/%'".into()),
                "projects" => conds.push("lower(l.path) LIKE '%/projects/%'".into()),
                _ => {}
            }
        }
        let sql = format!(
            "SELECT strftime('%Y-%m', m.sort_time, 'unixepoch') AS ym,
                    count(*), min(m.sort_time), max(m.sort_time)
             FROM artifact_meta m
             JOIN locations l ON l.id = (SELECT id FROM locations l2 WHERE l2.hash = m.hash LIMIT 1)
             WHERE {} AND m.sort_time > 0
             GROUP BY ym
             ORDER BY ym DESC",
            conds.join(" AND ")
        );
        let mut st = self.conn.prepare(&sql)?;
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v as &dyn ToSql).collect();
        let buckets: Vec<BucketRow> = st
            .query_map(params_from_iter(refs.iter()), |r| {
                Ok(BucketRow {
                    ym: r.get::<_, Option<String>>(0)?.unwrap_or_else(|| "unknown".into()),
                    count: r.get::<_, i64>(1)? as usize,
                    min_time: r.get(2)?,
                    max_time: r.get(3)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();

        // Global non-noise counts by form and origin
        let mut by_form: HashMap<String, usize> = HashMap::new();
        let mut total = 0usize;
        {
            let sql_f = format!(
                "SELECT m.form, count(*)
                 FROM artifact_meta m
                 JOIN locations l ON l.id = (SELECT id FROM locations l2 WHERE l2.hash = m.hash LIMIT 1)
                 WHERE {VAULT_NOISE_SQL}
                 GROUP BY m.form"
            );
            let mut st_f = self.conn.prepare(&sql_f)?;
            for row in st_f.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?.flatten() {
                total += row.1;
                by_form.insert(row.0, row.1);
            }
        }
        let mut by_origin: HashMap<String, usize> = HashMap::new();
        {
            let sql_o = format!(
                "SELECT
                   CASE
                     WHEN lower(l.path) LIKE '%/vault-inbox/%' THEN 'inbox'
                     WHEN lower(l.path) LIKE '%/media/%' THEN 'media'
                     WHEN lower(l.path) LIKE '%/mac-live/%' THEN 'mac'
                     WHEN lower(l.path) LIKE '%/projects/%' THEN 'projects'
                     ELSE 'local'
                   END AS orig,
                   count(*)
                 FROM artifact_meta m
                 JOIN locations l ON l.id = (SELECT id FROM locations l2 WHERE l2.hash = m.hash LIMIT 1)
                 WHERE {VAULT_NOISE_SQL}
                 GROUP BY orig"
            );
            let mut st_o = self.conn.prepare(&sql_o)?;
            for row in st_o.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?.flatten() {
                by_origin.insert(row.0, row.1);
            }
        }
        Ok(ArtifactBuckets { total, by_form, by_origin, buckets })
    }

    /// Folder breadcrumb drill-down under `prefix` (Decision 4A): returns immediate subfolders + immediate files.
    pub fn folder_list(&self, prefix: &str, prefer_node: &str, limit_files: usize) -> Result<(Vec<FolderEntry>, Vec<ArtifactRow>)> {
        let norm = prefix.trim_end_matches('/');
        let dir_prefix = format!("{norm}/");
        let sql = format!(
            "SELECT m.hash, m.form, t.kind, l.path, l.node, t.size,
                    m.sort_time, t.time, t.arrived,
                    m.width, m.height, m.orientation, m.duration_ms, m.lat, m.lng,
                    m.camera, m.excerpt, m.thumb_color, m.thumb_ready
             FROM locations l
             JOIN things t ON t.hash = l.hash
             JOIN artifact_meta m ON m.hash = l.hash
             WHERE substr(l.path, 1, length(?1)) = ?1 AND {VAULT_NOISE_SQL}
             ORDER BY (l.node = ?2) DESC, m.sort_time DESC"
        );
        let mut st = self.conn.prepare(&sql)?;
        let mut folders: BTreeMap<String, (usize, i64)> = BTreeMap::new();
        let mut files: Vec<ArtifactRow> = Vec::new();
        let mut seen_hashes = std::collections::HashSet::new();
        let rows = st.query_map(params![dir_prefix, prefer_node], Self::map_artifact_row)?;
        for row in rows.flatten() {
            let Some(rel) = row.path.strip_prefix(&dir_prefix) else { continue };
            if rel.is_empty() {
                continue;
            }
            if let Some((sub, _rest)) = rel.split_once('/') {
                let entry = folders.entry(sub.to_string()).or_insert((0, 0));
                entry.0 += 1;
                if row.sort_time > entry.1 {
                    entry.1 = row.sort_time;
                }
            } else if seen_hashes.insert(row.hash.clone()) && files.len() < limit_files {
                files.push(row);
            }
        }
        let mut folder_list: Vec<FolderEntry> = folders
            .into_iter()
            .map(|(name, (count, latest_time))| FolderEntry {
                path: format!("{norm}/{name}"),
                name,
                count,
                latest_time,
            })
            .collect();
        folder_list.sort_by(|a, b| b.latest_time.cmp(&a.latest_time).then_with(|| a.name.cmp(&b.name)));
        Ok((folder_list, files))
    }

    /// Batch BLAKE3 deduplication check: returns subset of `hashes` that already exist in `things`.
    pub fn existing_hashes(&self, hashes: &[String]) -> Result<Vec<String>> {
        if hashes.is_empty() {
            return Ok(vec![]);
        }
        let mut found = Vec::new();
        let mut st = self.conn.prepare("SELECT 1 FROM things WHERE hash = ?1 LIMIT 1")?;
        for h in hashes {
            if st.query_row([h], |r| r.get::<_, i64>(0)).optional()?.is_some() {
                found.push(h.clone());
            }
        }
        Ok(found)
    }

    /// Update computed thumbnail dimensions, dominant color, and `thumb_ready = 1`.
    pub fn update_thumb_meta(&self, hash: &str, w: Option<u32>, h: Option<u32>, color: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE artifact_meta
             SET width = coalesce(?2, width),
                 height = coalesce(?3, height),
                 thumb_color = coalesce(?4, thumb_color),
                 thumb_ready = 1
             WHERE hash = ?1",
            params![hash, w.map(|v| v as i64), h.map(|v| v as i64), color],
        )?;
        Ok(())
    }

    /// Next batch of previewable artifacts (`photo`, `video`, `pdf`) without baked WebP thumbnails, newest first.
    pub fn unbaked_artifacts(&self, prefer_node: &str, limit: usize) -> Result<Vec<(String, String, String)>> {
        let sql = format!(
            "SELECT m.hash, l.path, m.form
             FROM artifact_meta m
             JOIN locations l ON l.id = (
               SELECT l2.id FROM locations l2
               WHERE l2.hash = m.hash
               ORDER BY (l2.node = ?1) DESC, l2.mtime DESC
               LIMIT 1
             )
             WHERE m.thumb_ready = 0
               AND m.form IN ('photo', 'video', 'pdf')
               AND {VAULT_NOISE_SQL}
             ORDER BY m.sort_time DESC
             LIMIT ?2"
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![prefer_node, limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }
}

#[cfg(test)]
mod vault_tests {
    use super::*;

    #[test]
    fn artifact_queries_buckets_folders_and_dedupe() {
        let dir = tempfile::tempdir().unwrap();
        let idx = Index::open(&dir.path().join("v.sqlite")).unwrap();
        let recs = vec![
            Record {
                node: "backdesk".into(),
                path: "/home/u/Media/2025/05/IMG_1.HEIC".into(),
                size: 4096,
                mtime: 100,
                hash: "b3:aaa".into(),
                kind: "photo".into(),
                arrived: 1_746_057_600,
                time: Some(1_746_057_600),
                source: "media".into(),
                made: true,
                width: Some(4032),
                height: Some(3024),
                camera: Some("Apple iPhone 15 Pro".into()),
                ..Default::default()
            },
            Record {
                node: "backdesk".into(),
                path: "/home/u/Mac-Live/Papers/relativity.pdf".into(),
                size: 90000,
                mtime: 200,
                hash: "b3:bbb".into(),
                kind: "doc".into(),
                arrived: 1_748_736_000,
                time: Some(1_748_736_000),
                source: "local".into(),
                made: false,
                text: Some("General relativity spacetime curvature notes".into()),
                excerpt: Some("General relativity spacetime curvature notes".into()),
                ..Default::default()
            },
            Record {
                node: "backdesk".into(),
                path: "/home/u/Vault-Inbox/idea.md".into(),
                size: 512,
                mtime: 300,
                hash: "b3:ccc".into(),
                kind: "note".into(),
                arrived: 1_750_000_000,
                time: Some(1_750_000_000),
                source: "local".into(),
                made: true,
                text: Some("Build universal artifact desk".into()),
                excerpt: Some("Build universal artifact desk".into()),
                ..Default::default()
            },
        ];
        for r in &recs {
            idx.put(r).unwrap();
        }

        // Keyset page newest-first
        let page1 = idx.artifacts_page(&ArtifactFilter { limit: 2, ..Default::default() }, "backdesk").unwrap();
        assert_eq!(page1.len(), 2);
        assert_eq!(page1[0].hash, "b3:ccc");
        assert_eq!(page1[1].hash, "b3:bbb");
        assert_eq!(page1[1].form, "pdf");

        let page2 = idx
            .artifacts_page(
                &ArtifactFilter {
                    before_time: Some(page1[1].sort_time),
                    before_hash: Some(page1[1].hash.clone()),
                    limit: 10,
                    ..Default::default()
                },
                "backdesk",
            )
            .unwrap();
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].hash, "b3:aaa");
        assert_eq!(page2[0].width, Some(4032));

        // Lens filter
        let pdfs = idx.artifacts_page(&ArtifactFilter { form: Some("pdf".into()), limit: 10, ..Default::default() }, "backdesk").unwrap();
        assert_eq!(pdfs.len(), 1);
        assert_eq!(pdfs[0].name, "relativity.pdf");

        // Search filter
        let found = idx.artifacts_page(&ArtifactFilter { q: Some("spacetime".into()), limit: 10, ..Default::default() }, "backdesk").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hash, "b3:bbb");

        // Buckets
        let b = idx.artifact_buckets(None, None).unwrap();
        assert_eq!(b.total, 3);
        assert_eq!(b.by_form.get("pdf"), Some(&1));
        assert_eq!(b.by_origin.get("inbox"), Some(&1));

        // Folder drill-down
        let (folders, files) = idx.folder_list("/home/u/Mac-Live", "backdesk", 50).unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "Papers");
        assert_eq!(files.len(), 0);
        let (sub_f, sub_files) = idx.folder_list("/home/u/Mac-Live/Papers", "backdesk", 50).unwrap();
        assert_eq!(sub_f.len(), 0);
        assert_eq!(sub_files.len(), 1);

        // Dedupe check
        let ex = idx.existing_hashes(&["b3:aaa".into(), "b3:missing".into()]).unwrap();
        assert_eq!(ex, vec!["b3:aaa".to_string()]);
    }
}
