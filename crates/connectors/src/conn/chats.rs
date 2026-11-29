//! AI chat exports: ChatGPT (Settings → Data controls → Export) and Claude.ai (Settings →
//! Privacy → Export). Both are zips with `conversations.json`; read in place.
use crate::text::{self, clip};
use crate::tree::Tree;
use crate::{ConnError, Connector, Layout, Pass, Record, Turn};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Vendor { ChatGpt, ClaudeAi }

pub struct ChatExport { pub name: String, pub vendor: Vendor, pub paths: Vec<PathBuf>, pub origin: String }

/// Call `f(source, key, fingerprint path, bytes)` for each `conversations.json` under `p`
/// (a zip, a folder, or the file itself).
pub fn each_json(p: &Path, file: &str, pass: &mut Pass, mut f: impl FnMut(&mut Pass, &str, &[u8]) -> Result<(), ConnError>) -> Result<(), ConnError> {
    if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        let key = p.to_string_lossy().to_string();
        if !pass.changed(&key, p) { return Ok(()); }
        f(pass, &key, &std::fs::read(p)?)?;
        return pass.done(&key, p);
    }
    for t in crate::tree::open_all(&[p.to_path_buf()]).map_err(|e| ConnError::Fatal(format!("{e:#}")))? {
        for e in t.files()?.into_iter().filter(|e| e.rel.rsplit('/').next() == Some(file)) {
            let (key, fp) = t.key(&e.rel);
            if !pass.changed(&key, &fp) { continue; }
            let b = t.read(&e.rel)?;
            f(pass, &t.source(&e.rel), &b)?;
            pass.done(&key, &fp)?;
        }
    }
    Ok(())
}

