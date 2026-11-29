//! Coding-agent sessions: Claude Code, Codex, Gemini CLI, Cursor. Local files, no auth.
//! Each session becomes one doc (`<origin>/<agent>/<YYYY>/<date> <title> ~<id>.md`);
//! with `mirror`, append-only logs are also copied byte-exact into `in/<origin>/live/<agent>/`
//! (Claude Code deletes sessions after 30 days by default, so the copy is the real backup).
use crate::text::{self, clip};
use crate::{land, ConnError, Connector, Layout, Pass, Record, Turn};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Agent { ClaudeCode, Codex, GeminiCli, Cursor }

impl Agent {
    pub fn kind(&self) -> &'static str {
        match self { Agent::ClaudeCode => "claude-code", Agent::Codex => "codex", Agent::GeminiCli => "gemini-cli", Agent::Cursor => "cursor" }
    }
    /// Where the agent keeps sessions on this machine.
    pub fn default_paths(&self) -> Vec<PathBuf> {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        match self {
            Agent::ClaudeCode => vec![home.join(".claude/projects")],
            Agent::Codex => vec![home.join(".codex/sessions"), home.join(".codex/archived_sessions")],
            Agent::GeminiCli => vec![home.join(".gemini/tmp")],
            Agent::Cursor => vec![
                home.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb"),
                home.join(".config/Cursor/User/globalStorage/state.vscdb"),
            ],
        }
    }
    fn wants(&self, rel: &str) -> bool {
        let base = rel.rsplit('/').next().unwrap_or(rel);
        match self {
            Agent::ClaudeCode => base.ends_with(".jsonl"),
            Agent::Codex => base.ends_with(".jsonl") || base.ends_with(".jsonl.zst"),
            Agent::GeminiCli => (rel.contains("chats/") && base.ends_with(".json")) || base == "logs.json",
            Agent::Cursor => base == "state.vscdb",
        }
    }
    fn append_only(&self) -> bool { matches!(self, Agent::ClaudeCode | Agent::Codex) }
}

pub struct AgentLogs { pub name: String, pub agent: Agent, pub paths: Vec<PathBuf>, pub origin: String, pub mirror: bool }

impl Connector for AgentLogs {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        let mut any = false;
        for root in &self.paths {
            if !root.exists() { continue; }
            any = true;
            let files: Vec<(PathBuf, String)> = if root.is_file() {
                vec![(root.clone(), root.file_name().unwrap_or_default().to_string_lossy().into())]
            } else {
                walkdir::WalkDir::new(root).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file())
                    .map(|e| (e.path().to_path_buf(), e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")))
                    .filter(|(_, rel)| self.agent.wants(rel)).collect()
            };
            for (path, rel) in files {
                let key = path.to_string_lossy().to_string();
                if !p.changed(&key, &path) { continue; }
                if self.mirror && self.agent.append_only() {
                    let top = root.file_name().unwrap_or_default().to_string_lossy();
                    let dst = p.cx.inbox_root.join(&p.origin).join("live").join(self.agent.kind()).join(&*top).join(&rel);
                    land::mirror(&path, &dst).map_err(ConnError::from)?;
                }
                let recs = match self.agent {
                    Agent::ClaudeCode => claude_code(&path).map(|r| vec![r]),
                    Agent::Codex => codex(&path).map(|r| vec![r]),
                    Agent::GeminiCli => gemini_cli(&path),
                    Agent::Cursor => cursor(&path),
                };
                match recs {
                    Ok(rs) => for r in rs.into_iter().flatten() { p.put(self.agent.kind(), Layout::Doc, r)?; },
                    Err(e) if matches!(e, ConnError::Transient(_)) => return Err(e),
                    Err(_) => { p.unknown(); continue; }
                }
                p.done(&key, &path)?;
            }
        }
        if !any { return Err(ConnError::Fatal(format!("no {} sessions at {:?}", self.agent.kind(), self.paths))); }
        Ok(())
    }
}

