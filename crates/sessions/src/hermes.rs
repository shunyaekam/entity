//! Hermes agent (`~/.hermes/state.db`): SQLite database holding `sessions` and `messages`.
//! Read-only; never writes to Hermes's database. Each session's path is `<db>#<session_id>`.
use crate::{prompt, seen, step};
use entity_proto::{LineType, Session, Time, TranscriptLine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn dbs(home: &Path) -> Vec<PathBuf> {
    let p = home.join(".hermes/state.db");
    if p.is_file() { vec![p] } else { vec![] }
}

fn ts(v: Option<f64>) -> Option<Time> {
    let f = v?;
    if !f.is_finite() || f <= 0.0 { return None; }
    let secs = f.trunc() as i64;
    let nanos = ((f.fract()) * 1e9).clamp(0.0, 999_999_999.0) as u32;
    chrono::DateTime::from_timestamp(secs, nanos)
}

pub fn sessions(db: &Path, node: &str) -> anyhow::Result<Vec<Session>> {
    let c = crate::cursor::ro_live(db)?;
    // Grab first user prompt per session in one scan.
    let mut first_prompts: HashMap<String, String> = HashMap::new();
    if let Ok(mut mq) = c.prepare(
        "SELECT session_id, content FROM messages WHERE role = 'user' AND content IS NOT NULL AND length(trim(content)) > 0 ORDER BY id ASC",
    ) {
        if let Ok(rows) = mq.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for (sid, content) in rows.flatten() {
                first_prompts.entry(sid).or_insert_with(|| crate::clip(&content.trim().replace('\n', " "), 200));
            }
        }
    }

    let mut q = c.prepare(
        "SELECT id, source, model, parent_session_id, started_at, ended_at, last_activity_at, \
         message_count, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, \
         cwd, title, hidden FROM sessions WHERE message_count > 0 AND COALESCE(hidden, 0) = 0",
    )?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1).unwrap_or_default(),
            r.get::<_, Option<String>>(2).unwrap_or(None),
            r.get::<_, Option<String>>(3).unwrap_or(None),
            r.get::<_, Option<f64>>(4).unwrap_or(None),
            r.get::<_, Option<f64>>(5).unwrap_or(None),
            r.get::<_, Option<f64>>(6).unwrap_or(None),
            r.get::<_, i64>(7).unwrap_or(0),
            r.get::<_, i64>(8).unwrap_or(0),
            r.get::<_, i64>(9).unwrap_or(0),
            r.get::<_, i64>(10).unwrap_or(0),
            r.get::<_, i64>(11).unwrap_or(0),
            r.get::<_, i64>(12).unwrap_or(0),
            r.get::<_, Option<String>>(13).unwrap_or(None),
            r.get::<_, Option<String>>(14).unwrap_or(None),
        ))
    })?;

    let mut out = vec![];
    for row in rows.flatten() {
        let (id, source, model, parent, started_at, ended_at, last_at, msg_cnt, inp, outp, cr, cw, reas, cwd, title) = row;
        let mut s = Session {
            id: id.clone(),
            engine: "hermes".into(),
            node: node.into(),
            path: format!("{}#{id}", db.display()),
            ..Default::default()
        };
        s.model = model.filter(|m| !m.trim().is_empty());
        s.parent = parent.filter(|p| !p.trim().is_empty());
        s.cwd = cwd.filter(|c| !c.trim().is_empty());
        s.title = title.filter(|t| !t.trim().is_empty());
        s.first = first_prompts.get(&id).cloned();
        if s.title.is_none() { s.title = s.first.clone(); }
        seen(&mut s, ts(started_at));
        seen(&mut s, ts(ended_at));
        seen(&mut s, ts(last_at));
        s.steps = msg_cnt.max(0) as u64;
        s.turns = (msg_cnt.max(0) as u64 + 1) / 2;
        s.usage.input = inp.max(0) as u64;
        s.usage.output = outp.max(0) as u64;
        s.usage.cache_read = cr.max(0) as u64;
        s.usage.cache_write = cw.max(0) as u64;
        s.usage.reasoning = reas.max(0) as u64;
        if matches!(source.as_str(), "cron" | "background" | "heartbeat" | "system") {
            s.origin = Some("exec".into());
        } else {
            s.origin = Some("human".into());
        }
        out.push(s);
    }
    Ok(out)
}

pub fn transcript(db: &Path, s: &mut Session) -> anyhow::Result<Vec<TranscriptLine>> {
    let c = crate::cursor::ro_live(db)?;
    let mut q = c.prepare(
        "SELECT role, content, tool_calls, tool_name, timestamp FROM messages WHERE session_id = ?1 ORDER BY id ASC",
    )?;
    let rows = q.query_map([&s.id], |r| {
        Ok((
            r.get::<_, String>(0).unwrap_or_default(),
            r.get::<_, Option<String>>(1).unwrap_or(None),
            r.get::<_, Option<String>>(2).unwrap_or(None),
            r.get::<_, Option<String>>(3).unwrap_or(None),
            r.get::<_, Option<f64>>(4).unwrap_or(None),
        ))
    })?;

    let mut out = vec![];
    s.turns = 0;
    for row in rows.flatten() {
        let (role, content, tool_calls, tool_name, timestamp) = row;
        let t = ts(timestamp);
        seen(s, t);
        let text = content.unwrap_or_default();
        match role.as_str() {
            "user" => {
                if !text.trim().is_empty() {
                    prompt(s, &text);
                    out.push(step(s, t, LineType::User, json!(text)));
                }
            }
            "assistant" => {
                if !text.trim().is_empty() {
                    out.push(step(s, t, LineType::Text, json!(text)));
                }
                if let Some(raw_tc) = tool_calls.filter(|x| !x.trim().is_empty()) {
                    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw_tc) {
                        for tc in arr {
                            let name = tc["function"]["name"].as_str().or_else(|| tc["name"].as_str()).unwrap_or("tool");
                            let args = tc["function"]["arguments"].as_str()
                                .and_then(|a| serde_json::from_str::<Value>(a).ok())
                                .unwrap_or_else(|| tc.get("arguments").or_else(|| tc.get("input")).cloned().unwrap_or(Value::Null));
                            out.push(step(s, t, LineType::ToolCall, json!({
                                "id": tc["id"],
                                "name": name,
                                "input": args,
                            })));
                        }
                    }
                }
            }
            "tool" => {
                if !text.trim().is_empty() {
                    out.push(step(s, t, LineType::ToolResult, json!({
                        "name": tool_name.unwrap_or_else(|| "tool".into()),
                        "content": crate::clip(&text, 4000),
                    })));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}
