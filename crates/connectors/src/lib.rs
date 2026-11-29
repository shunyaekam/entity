//! Connectors: the owner's whole life, from every service, as plain files.
//!
//! A connector reads what a service gave the owner (an export zip, a local database, an
//! agent's session log) and writes **records** as plain files under the self root
//! (`<data>/self/<origin>/<stream>/…`). The received bytes are never edited: they stay where
//! they are (or are landed once into `in/<origin>/…` with `--land`/`mirror`), and every record
//! points back at them (`source`). Re-running a connector is always safe: a file is written
//! only when its bytes change, and inputs whose size and mtime did not move are skipped.
//!
//! One pass = discover inputs → skip unchanged ones (checkpoint) → parse → write records
//! (idempotent, atomic) → save the checkpoint → health + `import.done` events.
//! Parts share only `entity-proto`.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub mod conn;
pub mod land;
pub mod text;
pub mod tree;

// ───────────────────────────── records ─────────────────────────────

/// One item of a life: a conversation, a note, a visit, a watch, an event, a contact…
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Record {
    /// Stable id from the source (`chatgpt:<conversation id>`); the same item always gets it.
    pub id: String,
    /// What it is, in the source's own words (`conversation`, `note`, `visit`, `watch`…).
    pub kind: String,
    /// The item's own time (created, visited, sent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<DateTime<Utc>>,
    /// Last change, if the source says (a conversation that kept growing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where the received bytes are: `path` or `path#member` or `path#offset`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// Everything else the source says, unrenamed.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
}

impl Record {
    pub fn new(id: impl Into<String>, kind: &str) -> Self {
        Record { id: id.into(), kind: kind.into(), ..Default::default() }
    }
    pub fn at(mut self, t: Option<DateTime<Utc>>) -> Self { self.time = t; self }
    pub fn titled(mut self, t: impl Into<String>) -> Self { self.title = t.into(); self }
    pub fn body(mut self, t: impl Into<String>) -> Self { self.text = t.into(); self }
    pub fn from(mut self, s: impl Into<String>) -> Self { self.source = s.into(); self }
    pub fn with(mut self, k: &str, v: impl Into<Value>) -> Self {
        if !self.extra.is_object() { self.extra = json!({}); }
        self.extra[k] = v.into();
        self
    }
}

/// One turn of a conversation, rendered into a doc's Markdown.
pub struct Turn { pub who: String, pub time: Option<DateTime<Utc>>, pub text: String }

pub fn render_turns(turns: &[Turn]) -> String {
    let mut s = String::new();
    for t in turns {
        let text = t.text.trim();
        if text.is_empty() { continue; }
        match t.time {
            Some(tm) => s.push_str(&format!("**{}** · {}\n\n", t.who, tm.format("%Y-%m-%d %H:%M"))),
            None => s.push_str(&format!("**{}**\n\n", t.who)),
        }
        s.push_str(text);
        s.push_str("\n\n");
    }
    s
}

// ───────────────────────────── errors, retry ─────────────────────────────

/// What went wrong, classified so the runner knows what to do next.
#[derive(Debug)]
pub enum ConnError {
    /// Try again soon (I/O hiccup, locked DB, network).
    Transient(String),
    /// The source said wait.
    RateLimited(Duration),
    /// A login is needed; retrying will not help until the owner acts.
    AuthNeeded(String),
    /// The source's format moved; raw bytes are kept, the parser needs work.
    SchemaDrift(String),
    /// Bad config or missing input; retrying will not help.
    Fatal(String),
}

impl std::fmt::Display for ConnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnError::Transient(s) => write!(f, "transient: {s}"),
            ConnError::RateLimited(d) => write!(f, "rate limited for {}s", d.as_secs()),
            ConnError::AuthNeeded(s) => write!(f, "auth needed: {s}"),
            ConnError::SchemaDrift(s) => write!(f, "format changed: {s}"),
            ConnError::Fatal(s) => write!(f, "{s}"),
        }
    }
}
impl std::error::Error for ConnError {}

