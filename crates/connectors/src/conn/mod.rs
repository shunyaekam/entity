//! The connectors this build knows, how they are configured, and how an export is recognized.
use crate::Connector;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub mod agents;
pub mod apple;
pub mod chats;
pub mod chrome;
pub mod exec;
pub mod formats;
pub mod takeout;
pub mod whatsapp;

/// Every kind, with a one-line description (for `entity connect --kinds`).
pub const KINDS: &[(&str, &str)] = &[
    ("takeout", "Google Takeout of one account (folder or zips): mail, calendar, contacts, chrome, keep, my activity, youtube, maps, timeline, photos, chat, gemini"),
    ("apple", "Apple privacy export / iCloud Notes + Contacts exports / Health export.xml"),
    ("chatgpt", "ChatGPT data export (zip or conversations.json)"),
    ("claude-ai", "Claude.ai data export (zip or conversations.json)"),
    ("claude-code", "Claude Code sessions (~/.claude/projects), live"),
    ("codex", "Codex sessions (~/.codex/sessions, .jsonl and .jsonl.zst), live"),
    ("gemini-cli", "Gemini CLI sessions (~/.gemini/tmp), live"),
    ("cursor", "Cursor composer chats (state.vscdb), live"),
    ("chrome", "Chrome history + bookmarks on this machine, live (cursor on visit time)"),
    ("whatsapp", "WhatsApp 'Export chat' files (.txt or .zip)"),
    ("exec", "any tool run as a subprocess that writes into in/<origin>/live/<name>/ (icloudpd, mbsync…)"),
];

/// One configured connector instance (an entry of `<data>/connectors.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Spec {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub paths: Vec<String>,
    /// The physical origin (`mac`, `google-main`); default: this node for live kinds, else the kind.
    #[serde(default)]
    pub origin: Option<String>,
    /// Seconds between passes in `--watch` (default: 60 for live kinds, 6 h otherwise).
    #[serde(default)]
    pub every: Option<u64>,
    /// Also copy raw append-only logs into `in/<origin>/live/` (agent logs). Default true.
    #[serde(default)]
    pub mirror: Option<bool>,
    /// exec: the command; `{out}` is replaced by the landing folder.
    #[serde(default)]
    pub cmd: Vec<String>,
    /// exec: seconds before the tool is killed (default 3600).
    #[serde(default)]
    pub timeout: Option<u64>,
    /// exec: extra environment variables passed through.
    #[serde(default)]
    pub env: Vec<String>,
}

impl Spec {
    pub fn new(name: &str, kind: &str, paths: &[PathBuf], origin: Option<String>) -> Self {
        Spec { name: name.into(), kind: kind.into(), paths: paths.iter().map(|p| p.to_string_lossy().into()).collect(), origin, every: None, mirror: None, cmd: vec![], timeout: None, env: vec![] }
    }
    pub fn live(&self) -> bool { matches!(self.kind.as_str(), "claude-code" | "codex" | "gemini-cli" | "cursor" | "chrome") }
    pub fn every(&self) -> Duration { Duration::from_secs(self.every.unwrap_or(if self.live() { 60 } else { 6 * 3600 })) }
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") { Some(r) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(r), None => PathBuf::from(p) }
}

