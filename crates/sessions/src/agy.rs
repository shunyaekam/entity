//! Antigravity (`agy` / Antigravity IDE / ACP):
//! - `~/.gemini/antigravity/conversations/<id>.db` + `conversation_summaries.db` + `brain/<id>/.system_generated/logs/transcript[_full].jsonl`
//! - `~/.gemini/antigravity-cli/conversations/<id>.db` + `cache/last_conversations.json`
//!
//! Metadata (title, workspace cwd, parent subagent id, timestamps, step count) comes from
//! `conversation_summaries.db` when present, falling back to `cache/last_conversations.json` and
//! the per-conversation `.db`. Full transcripts come from the plain JSONL logs under `brain/<id>/`.
use crate::{prompt, seen, step, time};
use entity_proto::{LineType, Session, Time, TranscriptLine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub parent: Option<String>,
    pub steps: u64,
    pub last: Option<Time>,
}

/// Percent-decode a `file://` URI into a local filesystem path.
fn decode_file_uri(uri: &str) -> Option<String> {
    let raw = uri.strip_prefix("file://")?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let trimmed = s.trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn first_workspace(uris_json: &str) -> Option<String> {
    let arr: Vec<String> = serde_json::from_str(uris_json).ok()?;
    arr.iter().find_map(|u| decode_file_uri(u))
}

fn parse_summary_time(s: &str) -> Option<Time> {
    let t = s.trim();
    if t.is_empty() || t.starts_with("0001-01-01") { return None; }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(t) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    // Go/SQLite format: "2026-12-08 00:30:12.123456+00:00" or "2026-12-08 00:30:12+00:00"
    let iso = t.replacen(' ', "T", 1);
    chrono::DateTime::parse_from_rfc3339(&iso)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(t.split('.').next().unwrap_or(t), "%Y-%m-%d %H:%M:%S")
                .ok()
                .map(|ndt| chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(ndt, chrono::Utc))
        })
}

/// Load `conversation_summaries.db` from one Antigravity root (`~/.gemini/antigravity` or `antigravity-cli`).
pub fn summaries(root: &Path) -> HashMap<String, Summary> {
    let mut out = HashMap::new();
    let db = root.join("conversation_summaries.db");
    let Ok(c) = crate::cursor::ro_live(&db) else { return out };
    let Ok(mut q) = c.prepare(
        "SELECT conversation_id, title, workspace_uris, step_count, last_modified_time, parent_conversation_id FROM conversation_summaries",
    ) else {
        return out;
    };
    let Ok(rows) = q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1).unwrap_or_default(),
            r.get::<_, String>(2).unwrap_or_default(),
            r.get::<_, i64>(3).unwrap_or(0),
            r.get::<_, String>(4).unwrap_or_default(),
            r.get::<_, String>(5).unwrap_or_default(),
        ))
    }) else {
        return out;
    };
    for row in rows.flatten() {
        let (id, title, ws, steps, lmt, parent) = row;
        out.insert(
            id,
            Summary {
                title: (!title.trim().is_empty()).then(|| title.trim().to_string()),
                cwd: first_workspace(&ws),
                parent: (!parent.trim().is_empty()).then(|| parent.trim().to_string()),
                steps: steps.max(0) as u64,
                last: parse_summary_time(&lmt),
            },
        );
    }
    out
}

/// Find the Antigravity root directory (`~/.gemini/antigravity*`) for a conversation `.db` or transcript path.
fn root_for(path: &Path) -> Option<PathBuf> {
    // .../conversations/<id>.db -> parent.parent
    if path.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "conversations") {
        return path.parent()?.parent().map(Path::to_path_buf);
    }
    // .../brain/<id>/.system_generated/logs/transcript*.jsonl -> walk up to `brain` then parent
    for anc in path.ancestors() {
        if anc.file_name().is_some_and(|n| n == "brain") {
            return anc.parent().map(Path::to_path_buf);
        }
    }
    None
}

/// Locate the JSONL transcript file for a conversation under `root/brain/<id>/...`.
pub fn transcript_file(path: &Path, id: &str) -> Option<PathBuf> {
    if path.extension().and_then(|e| e.to_str()) == Some("jsonl") && path.is_file() {
        return Some(path.to_path_buf());
    }
    let root = root_for(path)?;
    let logs = root.join("brain").join(id).join(".system_generated/logs");
    let full = logs.join("transcript_full.jsonl");
    if full.is_file() { return Some(full); }
    let compact = logs.join("transcript.jsonl");
    if compact.is_file() { return Some(compact); }
    None
}