impl From<std::io::Error> for ConnError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        match e.kind() {
            NotFound => ConnError::Fatal(format!("not found: {e}")),
            PermissionDenied => ConnError::Fatal(format!("permission denied: {e}")),
            _ => ConnError::Transient(e.to_string()),
        }
    }
}
impl From<anyhow::Error> for ConnError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            return ConnError::from(std::io::Error::new(io.kind(), format!("{e:#}")));
        }
        ConnError::Transient(format!("{e:#}"))
    }
}
impl From<rusqlite::Error> for ConnError {
    fn from(e: rusqlite::Error) -> Self {
        let s = e.to_string();
        if s.contains("locked") || s.contains("busy") { ConnError::Transient(s) } else { ConnError::SchemaDrift(s) }
    }
}

/// Exponential backoff with full jitter: attempt n (0-based) waits a random time in
/// `[0, min(cap, base·2^n)]`. Jitter comes from the clock's nanoseconds hashed (no RNG crate).
#[derive(Debug, Clone, Copy)]
pub struct Backoff { pub base: Duration, pub cap: Duration, pub tries: u32 }

impl Default for Backoff {
    fn default() -> Self { Backoff { base: Duration::from_secs(2), cap: Duration::from_secs(3600), tries: 4 } }
}

impl Backoff {
    pub fn delay(&self, attempt: u32) -> Duration {
        let max = self.base.saturating_mul(1u32 << attempt.min(20)).min(self.cap);
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let h = blake3::hash(&nanos.to_le_bytes());
        let r = u64::from_le_bytes(h.as_bytes()[..8].try_into().unwrap()) as f64 / u64::MAX as f64;
        max.mul_f64(r)
    }

    /// Run `op` until it succeeds, a non-retryable error comes, or tries run out.
    pub fn retry<T>(&self, mut op: impl FnMut() -> Result<T, ConnError>, sleep: impl Fn(Duration)) -> Result<T, ConnError> {
        let mut n = 0;
        loop {
            match op() {
                Ok(v) => return Ok(v),
                Err(ConnError::Transient(e)) if n + 1 < self.tries => { sleep(self.delay(n)); n += 1; let _ = e; }
                Err(ConnError::RateLimited(d)) if n + 1 < self.tries => { sleep(d.min(self.cap)); n += 1; }
                Err(e) => return Err(e),
            }
        }
    }
}

// ───────────────────────────── where things live ─────────────────────────────

/// The places a connector reads and writes.
#[derive(Debug, Clone)]
pub struct Ctx {
    /// The entity data dir (`~/.entity`): state, health, inbox.
    pub data: PathBuf,
    /// Where records are written (`<data>/self` unless `ENTITY_SELF`).
    pub selfdir: PathBuf,
    /// Where received bytes land (`~/in` unless `ENTITY_IN`).
    pub inbox_root: PathBuf,
    pub node: String,
    /// When false, no events go to `<data>/inbox.jsonl` (tests, dry runs).
    pub events: bool,
}

impl Ctx {
    pub fn new(data: impl Into<PathBuf>, node: &str) -> Self {
        let data = data.into();
        Ctx { selfdir: data.join("self"), inbox_root: data.join("in"), data, node: node.into(), events: true }
    }

    /// From the environment: `ENTITY_DATA` (default `~/.entity`), `ENTITY_SELF`, `ENTITY_IN` (default `~/in`).
    pub fn from_env() -> Self {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
        let data = std::env::var("ENTITY_DATA").map(PathBuf::from).unwrap_or_else(|_| home.join(".entity"));
        let mut cx = Ctx::new(data.clone(), &node_name());
        cx.selfdir = std::env::var("ENTITY_SELF").map(PathBuf::from).unwrap_or_else(|_| data.join("self"));
        cx.inbox_root = std::env::var("ENTITY_IN").map(PathBuf::from).unwrap_or_else(|_| home.join("in"));
        cx
    }

    fn conn_dir(&self, name: &str) -> PathBuf { self.data.join("connectors").join(text::slug(name, 80)) }

