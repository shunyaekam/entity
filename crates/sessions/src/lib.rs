//! Agent sessions: the owner's coding-agent chats as things.
//!
//! Every engine keeps its own store on disk, and those files are the only interface all of them
//! share (docs/research/agent-sessions.md §3). This crate reads them **read-only** and turns each
//! session into a `proto::Session` (status, cwd, engine, node, last activity, tokens) whose steps
//! are `proto::TranscriptLine`s:
//!
//! | engine | store | read |
//! |---|---|---|
//! | claude | `~/.claude/projects/<cwd>/<id>.jsonl` (+ `<id>/subagents/[workflows/<wf>/]*.jsonl`) | incremental, by byte offset |
//! | codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` (+ `session_index.jsonl` titles) | incremental |
//! | gemini | `~/.gemini/tmp/<sha256(cwd)\|slug>/chats/session-*.json[l]` | whole file |
//! | antigravity | `~/.gemini/antigravity-cli/conversations/<id>.db` | list only (blobs not decoded) |
//! | cursor | `Cursor/User/globalStorage/state.vscdb` (`cursorDiskKV`) | sqlite, read-only, immutable |
//!
//! Nothing here writes to an engine's store. The index of what was read lives in entity's data
//! dir (`sessions/index.json`) and can be thrown away.
use entity_proto::{LineType, Session, Time, TranscriptLine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub mod agy;
pub mod claude;
pub mod codex;
pub mod cursor;
pub mod follow;
pub mod fts;
pub mod gemini;
pub mod hermes;
pub mod index;
pub mod pack;
pub mod search;
pub mod t3;

pub use fts::{project_name, FtsHit, FtsIndex};
pub use index::Index;

/// The engines whose stores are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Claude, Codex, Gemini, Antigravity, Cursor, Hermes, T3 }

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Claude, Kind::Codex, Kind::Gemini, Kind::Antigravity, Kind::Cursor, Kind::Hermes, Kind::T3];
    pub fn name(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Gemini => "gemini",
            Kind::Antigravity => "antigravity",
            Kind::Cursor => "cursor",
            Kind::Hermes => "hermes",
            Kind::T3 => "t3",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "claude" => Kind::Claude,
            "codex" => Kind::Codex,
            "gemini" => Kind::Gemini,
            "antigravity" | "agy" => Kind::Antigravity,
            "cursor" => Kind::Cursor,
            "hermes" => Kind::Hermes,
            "t3" | "t3code" => Kind::T3,
            _ => return None,
        })
    }
    /// Line-based stores are read incrementally; the rest are re-read whole when they change.
    pub fn incremental(self) -> bool { matches!(self, Kind::Claude | Kind::Codex) }
}

/// Where the stores are: one home directory (tests point it at a fixture tree).
#[derive(Debug, Clone)]
pub struct Roots { pub home: PathBuf }