fn lines_of(path: &Path) -> Result<String, ConnError> {
    let f = std::fs::File::open(path)?;
    let mut s = String::new();
    if path.extension().is_some_and(|e| e == "zst") {
        let mut d = ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(f)).map_err(|e| ConnError::SchemaDrift(format!("zstd: {e}")))?;
        let mut b = Vec::new();
        d.read_to_end(&mut b)?;
        s = String::from_utf8_lossy(&b).into_owned();
    } else {
        let mut b = Vec::new();
        std::io::BufReader::new(f).read_to_end(&mut b)?;
        s.push_str(&String::from_utf8_lossy(&b));
    }
    Ok(s)
}

/// One line describing a tool call: `→ Bash: cargo test`.
fn tool_line(name: &str, input: &Value) -> String {
    let input = match input { Value::String(s) => serde_json::from_str(s).unwrap_or(Value::String(s.clone())), v => v.clone() };
    let arg = ["command", "cmd", "file_path", "path", "pattern", "url", "query", "description", "prompt"].iter()
        .find_map(|k| input.get(*k)).map(|v| match v { Value::String(s) => s.clone(), Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "), v => v.to_string() })
        .or_else(|| input.as_str().map(String::from)).unwrap_or_default();
    let arg = arg.replace('\n', " ");
    format!("→ `{name}` {}", clip(arg.trim(), 160))
}

fn push(turns: &mut Vec<Turn>, who: &str, time: Option<chrono::DateTime<chrono::Utc>>, text: String) {
    if text.trim().is_empty() { return; }
    if let Some(last) = turns.last_mut() {
        if last.who == who { last.text.push_str("\n\n"); last.text.push_str(text.trim()); return; }
    }
    turns.push(Turn { who: who.into(), time, text: text.trim().into() });
}

fn finish(id: String, kind: &str, title: String, turns: Vec<Turn>, first: Option<chrono::DateTime<chrono::Utc>>, last: Option<chrono::DateTime<chrono::Utc>>, src: &Path, extra: Value) -> Option<Record> {
    if turns.is_empty() { return None; }
    let title = if title.trim().is_empty() { turns.iter().find(|t| t.who == "you").map(|t| t.text.lines().next().unwrap_or("").to_string()).unwrap_or_default() } else { title };
    let mut r = Record::new(id, "session").at(first.or(turns[0].time)).titled(clip(title.trim(), 100)).body(crate::render_turns(&turns)).from(src.to_string_lossy());
    r.updated = last;
    r.extra = extra;
    r = r.with("agent", kind).with("turns", turns.len());
    Some(r)
}

/// A Claude Code session file (`~/.claude/projects/<project>/<session>.jsonl`).
pub fn claude_code(path: &Path) -> Result<Option<Record>, ConnError> {
    let s = lines_of(path)?;
    let (mut turns, mut title, mut first, mut last) = (Vec::new(), String::new(), None, None);
    let mut extra = serde_json::json!({});
    for l in s.lines() {
        let Ok(o) = serde_json::from_str::<Value>(l) else { continue };
        let t = o["timestamp"].as_str().and_then(text::iso);
        if t.is_some() { if first.is_none() { first = t; } last = t; }
        for k in ["sessionId", "cwd", "gitBranch", "version"] {
            if extra.get(k).is_none() { if let Some(v) = o.get(k).filter(|v| v.is_string()) { extra[k] = v.clone(); } }
        }
        match o["type"].as_str() {
            Some("summary") => { if let Some(s) = o["summary"].as_str() { title = s.into(); } }
            Some("user") if o["isMeta"] != true => {
                let c = &o["message"]["content"];
                let txt = match c {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                push(&mut turns, "you", t, txt);
            }
            Some("assistant") => {
                if extra.get("model").is_none() { if let Some(m) = o["message"]["model"].as_str() { extra["model"] = m.into(); } }
                let mut parts = Vec::new();
                for b in o["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") => parts.push(b["text"].as_str().unwrap_or("").to_string()),
                        Some("tool_use") => parts.push(tool_line(b["name"].as_str().unwrap_or("?"), &b["input"])),
                        _ => {}
                    }
                }
                push(&mut turns, "claude", t, parts.join("\n"));
            }
            _ => {}
        }
    }
    let stem = path.file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".jsonl").to_string();
    Ok(finish(format!("claude-code:{stem}"), "claude-code", title, turns, first, last, path, extra))
}