    /// Append an event to `<data>/inbox.jsonl`, where the kernel picks it up.
    pub fn emit(&self, kind: &str, body: Value) {
        if !self.events { return; }
        let ev = entity_proto::Event::new(&self.node, "connectors", kind, body);
        let _ = fs::create_dir_all(&self.data);
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(self.data.join("inbox.jsonl")) {
            let _ = writeln!(f, "{}", serde_json::to_string(&ev).unwrap_or_default());
        }
    }
}

/// This machine's node name (`ENTITY_NODE`, else the short hostname), `[A-Za-z0-9_-]` only.
pub fn node_name() -> String {
    let raw = std::env::var("ENTITY_NODE").ok().or_else(|| {
        std::process::Command::new("hostname").arg("-s").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }).unwrap_or_else(|| "node".into());
    let n: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if n.is_empty() { "node".into() } else { n }
}

/// Write `bytes` to `path` atomically (tmp + rename) unless the file already holds exactly
/// those bytes. Returns whether anything was written. No fsync per file (thousands of fsyncs
/// on a spinning disk cost minutes); durability comes from [`Pass::save_state`], which syncs
/// the disk once before the checkpoint moves.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    write_atomic(path, bytes, false)
}

fn write_atomic(path: &Path, bytes: &[u8], fsync: bool) -> std::io::Result<bool> {
    if let Ok(old) = fs::read(path) {
        if old == bytes { return Ok(false); }
    }
    if let Some(d) = path.parent() { fs::create_dir_all(d)?; }
    let tmp = path.with_file_name(format!(".{}.tmp", path.file_name().unwrap_or_default().to_string_lossy()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        if fsync { f.sync_all()?; }
    }
    fs::rename(&tmp, path)?;
    Ok(true)
}

// ───────────────────────────── checkpoint ─────────────────────────────

/// A connector's memory between passes: input fingerprints and free-form cursors.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// Input key → fingerprint (`size:mtime_ns`) when it was last fully processed.
    #[serde(default)]
    pub seen: BTreeMap<String, String>,
    /// Connector-specific cursors (e.g. Chrome's last visit id).
    #[serde(default)]
    pub cursor: BTreeMap<String, Value>,
}

/// `size:mtime_ns` of a file, or None if it cannot be read.
pub fn fingerprint(p: &Path) -> Option<String> {
    let m = fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
    Some(format!("{}:{t}", m.len()))
}