impl Connector for ChatExport {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        for path in &self.paths {
            if !path.exists() { return Err(ConnError::Fatal(format!("{} not found", path.display()))); }
            let vendor = self.vendor;
            each_json(path, "conversations.json", p, |p, src, bytes| {
                let v: Value = serde_json::from_slice(bytes).map_err(|e| ConnError::SchemaDrift(format!("conversations.json: {e}")))?;
                let Some(list) = v.as_array() else { return Err(ConnError::SchemaDrift("conversations.json is not a list".into())) };
                for c in list {
                    let r = match vendor { Vendor::ChatGpt => chatgpt(c, src), Vendor::ClaudeAi => claude_ai(c, src) };
                    match r { Some(r) => p.put(stream(vendor), Layout::Doc, r)?, None => p.unknown() }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

fn stream(v: Vendor) -> &'static str { match v { Vendor::ChatGpt => "chatgpt", Vendor::ClaudeAi => "claude-ai" } }

/// One ChatGPT conversation: walk from `current_node` up the `mapping` tree, so only the
/// branch the owner last saw is kept (edits and regenerations make the tree branch).
pub fn chatgpt(c: &Value, src: &str) -> Option<Record> {
    let id = c["conversation_id"].as_str().or(c["id"].as_str())?;
    let map = c["mapping"].as_object()?;
    let mut node = c["current_node"].as_str().map(String::from).or_else(|| {
        // no current node: follow first children from the root
        let root = map.iter().find(|(_, n)| n["parent"].is_null()).map(|(k, _)| k.clone())?;
        let mut k = root;
        while let Some(ch) = map.get(&k).and_then(|n| n["children"].as_array()).and_then(|a| a.last()).and_then(|x| x.as_str()) { k = ch.to_string(); }
        Some(k)
    });
    let mut chain = Vec::new();
    let mut guard = 0;
    while let Some(k) = node {
        guard += 1;
        if guard > 100_000 { break; }
        let Some(n) = map.get(&k) else { break };
        chain.push(n);
        node = n["parent"].as_str().map(String::from);
    }
    chain.reverse();
    let mut turns = Vec::new();
    let mut model = None;
    for n in chain {
        let m = &n["message"];
        if m.is_null() || m["metadata"]["is_visually_hidden_from_conversation"] == true { continue; }
        let who = match m["author"]["role"].as_str() { Some("user") => "you", Some("assistant") => "chatgpt", Some("tool") => "tool", _ => continue };
        if model.is_none() { model = m["metadata"]["model_slug"].as_str().map(String::from); }
        let ct = &m["content"];
        let txt = match ct["content_type"].as_str() {
            Some("text") | Some("multimodal_text") | None => ct["parts"].as_array().into_iter().flatten().map(|p| match p {
                Value::String(s) => s.clone(),
                Value::Object(o) => match o.get("content_type").and_then(|x| x.as_str()) {
                    Some("image_asset_pointer") => "[image]".into(),
                    Some("audio_transcription") => o.get("text").and_then(|x| x.as_str()).unwrap_or("").into(),
                    _ => String::new(),
                },
                _ => String::new(),
            }).collect::<Vec<_>>().join("\n"),
            Some("code") => format!("```\n{}\n```", ct["text"].as_str().unwrap_or("")),
            Some("execution_output") | Some("tether_quote") | Some("tether_browsing_display") => clip(ct["text"].as_str().or(ct["result"].as_str()).unwrap_or(""), 400).to_string(),
            _ => String::new(),
        };
        if who == "tool" && txt.trim().is_empty() { continue; }
        let t = text::unix_secs(&m["create_time"]);
        turns.push(Turn { who: who.into(), time: t, text: txt });
    }
    let mut r = Record::new(format!("chatgpt:{id}"), "conversation").at(text::unix_secs(&c["create_time"]))
        .titled(c["title"].as_str().unwrap_or("").to_string()).body(crate::render_turns(&turns)).from(src);
    r.updated = text::unix_secs(&c["update_time"]);
    r.url = Some(format!("https://chatgpt.com/c/{id}"));
    r = r.with("turns", turns.len());
    if let Some(m) = model { r = r.with("model", m); }
    if let Some(g) = c["gizmo_id"].as_str() { r = r.with("gizmo", g); }
    Some(r)
}

/// One Claude.ai conversation (`chat_messages` in order).
pub fn claude_ai(c: &Value, src: &str) -> Option<Record> {
    let id = c["uuid"].as_str()?;
    let mut turns = Vec::new();
    for m in c["chat_messages"].as_array().into_iter().flatten() {
        let who = match m["sender"].as_str() { Some("human") => "you", Some("assistant") => "claude", _ => continue };
        let mut txt = m["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
        if txt.trim().is_empty() { txt = m["text"].as_str().unwrap_or("").to_string(); }
        for a in m["attachments"].as_array().into_iter().flatten().chain(m["files"].as_array().into_iter().flatten()) {
            if let Some(n) = a["file_name"].as_str() { txt.push_str(&format!("\n[attachment: {n}]")); }
        }
        turns.push(Turn { who: who.into(), time: m["created_at"].as_str().and_then(text::iso), text: txt });
    }
    let mut r = Record::new(format!("claude-ai:{id}"), "conversation").at(c["created_at"].as_str().and_then(text::iso))
        .titled(c["name"].as_str().unwrap_or("").to_string()).body(crate::render_turns(&turns)).from(src);
    r.updated = c["updated_at"].as_str().and_then(text::iso);
    r.url = Some(format!("https://claude.ai/chat/{id}"));
    Some(r.with("turns", turns.len()))
}

/// Which vendor wrote this `conversations.json`?
pub fn sniff(bytes: &[u8]) -> Option<Vendor> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200_000)]);
    if head.contains("\"mapping\"") { Some(Vendor::ChatGpt) } else if head.contains("\"chat_messages\"") { Some(Vendor::ClaudeAi) } else { None }
}

/// Peek into a path for a `conversations.json` and sniff its vendor.
pub fn detect(p: &Path) -> Option<Vendor> {
    if p.is_file() && p.extension().is_some_and(|e| e == "json") { return sniff(&std::fs::read(p).ok()?); }
    let t = Tree::open(p).ok()?;
    let e = t.files().ok()?.into_iter().find(|e| e.rel.rsplit('/').next() == Some("conversations.json"))?;
    sniff(&t.read(&e.rel).ok()?)
}
