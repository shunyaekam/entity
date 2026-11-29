//! The handoff pack: a session's context in a form any engine can take as its first prompt.
//!
//! Engines can't read each other's session files (and native conversion is lossy), so the
//! portable form is words: where the work is, what the owner asked (every prompt), which files
//! were touched, and the newest steps verbatim, filling a byte budget from the end backwards.
//! The target engine is told to check the files before trusting the pack.
use crate::{clip, text_of};
use entity_proto::{LineType, Session, TranscriptLine};
use serde_json::Value;

pub const DEFAULT_BUDGET: usize = 24_000;

/// Paths a tool call touched (Claude/Gemini `file_path`/`path`, Codex `apply_patch` headers).
pub fn files(lines: &[TranscriptLine]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut add = |p: &str| { let p = p.trim(); if !p.is_empty() && !out.iter().any(|x| x == p) { out.push(p.to_string()); } };
    for l in lines.iter().filter(|l| l.r#type == LineType::ToolCall) {
        let i = &l.content["input"];
        for k in ["file_path", "path", "notebook_path", "absolute_path"] {
            if let Some(p) = i[k].as_str() { add(p); }
        }
        let patch = match i { Value::String(s) => s.as_str(), _ => i["input"].as_str().or(i["patch"].as_str()).unwrap_or("") };
        for line in patch.lines() {
            for h in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
                if let Some(p) = line.strip_prefix(h) { add(p); }
            }
        }
    }
    out
}

fn render(l: &TranscriptLine, n: usize) -> Option<String> {
    let who = match l.r#type {
        LineType::User => "owner",
        LineType::Text => "agent",
        LineType::ToolCall => "tool",
        LineType::ToolResult => "result",
        _ => return None,
    };
    let t = text_of(l);
    if t.trim().is_empty() { return None; }
    Some(format!("[{who}] {}", clip(t.trim(), n)))
}

/// The pack for continuing `s` (whose steps are `lines`) in another engine.
pub fn pack(s: &Session, lines: &[TranscriptLine], budget: usize) -> String {
    let mut head = format!(
        "You are taking over a coding session that ran in {} (session {}) on {}.\nWorking directory: {}\n",
        s.engine, s.id, s.node, s.cwd.as_deref().unwrap_or("unknown"),
    );
    if let Some(t) = &s.title { head += &format!("Title: {t}\n"); }
    if let Some(l) = &s.limit {
        head += &format!("It stopped on a {l} limit{}.\n", s.limited_until.map(|t| format!(" (resets {})", t.format("%Y-%m-%d %H:%M UTC"))).unwrap_or_default());
    }
    let prompts: Vec<String> = lines.iter().filter(|l| l.r#type == LineType::User).filter_map(|l| render(l, 600)).collect();
    if !prompts.is_empty() {
        head += "\n## What the owner asked, oldest first\n";
        let skip = prompts.len().saturating_sub(30);
        if skip > 0 { head += &format!("({skip} earlier prompts left out)\n"); }
        for p in &prompts[skip..] { head += p; head += "\n"; }
    }
    let f = files(lines);
    if !f.is_empty() {
        head += "\n## Files the session touched\n";
        for p in f.iter().take(40) { head += &format!("- {p}\n"); }
    }
    let foot = "\nContinue the work from where it stopped. The files on disk are the truth: check their current state before changing anything, and don't redo finished steps.\n";
    let mut room = budget.saturating_sub(head.len() + foot.len() + 40);
    let mut tail: Vec<String> = vec![];
    for l in lines.iter().rev() {
        let Some(r) = render(l, if l.r#type == LineType::ToolResult { 800 } else { 2400 }) else { continue };
        if r.len() + 1 > room { break; }
        room -= r.len() + 1;
        tail.push(r);
    }
    tail.reverse();
    let mut out = head;
    if !tail.is_empty() {
        out += &format!("\n## The last {} steps, oldest first\n", tail.len());
        out += &tail.join("\n");
        out += "\n";
    }
    out + foot
}
