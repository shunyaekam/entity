//! Codex: `~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`, each line `{timestamp, type, payload}`.
//!
//! Words come from `event_msg` (`user_message`, `agent_message`), tools from `response_item`
//! (`function_call`, `custom_tool_call` and their `_output`s), the turn state from `task_started` /
//! `task_complete` / `turn_aborted`. `token_count` carries cumulative usage and the rate-limit
//! window (`used_percent`, `resets_at`, `rate_limit_reached_type`), so a limit is visible before the wall.
//! Titles live outside the file, in `~/.codex/session_index.jsonl` (`id`, `thread_name`).
use crate::{clip_value, prompt, seen, step, time, Reader};
use entity_proto::{LineType, Session, TranscriptLine, Usage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
pub struct Codex;

impl Reader for Codex {
    fn line(&mut self, raw: &str, s: &mut Session) -> Vec<TranscriptLine> {
        let Ok(v) = serde_json::from_str::<Value>(raw) else { return vec![] };
        let t = time(&v["timestamp"]);
        let p = &v["payload"];
        let kind = (v["type"].as_str().unwrap_or_default(), p["type"].as_str().unwrap_or_default());
        if kind.0 != "session_meta" { seen(s, t); }
        let out = match kind {
            ("session_meta", _) => {
                if let Some(id) = p["id"].as_str() { s.id = id.into(); }
                if let Some(c) = p["cwd"].as_str() { s.cwd = Some(c.into()); }
                s.origin = p["originator"].as_str().map(String::from);
                seen(s, time(&p["timestamp"]).or(t));
                if let Some(parent) = p["source"]["subagent"]["thread_spawn"]["parent_thread_id"].as_str() { s.parent = Some(parent.into()); }
                vec![]
            }
            ("turn_context", _) => {
                if let Some(m) = p["model"].as_str() { s.model = Some(m.into()); }
                if s.cwd.is_none() { s.cwd = p["cwd"].as_str().map(String::from); }
                vec![]
            }
            ("event_msg", "user_message") => {
                let text = p["message"].as_str().unwrap_or_default();
                prompt(s, text);
                s.open = true;
                vec![step(s, t, LineType::User, json!(text))]
            }
            ("event_msg", "agent_message") => vec![step(s, t, LineType::Text, p["message"].clone())],
            ("event_msg", "task_started") => { s.open = true; vec![] }
            ("event_msg", "task_complete") | ("event_msg", "turn_aborted") => { s.open = false; vec![] }
            ("event_msg", "token_count") => {
                let u = &p["info"]["total_token_usage"];
                if u.is_object() {
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    let (cached, reasoning) = (n("cached_input_tokens"), n("reasoning_output_tokens"));
                    // cumulative: replace, never add
                    s.usage = Usage { input: n("input_tokens").saturating_sub(cached), output: n("output_tokens").saturating_sub(reasoning), cache_read: cached, cache_write: 0, reasoning };
                }
                limits(s, &p["rate_limits"]);
                vec![]
            }
            ("event_msg", "error") => {
                let msg = p["message"].as_str().unwrap_or("codex error");
                if crate::looks_limited(msg) { s.limit = Some("usage_limit".into()); s.open = false; }
                vec![step(s, t, LineType::Text, json!({"error": msg, "limited": s.limit.is_some()}))]
            }
            ("response_item", "function_call") | ("response_item", "custom_tool_call") | ("response_item", "local_shell_call") => {
                let input = if p["arguments"].is_null() { p["input"].clone() } else { p["arguments"].clone() };
                let input = input.as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or(input);
                vec![step(s, t, LineType::ToolCall, json!({"id": p["call_id"], "name": p["name"].as_str().unwrap_or("shell"), "input": input}))]
            }
            ("response_item", "function_call_output") | ("response_item", "custom_tool_call_output") => {
                vec![step(s, t, LineType::ToolResult, json!({"id": p["call_id"], "content": clip_value(&p["output"], 2000)}))]
            }
            _ => vec![],
        };
        s.steps += out.len() as u64;
        out
    }
}

/// `rate_limits` from a token_count: limited when the window is used up or Codex says it was reached.
fn limits(s: &mut Session, r: &Value) {
    if !r.is_object() { return; }
    let reached = r["rate_limit_reached_type"].as_str().filter(|x| !x.is_empty());
    let full = ["primary", "secondary"].iter().find(|w| r[**w]["used_percent"].as_f64().is_some_and(|u| u >= 100.0));
    match (reached, full) {
        (None, None) => { s.limit = None; s.limited_until = None; }
        (kind, w) => {
            let w = w.copied().unwrap_or("primary");
            s.limit = Some(kind.unwrap_or(w).to_string());
            s.limited_until = time(&r[w]["resets_at"]);
        }
    }
}

/// `session_index.jsonl`: id → thread name (last line wins).
pub fn titles(home: &Path) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let p = home.join(".codex/session_index.jsonl");
    let _ = crate::follow::each_line(&p, 0, |l| {
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if let (Some(id), Some(n)) = (v["id"].as_str(), v["thread_name"].as_str()) { m.insert(id.to_string(), n.to_string()); }
        }
    });
    m
}