impl Roots {
    pub fn home() -> Self { Self { home: std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| ".".into()) } }

    /// Every session file of every engine, with its kind. Cursor is one database holding many sessions.
    pub fn discover(&self) -> Vec<(Kind, PathBuf)> {
        let h = &self.home;
        let mut out = vec![];
        for p in walk(&h.join(".claude/projects"), 6) {
            if ext(&p) == "jsonl" { out.push((Kind::Claude, p)); }
        }
        for dir in [".codex/sessions", ".codex/archived_sessions"] {
            for p in walk(&h.join(dir), 4) {
                if ext(&p) == "jsonl" && name(&p).starts_with("rollout-") { out.push((Kind::Codex, p)); }
            }
        }
        for p in walk(&h.join(".gemini/tmp"), 3) {
            let parent_is_chats = p.parent().and_then(|d| d.file_name()).is_some_and(|n| n == "chats");
            if parent_is_chats && name(&p).starts_with("session-") && matches!(ext(&p), "json" | "jsonl") { out.push((Kind::Gemini, p)); }
        }
        let mut seen_agy: std::collections::HashSet<String> = std::collections::HashSet::new();
        for dir in [".gemini/antigravity/conversations", ".gemini/antigravity-cli/conversations"] {
            for p in walk(&h.join(dir), 1) {
                if ext(&p) == "db" {
                    let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                    if seen_agy.insert(id) { out.push((Kind::Antigravity, p)); }
                }
            }
        }
        for dir in [".gemini/antigravity/brain", ".gemini/antigravity-cli/brain"] {
            let brain = h.join(dir);
            if let Ok(rd) = std::fs::read_dir(&brain) {
                let mut entries: Vec<_> = rd.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    let id = e.file_name().to_string_lossy().to_string();
                    if seen_agy.contains(&id) { continue; }
                    let logs = e.path().join(".system_generated/logs");
                    let full = logs.join("transcript_full.jsonl");
                    let compact = logs.join("transcript.jsonl");
                    let chosen = if full.is_file() { Some(full) } else if compact.is_file() { Some(compact) } else { None };
                    if let Some(tf) = chosen {
                        if seen_agy.insert(id) { out.push((Kind::Antigravity, tf)); }
                    }
                }
            }
        }
        for db in cursor::dbs(h) { out.push((Kind::Cursor, db)); }
        for db in hermes::dbs(h) { out.push((Kind::Hermes, db)); }
        for db in t3::dbs(h) { out.push((Kind::T3, db)); }
        out
    }
}

fn ext(p: &Path) -> &str { p.extension().and_then(|e| e.to_str()).unwrap_or("") }
fn name(p: &Path) -> &str { p.file_name().and_then(|e| e.to_str()).unwrap_or("") }

/// Files under `dir`, at most `depth` levels down, skipping symlinks (stores never need them).
pub fn walk(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() && depth > 1 { out.extend(walk(&e.path(), depth - 1)); } else if t.is_file() { out.push(e.path()); }
    }
    out.sort();
    out
}

/// A line-by-line reader of one engine's store format. It updates the session's facts as it goes
/// and returns the steps it found. `mark` is the small state carried between incremental reads.
pub trait Reader {
    fn line(&mut self, raw: &str, s: &mut Session) -> Vec<TranscriptLine>;
    fn mark(&self) -> String { String::new() }
}

pub fn reader(kind: Kind, mark: &str) -> Box<dyn Reader> {
    match kind {
        Kind::Codex => Box::new(codex::Codex::default()),
        _ => Box::new(claude::Claude { last_msg: mark.to_string() }),
    }
}

/// A fresh session for a file, before anything is read.
pub fn blank(kind: Kind, node: &str, path: &Path) -> Session {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    // Codex: rollout-<ts>-<uuid>; the uuid is the last 36 chars.
    let id = if kind == Kind::Codex && stem.len() >= 36 {
        stem[stem.len() - 36..].to_string()
    } else if kind == Kind::Antigravity && ext(path) == "jsonl" {
        // .../brain/<id>/.system_generated/logs/transcript*.jsonl -> extract <id>
        path.ancestors()
            .find(|a| a.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "brain"))
            .and_then(|a| a.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or(stem)
            .to_string()
    } else {
        stem.to_string()
    };
    Session { id, engine: kind.name().into(), node: node.into(), path: path.display().to_string(), ..Default::default() }
}

/// Read a whole session (facts + every step). For `show`, `search`, handoff packs.
pub fn read(kind: Kind, node: &str, path: &Path) -> anyhow::Result<(Session, Vec<TranscriptLine>)> {
    let mut s = blank(kind, node, path);
    match kind {
        Kind::Claude | Kind::Codex => {
            let mut r = reader(kind, "");
            let mut lines = vec![];
            follow::each_line(path, 0, |raw| lines.extend(r.line(raw, &mut s)))?;
            if kind == Kind::Claude { claude::finish(&mut s, path); }
            Ok((s, lines))
        }
        Kind::Gemini => gemini::read(&mut s, path).map(|l| (s, l)),
        Kind::Antigravity => agy::read(&mut s, path).map(|l| (s, l)),
        Kind::Cursor => anyhow::bail!("a cursor database holds many sessions; use cursor::sessions / cursor::transcript"),
        Kind::Hermes => anyhow::bail!("a hermes database holds many sessions; use hermes::sessions / hermes::transcript"),
        Kind::T3 => anyhow::bail!("a t3 database holds many sessions; use t3::sessions / t3::transcript"),
    }
}