fn codex_user_noise(t: &str) -> bool {
    let t = t.trim_start();
    ["<environment_context>", "<user_instructions>", "<permissions", "# AGENTS.md", "<INSTRUCTIONS>", "<turn_aborted>", "<user_shell_command>"].iter().any(|p| t.starts_with(p))
}

/// A Codex rollout (`~/.codex/sessions/YYYY/MM/DD/rollout-….jsonl[.zst]`).
pub fn codex(path: &Path) -> Result<Option<Record>, ConnError> {
    let s = lines_of(path)?;
    let (mut turns, mut first, mut last) = (Vec::new(), None, None);
    let mut extra = serde_json::json!({});
    let mut id = None;
    for l in s.lines() {
        let Ok(o) = serde_json::from_str::<Value>(l) else { continue };
        let t = o["timestamp"].as_str().and_then(text::iso);
        if t.is_some() { if first.is_none() { first = t; } last = t; }
        let (ty, pl) = if o.get("payload").is_some() { (o["type"].as_str().unwrap_or(""), &o["payload"]) } else { ("response_item", &o) };
        match ty {
            "session_meta" => {
                id = pl["id"].as_str().map(String::from);
                for k in ["cwd", "originator", "cli_version", "model_provider"] { if let Some(v) = pl.get(k).filter(|v| v.is_string()) { extra[k] = v.clone(); } }
                if let Some(ts) = pl["timestamp"].as_str().and_then(text::iso) { first = Some(ts); }
            }
            "turn_context" => { if let Some(m) = pl["model"].as_str() { extra["model"] = m.into(); } }
            "response_item" => match pl["type"].as_str() {
                Some("message") => {
                    let role = pl["role"].as_str().unwrap_or("");
                    let txt = pl["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
                    match role {
                        "user" if !codex_user_noise(&txt) => push(&mut turns, "you", t, txt),
                        "assistant" => push(&mut turns, "codex", t, txt),
                        _ => {}
                    }
                }
                Some("function_call") => push(&mut turns, "codex", t, tool_line(pl["name"].as_str().unwrap_or("?"), &pl["arguments"])),
                Some("custom_tool_call") => push(&mut turns, "codex", t, tool_line(pl["name"].as_str().unwrap_or("?"), &pl["input"])),
                Some("local_shell_call") => push(&mut turns, "codex", t, tool_line("shell", &pl["action"])),
                _ => {}
            },
            _ => {}
        }
    }
    // one doc per rollout file: a resumed or forked session writes a new file under the same
    // session id, and each file holds turns the others do not
    let stem = path.file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".zst").trim_end_matches(".jsonl").to_string();
    if let Some(id) = id { extra["session"] = id.into(); }
    Ok(finish(format!("codex:{stem}"), "codex", String::new(), turns, first, last, path, extra))
}

/// Gemini CLI: `~/.gemini/tmp/<project>/chats/session-*.json` (whole sessions) or `logs.json` (prompts only).
pub fn gemini_cli(path: &Path) -> Result<Vec<Option<Record>>, ConnError> {
    let v: Value = serde_json::from_str(&lines_of(path)?).map_err(|e| ConnError::SchemaDrift(e.to_string()))?;
    let content = |c: &Value| match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|x| x["text"].as_str().or(x.as_str())).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    };
    if let Some(msgs) = v["messages"].as_array() {
        let mut turns = Vec::new();
        for m in msgs {
            let t = m["timestamp"].as_str().and_then(text::iso);
            match m["type"].as_str() {
                Some("user") => push(&mut turns, "you", t, content(&m["content"])),
                Some("gemini") | Some("model") => {
                    let mut s = content(&m["content"]);
                    for c in m["toolCalls"].as_array().into_iter().flatten() { s.push('\n'); s.push_str(&tool_line(c["name"].as_str().unwrap_or("?"), &c["args"])); }
                    push(&mut turns, "gemini", t, s)
                }
                _ => {}
            }
        }
        let id = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let extra = serde_json::json!({"project": v["projectHash"], "session": v["sessionId"]});
        return Ok(vec![finish(format!("gemini-cli:{id}"), "gemini-cli", String::new(), turns, v["startTime"].as_str().and_then(text::iso), v["lastUpdated"].as_str().and_then(text::iso), path, extra)]);
    }
    let Some(list) = v.as_array() else { return Err(ConnError::SchemaDrift("gemini logs: not a list".into())) };
    let mut by: std::collections::BTreeMap<String, Vec<Turn>> = Default::default();
    for m in list {
        let sid = m["sessionId"].as_str().unwrap_or("unknown").to_string();
        let t = m["timestamp"].as_str().and_then(text::iso);
        let msg = m["message"].as_str().unwrap_or("").trim().to_string();
        if !msg.is_empty() { by.entry(sid).or_default().push(Turn { who: "you".into(), time: t, text: msg }); }
    }
    Ok(by.into_iter().map(|(sid, turns)| {
        let (f, l) = (turns.first().and_then(|t| t.time), turns.last().and_then(|t| t.time));
        let project = path.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        finish(format!("gemini-cli-prompts:{project}:{sid}"), "gemini-cli", String::new(), turns, f, l, path, serde_json::json!({"prompts_only": true}))
    }).collect())
}