/// Build a connector from its spec.
pub fn build(s: &Spec, node: &str) -> anyhow::Result<Box<dyn Connector>> {
    let paths: Vec<PathBuf> = s.paths.iter().map(|p| expand(p)).collect();
    let origin = s.origin.clone().unwrap_or_else(|| if s.live() { node.to_string() } else { s.kind.clone() });
    let name = s.name.clone();
    let agent = |a: agents::Agent| -> Box<dyn Connector> {
        let paths = if paths.is_empty() { a.default_paths() } else { paths.clone() };
        Box::new(agents::AgentLogs { name: name.clone(), agent: a, paths, origin: origin.clone(), mirror: s.mirror.unwrap_or(true) })
    };
    Ok(match s.kind.as_str() {
        "takeout" => Box::new(takeout::Takeout { name, paths, origin }),
        "apple" => Box::new(apple::Apple { name, paths, origin }),
        "chatgpt" => Box::new(chats::ChatExport { name, vendor: chats::Vendor::ChatGpt, paths, origin }),
        "claude-ai" => Box::new(chats::ChatExport { name, vendor: chats::Vendor::ClaudeAi, paths, origin }),
        "claude-code" => agent(agents::Agent::ClaudeCode),
        "codex" => agent(agents::Agent::Codex),
        "gemini-cli" => agent(agents::Agent::GeminiCli),
        "cursor" => agent(agents::Agent::Cursor),
        "chrome" => Box::new(chrome::Chrome { name, paths: if paths.is_empty() { chrome::default_paths() } else { paths }, origin }),
        "whatsapp" => Box::new(whatsapp::WhatsApp { name, paths, origin }),
        "exec" => Box::new(exec::Exec { name, cmd: s.cmd.clone(), origin, timeout: Duration::from_secs(s.timeout.unwrap_or(3600)), env: s.env.clone() }),
        k => anyhow::bail!("unknown connector kind {k:?} (see `entity connect --kinds`)"),
    })
}

/// Live connectors that apply to this machine (their default paths exist), used when
/// `<data>/connectors.json` does not exist.
pub fn defaults() -> Vec<Spec> {
    let mut v = Vec::new();
    for a in [agents::Agent::ClaudeCode, agents::Agent::Codex, agents::Agent::GeminiCli, agents::Agent::Cursor] {
        if a.default_paths().iter().any(|p| p.exists()) { v.push(Spec::new(a.kind(), a.kind(), &[], None)); }
    }
    if chrome::default_paths().iter().any(|p| p.exists()) { v.push(Spec::new("chrome", "chrome", &[], None)); }
    v
}

/// Which kind of export is at `p`? (for `entity import <path>`)
pub fn detect(p: &Path) -> Option<&'static str> {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
    if name.contains("WhatsApp") || name == "_chat.txt" { return Some("whatsapp"); }
    if let Some(v) = chats::detect(p) { return Some(match v { chats::Vendor::ChatGpt => "chatgpt", chats::Vendor::ClaudeAi => "claude-ai" }); }
    if p.is_dir() {
        let has = |sub: &str| p.join(sub).exists();
        if has("projects") && p.ends_with(".claude") || name == "projects" && p.parent().is_some_and(|q| q.ends_with(".claude")) { return Some("claude-code"); }
        if name == "sessions" || name == "archived_sessions" || walk_has(p, |n| n.starts_with("rollout-") && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))) { return Some("codex"); }
        if has("History") && has("Preferences") || has("Default/History") { return Some("chrome"); }
    }
    if name == "state.vscdb" { return Some("cursor"); }
    if takeout::detect(p) { return Some("takeout"); }
    if name == "export.xml" || name.contains("apple_health_export") || name.contains("iCloud") || name.contains("Apple") || walk_has(p, |n| n == "Notes Details.csv" || n.ends_with(".vcf") || n == "export.xml") { return Some("apple"); }
    if name.ends_with(".zip") {
        if let Ok(t) = crate::tree::Tree::open(p) {
            if let Ok(f) = t.files() {
                if f.iter().any(|e| { let b = e.rel.rsplit('/').next().unwrap_or(""); b == "Notes Details.csv" || b.ends_with(".vcf") || b == "export.xml" || b.to_ascii_lowercase().ends_with(".zip") }) { return Some("apple"); }
            }
        }
    }
    None
}

fn walk_has(p: &Path, f: impl Fn(&str) -> bool) -> bool {
    p.is_dir() && walkdir::WalkDir::new(p).max_depth(5).into_iter().filter_map(|e| e.ok()).take(5000).any(|e| f(&e.file_name().to_string_lossy()))
}