/// One step of a session.
pub(crate) fn step(s: &Session, time: Option<Time>, t: LineType, content: Value) -> TranscriptLine {
    TranscriptLine {
        time: time.or(s.last).unwrap_or_else(entity_proto::now),
        agent: s.key(),
        parent: s.parent.as_ref().map(|p| format!("{}:{p}", s.engine)),
        model: s.model.clone().unwrap_or_else(|| s.engine.clone()),
        r#type: t,
        content,
        fork_at: None,
    }
}

pub(crate) fn time(v: &Value) -> Option<Time> {
    v.as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&chrono::Utc))
        .or_else(|| v.as_i64().and_then(|n| if n > 10_000_000_000 { chrono::DateTime::from_timestamp_millis(n) } else { chrono::DateTime::from_timestamp(n, 0) }))
}

/// Move `last` (and `started`) forward with a record's time.
pub(crate) fn seen(s: &mut Session, t: Option<Time>) {
    if let Some(t) = t {
        if s.started.is_none_or(|x| t < x) { s.started = Some(t); }
        if s.last.is_none_or(|x| t > x) { s.last = Some(t); }
    }
}

/// Clip to `n` bytes on a char boundary.
pub fn clip(s: &str, n: usize) -> String {
    if s.len() <= n { return s.into(); }
    let mut end = n;
    while !s.is_char_boundary(end) { end -= 1; }
    format!("{}…", &s[..end])
}

pub(crate) fn clip_value(v: &Value, n: usize) -> Value {
    match v { Value::String(s) => json!(clip(s, n)), Value::Null => Value::Null, other => json!(clip(&other.to_string(), n)) }
}

/// A prompt the owner typed (not a slash-command echo or an injected reminder): sets `first`, counts a turn.
pub(crate) fn prompt(s: &mut Session, text: &str) {
    let t = text.trim();
    let noise = t.is_empty() || t.starts_with("<command-") || t.starts_with("<local-command") || t.starts_with("<system-reminder")
        || t.starts_with("Caveat: ") || t.starts_with("<environment_context") || t.starts_with("<user_instructions") || t.starts_with("# AGENTS.md");
    if noise { return; }
    s.turns += 1;
    if s.first.is_none() { s.first = Some(clip(&t.replace('\n', " "), 200)); }
}

/// The text of a step, for search and packs (empty for steps with no words).
pub fn text_of(l: &TranscriptLine) -> String {
    match l.r#type {
        LineType::Text | LineType::User => l.content.as_str().map(String::from).unwrap_or_else(|| l.content.to_string()),
        LineType::ToolCall => format!("{} {}", l.content["name"].as_str().unwrap_or("tool"), match &l.content["input"] { Value::String(s) => s.clone(), v => v.to_string() }),
        LineType::ToolResult => match &l.content["content"] { Value::String(s) => s.clone(), v => v.to_string() },
        _ => l.content.to_string(),
    }
}

/// Two (or more) sessions on one topic as one view: steps interleaved by time; each step keeps
/// its `agent` (= the session key) so provenance stays visible. Nothing is written back.
pub fn merge(transcripts: Vec<Vec<TranscriptLine>>) -> Vec<TranscriptLine> {
    let mut all: Vec<TranscriptLine> = transcripts.into_iter().flatten().collect();
    all.sort_by_key(|l| l.time); // stable: same-time steps keep their own session order
    all
}

/// Does this text look like a rate or usage limit? (Same phrases as `entity_engines::looks_limited`.)
pub fn looks_limited(text: &str) -> bool {
    let t = text.to_lowercase();
    ["rate limit", "rate_limit", "usage limit", "limit reached", "hit your limit", "quota", "429", "too many requests", "resource_exhausted"]
        .iter().any(|p| t.contains(p))
}