/// Cursor's `state.vscdb` (SQLite, `cursorDiskKV`): composer chats. Read from a copy, so the
/// running app's lock and WAL never block or get touched.
pub fn cursor(path: &Path) -> Result<Vec<Option<Record>>, ConnError> {
    let tmp = std::env::temp_dir().join(format!("entity-cursor-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let db = tmp.join("state.vscdb");
    std::fs::copy(path, &db)?;
    for ext in ["-wal", "-shm"] {
        let s = PathBuf::from(format!("{}{ext}", path.display()));
        if s.exists() { let _ = std::fs::copy(&s, tmp.join(format!("state.vscdb{ext}"))); }
    }
    let out = (|| -> Result<Vec<Option<Record>>, ConnError> {
        let c = rusqlite::Connection::open(&db)?;
        let get = |k: &str| -> Option<Value> {
            c.query_row("SELECT value FROM cursorDiskKV WHERE key = ?1", [k], |r| r.get::<_, Option<String>>(0)).ok().flatten()
                .and_then(|s| serde_json::from_str(&s).ok())
        };
        let mut st = c.prepare("SELECT key, value FROM cursorDiskKV WHERE key LIKE 'composerData:%'")?;
        let rows: Vec<(String, Option<String>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|r| r.ok()).collect();
        let mut out = Vec::new();
        for (key, val) in rows {
            let Some(v) = val.and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
            let cid = key.trim_start_matches("composerData:").to_string();
            let mut turns = Vec::new();
            let mut bubble = |b: &Value| {
                let who = match b["type"].as_i64() { Some(1) => "you", Some(2) => "cursor", _ => return };
                let t = b["createdAt"].as_str().and_then(text::iso).or_else(|| b["createdAt"].as_i64().and_then(text::unix_millis));
                let mut s = b["text"].as_str().unwrap_or("").to_string();
                if let Some(tf) = b["toolFormerData"].as_object() {
                    s.push('\n');
                    s.push_str(&tool_line(tf.get("name").and_then(|n| n.as_str()).unwrap_or("tool"), tf.get("rawArgs").unwrap_or(&Value::Null)));
                }
                push(&mut turns, who, t, s);
            };
            if let Some(conv) = v["conversation"].as_array().filter(|a| !a.is_empty()) {
                for b in conv { bubble(b); }
            } else {
                for h in v["fullConversationHeadersOnly"].as_array().into_iter().flatten() {
                    if let Some(bid) = h["bubbleId"].as_str() { if let Some(b) = get(&format!("bubbleId:{cid}:{bid}")) { bubble(&b); } }
                }
            }
            let first = v["createdAt"].as_i64().and_then(text::unix_millis);
            let last = v["lastUpdatedAt"].as_i64().and_then(text::unix_millis);
            out.push(finish(format!("cursor:{cid}"), "cursor", v["name"].as_str().unwrap_or("").to_string(), turns, first, last, path, serde_json::json!({})));
        }
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    out
}
