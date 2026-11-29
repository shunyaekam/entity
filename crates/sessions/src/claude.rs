//! Claude Code: `~/.claude/projects/<cwd with non-alnum → '-'>/<session>.jsonl`.
//!
//! The conversation is the `user` and `assistant` records; the many other record types are
//! bookkeeping and are skipped. A streamed API message is written as several `assistant` records
//! with the same `message.id`, so usage is counted once per id (the `mark`). A limit shows up as an
//! assistant record with `isApiErrorMessage`, `apiErrorStatus: 429` and `quotaLimits` (with
//! `resetsAt` in epoch seconds). Subagent threads live in `<session>/subagents/agent-*.jsonl`.
use crate::{clip_value, prompt, seen, step, time, Reader};
use entity_proto::{LineType, Session, TranscriptLine, Usage};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Default)]
pub struct Claude { pub last_msg: String }

impl Reader for Claude {
    fn mark(&self) -> String { self.last_msg.clone() }

    fn line(&mut self, raw: &str, s: &mut Session) -> Vec<TranscriptLine> {
        let Ok(v) = serde_json::from_str::<Value>(raw) else { return vec![] };
        if s.cwd.is_none() { if let Some(c) = v["cwd"].as_str() { s.cwd = Some(c.into()); } }
        match v["type"].as_str().unwrap_or_default() {
            "ai-title" => { if let Some(t) = v["aiTitle"].as_str() { s.title = Some(t.into()); } vec![] }
            "summary" => { if s.title.is_none() { s.title = v["summary"].as_str().map(String::from); } vec![] }
            "user" if v["isMeta"] != true => {
                let t = time(&v["timestamp"]);
                // "human" anywhere wins; else the first origin seen (sdk = headless `claude -p`)
                match v["turnOrigin"].as_str() {
                    Some("human") => s.origin = Some("human".into()),
                    Some(o) if s.origin.is_none() => s.origin = Some(o.into()),
                    _ => {}
                }
                seen(s, t);
                let c = &v["message"]["content"];
                let mut out = vec![];
                if let Some(text) = c.as_str() {
                    prompt(s, text);
                    out.push(step(s, t, LineType::User, json!(text)));
                } else {
                    for b in c.as_array().into_iter().flatten() {
                        match b["type"].as_str().unwrap_or_default() {
                            "tool_result" => out.push(step(s, t, LineType::ToolResult, json!({"id": b["tool_use_id"], "content": clip_value(&b["content"], 2000)}))),
                            "text" => {
                                let text = b["text"].as_str().unwrap_or_default();
                                prompt(s, text);
                                out.push(step(s, t, LineType::User, json!(text)));
                            }
                            _ => {}
                        }
                    }
                }
                if !out.is_empty() { s.open = true; }
                s.steps += out.len() as u64;
                out
            }
            "assistant" => {
                let t = time(&v["timestamp"]);
                seen(s, t);
                let m = &v["message"];
                if v["isApiErrorMessage"] == true || v["apiErrorStatus"] == 429 || v["error"] == "rate_limit" {
                    let q = if v["quotaLimits"].is_object() { &v["quotaLimits"] } else { &v["apiErrorParams"]["rate_limit_info"] };
                    let limited = v["apiErrorStatus"] == 429 || v["error"] == "rate_limit" || q["status"] == "rejected";
                    let text = m["content"][0]["text"].as_str().unwrap_or("api error").to_string();
                    if limited {
                        s.limit = Some(q["rateLimitType"].as_str().or(v["error"].as_str()).unwrap_or("rate_limit").into());
                        s.limited_until = time(&q["resetsAt"]);
                    }
                    s.open = false;
                    s.steps += 1;
                    return vec![step(s, t, LineType::Text, json!({"error": text, "limited": limited, "resets_at": s.limited_until}))];
                }
                let model = m["model"].as_str().unwrap_or_default();
                if !model.is_empty() && model != "<synthetic>" {
                    s.model = Some(model.into());
                    // a real reply after a limit means the limit is over
                    s.limit = None;
                    s.limited_until = None;
                }
                let id = m["id"].as_str().unwrap_or_default();
                if !id.is_empty() && id != self.last_msg {
                    self.last_msg = id.into();
                    let u = &m["usage"];
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    s.usage.add(&Usage { input: n("input_tokens"), output: n("output_tokens"), cache_read: n("cache_read_input_tokens"), cache_write: n("cache_creation_input_tokens"), reasoning: 0 });
                }
                let mut out = vec![];
                let mut tool = false;
                for b in m["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str().unwrap_or_default() {
                        "text" => out.push(step(s, t, LineType::Text, b["text"].clone())),
                        "tool_use" => { tool = true; out.push(step(s, t, LineType::ToolCall, json!({"id": b["id"], "name": b["name"], "input": b["input"]}))) }
                        _ => {}
                    }
                }
                if !out.is_empty() { s.open = tool || m["stop_reason"] == "tool_use"; }
                s.steps += out.len() as u64;
                out
            }
            _ => vec![],
        }
    }
}

/// Facts that come from where the file is, not what it says: subagent threads point at their parent.
pub fn finish(s: &mut Session, path: &Path) {
    let comps: Vec<&str> = path.iter().filter_map(|c| c.to_str()).collect();
    if let Some(i) = comps.iter().position(|c| *c == "subagents") {
        if i >= 1 {
            s.parent = Some(comps[i - 1].to_string());
            s.title.get_or_insert_with(|| "subagent".into());
        }
    }
}