/// Strip Antigravity XML prompt wrappers (`<USER_REQUEST>`, `<t3_code_instructions>`, `<runtime_info>`).
fn clean_user_content(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(a) = s.find("<user_request>") {
        let rest = &s[a + "<user_request>".len()..];
        if let Some(b) = rest.find("</user_request>") {
            s = rest[..b].trim();
        }
    } else if let Some(a) = s.find("<USER_REQUEST>") {
        let rest = &s[a + "<USER_REQUEST>".len()..];
        if let Some(b) = rest.find("</USER_REQUEST>") {
            s = rest[..b].trim();
        }
    }
    if let Some(idx) = s.find("<runtime_info>") {
        s = s[..idx].trim();
    }
    s.to_string()
}

pub fn read(s: &mut Session, path: &Path) -> anyhow::Result<Vec<TranscriptLine>> {
    if let Ok(meta) = std::fs::metadata(path) {
        seen(s, meta.created().ok().map(chrono::DateTime::<chrono::Utc>::from));
        seen(s, meta.modified().ok().map(chrono::DateTime::<chrono::Utc>::from));
    }
    if let Some(root) = root_for(path) {
        if let Some(sum) = summaries(&root).get(&s.id) {
            if let Some(t) = &sum.title { s.title = Some(t.clone()); }
            if let Some(c) = &sum.cwd { s.cwd = Some(c.clone()); }
            if let Some(p) = &sum.parent { s.parent = Some(p.clone()); }
            if sum.steps > 0 { s.steps = sum.steps; }
            seen(s, sum.last);
        }
        if s.cwd.is_none() {
            let cache = root.join("cache/last_conversations.json");
            if let Ok(v) = serde_json::from_str::<Value>(&std::fs::read_to_string(cache).unwrap_or_default()) {
                s.cwd = v.as_object().and_then(|m| m.iter().find(|(_, id)| id.as_str() == Some(&s.id)).map(|(cwd, _)| cwd.clone()));
            }
        }
    }
    if s.steps == 0 && path.extension().and_then(|e| e.to_str()) == Some("db") {
        s.steps = crate::cursor::ro(path)
            .and_then(|c| Ok(c.query_row("select count(*) from steps", [], |r| r.get::<_, i64>(0))?))
            .unwrap_or(0) as u64;
    }

    let mut lines = vec![];
    if let Some(tf) = transcript_file(path, &s.id) {
        if let Ok(f) = File::open(&tf) {
            let mut rdr = BufReader::new(f);
            let mut buf = String::new();
            let mut parsed_steps = 0u64;
            while rdr.read_line(&mut buf).unwrap_or(0) > 0 {
                let raw = buf.trim();
                if raw.is_empty() { buf.clear(); continue; }
                if let Ok(v) = serde_json::from_str::<Value>(raw) {
                    parsed_steps += 1;
                    let t = time(&v["created_at"]);
                    seen(s, t);
                    if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
                        s.model = Some(m.to_string());
                    }
                    if let Some(n) = v["input_tokens"].as_u64() { s.usage.input += n; }
                    if let Some(n) = v["output_tokens"].as_u64() { s.usage.output += n; }
                    if let Some(n) = v["cache_read_tokens"].as_u64() { s.usage.cache_read += n; }

                    match v["type"].as_str().unwrap_or("") {
                        "USER_INPUT" => {
                            let text = clean_user_content(v["content"].as_str().unwrap_or(""));
                            if !text.is_empty() {
                                prompt(s, &text);
                                lines.push(step(s, t, LineType::User, json!(text)));
                            }
                        }
                        "PLANNER_RESPONSE" => {
                            if let Some(text) = v["content"].as_str().map(str::trim).filter(|c| !c.is_empty()) {
                                lines.push(step(s, t, LineType::Text, json!(text)));
                            }
                            if let Some(calls) = v["tool_calls"].as_array() {
                                for tc in calls {
                                    let name = tc["name"].as_str().unwrap_or("tool");
                                    let input = tc.get("arguments").or_else(|| tc.get("input")).cloned().unwrap_or(Value::Null);
                                    lines.push(step(s, t, LineType::ToolCall, json!({
                                        "id": tc["id"],
                                        "name": name,
                                        "input": input,
                                    })));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                buf.clear();
            }
            if parsed_steps > s.steps { s.steps = parsed_steps; }
        }
    }

    s.title.get_or_insert_with(|| {
        s.first.clone().unwrap_or_else(|| "antigravity conversation".into())
    });
    Ok(lines)
}