// ───────────────────────────── health ─────────────────────────────

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Health {
    /// `ok`, `auth_needed`, `rate_limited`, `schema_drift`, `failing`, `broken`, `never`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_item: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub runs: u64,
    /// Totals of the last pass.
    #[serde(default)]
    pub last: Counts,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Counts {
    pub new: u64,
    pub changed: u64,
    pub same: u64,
    /// Inputs read this pass / skipped because unchanged / not understood.
    pub inputs: u64,
    pub skipped: u64,
    pub unknown: u64,
    pub ms: u64,
    /// Records per stream this pass (new + changed + same).
    #[serde(default)]
    pub streams: BTreeMap<String, u64>,
}

pub fn read_health(cx: &Ctx, name: &str) -> Health {
    fs::read(cx.conn_dir(name).join("health.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Health { state: "never".into(), ..Default::default() })
}

// ───────────────────────────── a pass ─────────────────────────────

/// How records of a stream are laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layout {
    /// One Markdown file per record: `<stream>/<YYYY>/<YYYY-MM-DD> <title> ~<id>.md`.
    Doc,
    /// One JSONL file per month: `<stream>/<YYYY-MM>.jsonl` (`undated.jsonl` without a time).
    Month,
}

/// The state of one pass of one connector: what it has written and what it remembers.
pub struct Pass<'a> {
    pub cx: &'a Ctx,
    pub name: String,
    pub origin: String,
    pub state: State,
    pub counts: Counts,
    pub span: (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
    /// Unflushed month records: (stream, file name) → id → record.
    pending: BTreeMap<(String, String), BTreeMap<String, Record>>,
    /// Per doc directory: short id → file name (filled on first use).
    doc_index: HashMap<PathBuf, HashMap<String, String>>,
}

impl<'a> Pass<'a> {
    pub fn new(cx: &'a Ctx, name: &str, origin: &str) -> Self {
        let state = fs::read(cx.conn_dir(name).join("state.json")).ok()
            .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Pass { cx, name: name.into(), origin: text::slug(origin, 60), state, counts: Counts::default(), span: (None, None), pending: BTreeMap::new(), doc_index: HashMap::new() }
    }

    fn root(&self, stream: &str) -> PathBuf { self.cx.selfdir.join(&self.origin).join(text::slug(stream, 60)) }

    /// True if the input at `p` (key `key`) changed since it was last processed. When true,
    /// call [`Pass::done`] after its records are put.
    pub fn changed(&mut self, key: &str, p: &Path) -> bool {
        let fp = fingerprint(p).unwrap_or_default();
        if !fp.is_empty() && self.state.seen.get(key) == Some(&fp) { self.counts.skipped += 1; return false; }
        self.counts.inputs += 1;
        true
    }

    /// The input is fully put: remember its fingerprint. The checkpoint is saved only right
    /// after pending records are flushed (data first, checkpoint second: a crash between them
    /// only redoes work, never skips it).
    pub fn done(&mut self, key: &str, p: &Path) -> Result<(), ConnError> {
        if let Some(fp) = fingerprint(p) { self.state.seen.insert(key.into(), fp); }
        if self.pending.values().map(|m| m.len()).sum::<usize>() > 50_000 {
            self.flush()?;
            self.save_state()?;
        }
        Ok(())
    }

    pub fn unknown(&mut self) { self.counts.unknown += 1; }

    /// One input could not be read or understood: count it under its error and go on (its
    /// checkpoint is not advanced, so it is tried again next pass). The pass still succeeds.
    pub fn skip_input(&mut self, e: &ConnError) {
        self.counts.unknown += 1;
        let what = match e { ConnError::SchemaDrift(m) => format!("(format changed) {}", text::clip(m, 80)), e => format!("(unreadable) {}", text::clip(&e.to_string(), 80)) };
        *self.counts.streams.entry(what).or_default() += 1;
    }

    fn note_time(&mut self, r: &Record) {
        if let Some(t) = r.time {
            if self.span.0.is_none_or(|a| t < a) { self.span.0 = Some(t); }
            if self.span.1.is_none_or(|b| t > b) { self.span.1 = Some(t); }
        }
    }

    /// Put one record into a stream.
    pub fn put(&mut self, stream: &str, layout: Layout, r: Record) -> Result<(), ConnError> {
        if r.id.is_empty() { return Ok(()); }
        self.note_time(&r);
        *self.counts.streams.entry(stream.to_string()).or_default() += 1;
        match layout {
            Layout::Month => {
                let file = r.time.map(|t| t.format("%Y-%m.jsonl").to_string()).unwrap_or_else(|| "undated.jsonl".into());
                self.pending.entry((stream.to_string(), file)).or_default().insert(r.id.clone(), r);
                // bound memory on huge inputs (an mbox, a health export); the checkpoint is not
                // advanced here, so a crash redoes this input, idempotently
                if self.pending.values().map(|m| m.len()).sum::<usize>() > 50_000 { self.flush()?; }
                Ok(())
            }
            Layout::Doc => self.put_doc(stream, r),
        }
    }

    fn put_doc(&mut self, stream: &str, r: Record) -> Result<(), ConnError> {
        let short = &blake3::hash(r.id.as_bytes()).to_hex()[..10];
        let (dir, date) = match r.time {
            Some(t) => (self.root(stream).join(t.format("%Y").to_string()), t.format("%Y-%m-%d").to_string()),
            None => (self.root(stream).join("undated"), String::new()),
        };
        let title = text::slug_title(if r.title.is_empty() { &r.kind } else { &r.title }, 60);
        let name = format!("{}{title} ~{short}.md", if date.is_empty() { String::new() } else { format!("{date} ") });
        let idx = self.doc_index.entry(dir.clone()).or_insert_with(|| {
            let mut m = HashMap::new();
            if let Ok(rd) = fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if let Some(i) = n.rfind(" ~") { m.insert(n[i + 2..].trim_end_matches(".md").to_string(), n); }
                }
            }
            m
        });
        let old = idx.insert(short.to_string(), name.clone());
        let bytes = doc_bytes(&r);
        let path = dir.join(&name);
        let renamed = old.as_ref().is_some_and(|o| o != &name);
        let wrote = write_if_changed(&path, &bytes)?;
        if renamed { let _ = fs::remove_file(dir.join(old.as_ref().unwrap())); }
        match (old.is_some(), wrote) {
            (false, _) => self.counts.new += 1,
            (true, true) => self.counts.changed += 1,
            (true, false) => self.counts.same += 1,
        }
        Ok(())
    }

    /// Merge pending month records into their files (by id; a changed record replaces the old line).
    pub fn flush(&mut self) -> Result<(), ConnError> {
        for ((stream, file), recs) in std::mem::take(&mut self.pending) {
            let path = self.root(&stream).join(&file);
            let mut all: BTreeMap<String, String> = BTreeMap::new();
            if let Ok(s) = fs::read_to_string(&path) {
                for l in s.lines().filter(|l| !l.trim().is_empty()) {
                    let id = serde_json::from_str::<Value>(l).ok().and_then(|v| v["id"].as_str().map(String::from)).unwrap_or_else(|| l.to_string());
                    all.insert(id, l.to_string());
                }
            }
            for (id, r) in recs {
                let line = serde_json::to_string(&r).map_err(|e| ConnError::Fatal(e.to_string()))?;
                match all.get(&id) {
                    None => self.counts.new += 1,
                    Some(old) if *old == line => self.counts.same += 1,
                    Some(_) => self.counts.changed += 1,
                }
                all.insert(id, line);
            }
            // sorted by time, then id, so a month file reads as a timeline
            let mut lines: Vec<(String, String, String)> = all.into_iter().map(|(id, l)| {
                let t = serde_json::from_str::<Value>(&l).ok().and_then(|v| v["time"].as_str().map(String::from)).unwrap_or_default();
                (t, id, l)
            }).collect();
            lines.sort();
            let mut out = String::new();
            for (_, _, l) in lines { out.push_str(&l); out.push('\n'); }
            write_if_changed(&path, out.as_bytes())?;
        }
        Ok(())
    }

    pub fn save_state(&self) -> Result<(), ConnError> {
        let b = serde_json::to_vec_pretty(&self.state).map_err(|e| ConnError::Fatal(e.to_string()))?;
        // every record written so far reaches the disk before the checkpoint says it did
        #[cfg(unix)]
        unsafe { libc::sync() };
        write_atomic(&self.cx.conn_dir(&self.name).join("state.json"), &b, true)?;
        Ok(())
    }
}

