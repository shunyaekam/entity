//! Gemini CLI: `~/.gemini/tmp/<project>/chats/session-<ts>-<id8>.json[l]`.
//!
//! Older builds write one JSON object `{sessionId, projectHash, startTime, lastUpdated, messages[]}`;
//! newer ones write JSONL: a header line, then messages (a message re-appended with the same `id`
//! replaces the earlier one), `{"$set":{…}}` patches the header, `{"$rewindTo":"<id>"}` drops that
//! message and everything after it. The cwd is not stored: the folder is `sha256(cwd)` (older) or
//! a slug from `~/.gemini/projects.json` (newer), so it is resolved against known project paths.
use crate::{clip_value, prompt, seen, step, time};
use entity_proto::{LineType, Session, TranscriptLine, Usage};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn read(s: &mut Session, path: &Path) -> anyhow::Result<Vec<TranscriptLine>> {
    let text = std::fs::read_to_string(path)?;
    let (header, messages) = parse(&text);
    if let Some(id) = header["sessionId"].as_str() { s.id = id.into(); }
    if let Some(t) = header["summary"].as_str() { s.title = Some(t.into()); }
    seen(s, time(&header["startTime"]));
    seen(s, time(&header["lastUpdated"]));
    if s.cwd.is_none() {
        let home = path.ancestors().nth(5).map(Path::to_path_buf); // <home>/.gemini/tmp/<p>/chats/<file>
        let folder = path.parent().and_then(Path::parent).and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
        if let Some(h) = home { s.cwd = slug_cwd(&h, folder); }
    }
    let mut out = vec![];
    let mut last_user = false;
    for m in &messages {
        let t = time(&m["timestamp"]);
        seen(s, t);
        match m["type"].as_str().unwrap_or_default() {
            "user" => {
                let c = content(&m["content"]);
                prompt(s, &c);
                out.push(step(s, t, LineType::User, json!(c)));
                last_user = true;
            }
            "gemini" | "model" | "assistant" => {
                if let Some(model) = m["model"].as_str() { s.model = Some(model.into()); }
                let c = content(&m["content"]);
                if !c.is_empty() { out.push(step(s, t, LineType::Text, json!(c))); }
                for call in m["toolCalls"].as_array().into_iter().flatten() {
                    out.push(step(s, t, LineType::ToolCall, json!({"id": call["id"], "name": call["name"], "input": call["args"]})));
                    if !call["result"].is_null() {
                        out.push(step(s, t, LineType::ToolResult, json!({"id": call["id"], "content": clip_value(&call["result"], 2000)})));
                    }
                }
                let k = &m["tokens"];
                let n = |x: &str| k[x].as_u64().unwrap_or(0);
                s.usage.add(&Usage { input: n("input").saturating_sub(n("cached")), output: n("output"), cache_read: n("cached"), cache_write: 0, reasoning: n("thoughts") });
                last_user = false;
            }
            "error" => {
                let c = content(&m["content"]);
                if crate::looks_limited(&c) { s.limit = Some("quota".into()); }
            }
            _ => {}
        }
    }
    s.open = last_user;
    s.steps = out.len() as u64;
    Ok(out)
}

fn content(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str().or(p.as_str())).collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// (header, messages) from either format.
fn parse(text: &str) -> (Value, Vec<Value>) {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if v.is_object() && v.get("messages").is_some() {
            let msgs = v["messages"].as_array().cloned().unwrap_or_default();
            return (v, msgs);
        }
    }
    let mut header = Map::new();
    let mut msgs: Vec<Value> = vec![];
    for l in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        if let Some(set) = v["$set"].as_object() {
            for (k, x) in set { header.insert(k.clone(), x.clone()); }
        } else if let Some(id) = v["$rewindTo"].as_str() {
            if let Some(i) = msgs.iter().position(|m| m["id"] == id) { msgs.truncate(i); }
        } else if v.get("type").is_some() && v.get("id").is_some() {
            match msgs.iter().position(|m| m["id"] == v["id"]) { Some(i) => msgs[i] = v, None => msgs.push(v) }
        } else if let Some(o) = v.as_object() {
            for (k, x) in o { header.insert(k.clone(), x.clone()); }
        }
    }
    (Value::Object(header), msgs)
}

/// `projects.json` maps project paths to slugs; a slug folder resolves back to its path.
fn slug_cwd(home: &Path, folder: &str) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join(".gemini/projects.json")).ok()?).ok()?;
    v["projects"].as_object()?.iter().find(|(_, slug)| slug.as_str() == Some(folder)).map(|(p, _)| p.clone())
}

/// The folder name an older Gemini CLI uses for a cwd.
pub fn project_hash(cwd: &str) -> String {
    Sha256::digest(cwd.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The hash folder of a Gemini session file, if it is one.
pub fn hash_folder(path: &str) -> Option<String> {
    let p = Path::new(path);
    let f = p.parent()?.parent()?.file_name()?.to_str()?;
    (f.len() == 64 && f.bytes().all(|b| b.is_ascii_hexdigit())).then(|| f.to_string())
}