/// A doc: one line of JSON front matter (valid YAML), then the title and the text.
fn doc_bytes(r: &Record) -> Vec<u8> {
    let mut head = r.clone();
    head.text = String::new();
    let mut s = format!("---\n{}\n---\n", serde_json::to_string(&head).unwrap_or_default());
    if !r.title.is_empty() { s.push_str(&format!("\n# {}\n", r.title.replace('\n', " "))); }
    if !r.text.is_empty() { s.push('\n'); s.push_str(r.text.trim_end()); s.push('\n'); }
    s.into_bytes()
}

/// Read a doc back (front matter + body). Used by tests and by anything that wants the record.
pub fn read_doc(path: &Path) -> Option<Record> {
    let s = fs::read_to_string(path).ok()?;
    let rest = s.strip_prefix("---\n")?;
    let (head, body) = rest.split_once("\n---\n")?;
    let mut r: Record = serde_json::from_str(head).ok()?;
    let body = body.trim_start_matches('\n');
    let body = if !r.title.is_empty() { body.strip_prefix(&format!("# {}\n", r.title.replace('\n', " "))).unwrap_or(body) } else { body };
    r.text = body.trim_start_matches('\n').trim_end().to_string();
    Some(r)
}

// ───────────────────────────── connectors ─────────────────────────────

/// A connector: one source of the owner's life. `run` is one idempotent pass.
pub trait Connector {
    /// The instance name (`claude-code`, `takeout-main`); state and health are keyed by it.
    fn name(&self) -> String;
    /// The physical origin the bytes came from (`mac`, `google-main`, `chatgpt`).
    fn origin(&self) -> String;
    /// Discover inputs, skip unchanged ones, parse and put records.
    fn run(&self, pass: &mut Pass) -> Result<(), ConnError>;
}

/// The result of one pass, as reported to the owner.
#[derive(Debug, Clone, Serialize)]
pub struct Report { pub name: String, pub health: Health, pub span: (Option<DateTime<Utc>>, Option<DateTime<Utc>>) }

/// Run one pass of `c` with retries on transient errors, then record health and emit events:
/// `import.done {source, connector, count, changed, span, ms}` when something new arrived,
/// `connector.health {connector, state, error}` when the state changed.
pub fn run_once(cx: &Ctx, c: &dyn Connector, backoff: Backoff) -> Report {
    let name = c.name();
    let t0 = Instant::now();
    let prev = read_health(cx, &name);
    let mut last_pass: Option<(Counts, (Option<DateTime<Utc>>, Option<DateTime<Utc>>))> = None;
    let res = backoff.retry(|| {
        let mut p = Pass::new(cx, &name, &c.origin());
        let r = c.run(&mut p).and_then(|_| p.flush()).and_then(|_| p.save_state());
        last_pass = Some((p.counts.clone(), p.span));
        r
    }, std::thread::sleep);
    let (mut counts, span) = last_pass.unwrap_or_default();
    counts.ms = t0.elapsed().as_millis() as u64;
    let now = Utc::now();
    let mut h = Health { runs: prev.runs + 1, last_attempt: Some(now), last: counts.clone(), ..prev.clone() };
    match &res {
        Ok(()) => {
            h.state = "ok".into();
            h.error.clear();
            h.failures = 0;
            h.last_ok = Some(now);
            if let Some(b) = span.1 { if h.newest_item.is_none_or(|n| b > n) { h.newest_item = Some(b); } }
        }
        Err(e) => {
            h.failures = prev.failures + 1;
            h.error = e.to_string();
            h.state = match e {
                ConnError::AuthNeeded(_) => "auth_needed",
                ConnError::RateLimited(_) => "rate_limited",
                ConnError::SchemaDrift(_) => "schema_drift",
                _ if h.failures >= 5 => "broken",
                _ => "failing",
            }.into();
        }
    }
    let _ = fs::create_dir_all(cx.conn_dir(&name));
    let _ = write_if_changed(&cx.conn_dir(&name).join("health.json"), &serde_json::to_vec_pretty(&h).unwrap_or_default());
    if res.is_ok() && counts.new + counts.changed > 0 {
        cx.emit("import.done", json!({
            "source": text::slug(&c.origin(), 60), "connector": name, "count": counts.new, "changed": counts.changed,
            "span": [span.0, span.1], "ms": counts.ms, "streams": counts.streams,
        }));
    }
    if h.state != prev.state {
        cx.emit("connector.health", json!({"connector": name, "state": h.state, "was": prev.state, "error": h.error}));
    }
    Report { name, health: h, span }
}

/// Load `<data>/connectors.json` (instances the owner set up), or None.
pub fn load_config(cx: &Ctx) -> Result<Option<Vec<conn::Spec>>> {
    let p = cx.data.join("connectors.json");
    if !p.exists() { return Ok(None); }
    let v: Value = serde_json::from_slice(&fs::read(&p)?).with_context(|| format!("parse {}", p.display()))?;
    let list = v.get("connectors").cloned().unwrap_or(v);
    Ok(Some(serde_json::from_value(list).context("connectors.json: expected a list of {name, kind, paths, …}")?))
}

#[cfg(test)]
mod tests;
