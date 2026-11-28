//! entity run | say "<text>" | tail      [--data <dir>]
//!
//! Env: ENTITY_DATA (default ~/.entity), ENTITY_NODE (default hostname),
//!      ENTITY_MIND_MODEL (default sonnet), ENTITY_WORKER_MODEL (default sonnet).
use entity_kernel::{inbox_push, Kernel};
use entity_mind::Mind;
use entity_proto::{Event, TranscriptLine};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

const USAGE: &str = "usage: entity run | say \"<text>\" | tail   [--data <dir>]";

fn env_or(key: &str, default: &str) -> String { std::env::var(key).unwrap_or_else(|_| default.into()) }

fn node() -> String {
    if let Ok(n) = std::env::var("ENTITY_NODE") { return n; }
    let out = std::process::Command::new("hostname").arg("-s").output().ok();
    let name = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_lowercase()).unwrap_or_default();
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if name.is_empty() { "local".into() } else { name }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut data = std::env::var("ENTITY_DATA").map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env_or("HOME", ".")).join(".entity"));
    if let Some(i) = args.iter().position(|a| a == "--data") {
        anyhow::ensure!(i + 1 < args.len(), USAGE);
        data = PathBuf::from(args.remove(i + 1));
        args.remove(i);
    }
    match args.first().map(String::as_str) {
        Some("run") => run(data).await,
        Some("say") if args.len() > 1 => {
            let text = args[1..].join(" ");
            inbox_push(&data, &Event::new(&node(), "you", "you.said", serde_json::json!({"text": text})))
        }
        Some("tail") => tail(&data).await,
        _ => { eprintln!("{USAGE}"); std::process::exit(2) }
    }
}

async fn run(data: PathBuf) -> anyhow::Result<()> {
    let node = node();
    let k = Kernel::open(&data, &node)?;
    let think = entity_engines::by_name(&env_or("ENTITY_MIND_MODEL", "sonnet"));
    let mind = Mind::new(k.clone(), think, std::sync::Arc::new(entity_engines::by_name), &env_or("ENTITY_WORKER_MODEL", "sonnet"))?;
    k.watch_inbox(Duration::from_millis(250));
    eprintln!("entity: node {node}, data {}, mind {}", data.display(), mind.think.name());
    mind.run().await;
    Ok(())
}

/// Reads new complete lines from files as they grow.
#[derive(Default)]
struct Follow { at: HashMap<PathBuf, u64> }

impl Follow {
    fn new_lines(&mut self, path: &Path) -> Vec<String> {
        let Ok(mut f) = std::fs::File::open(path) else { return vec![] };
        let at = self.at.entry(path.into()).or_insert(0);
        let mut buf = String::new();
        if f.seek(SeekFrom::Start(*at)).is_err() || f.read_to_string(&mut buf).is_err() { return vec![]; }
        let Some(end) = buf.rfind('\n') else { return vec![] };
        *at += end as u64 + 1;
        buf[..end].lines().map(String::from).collect()
    }
    fn skip_to_end(&mut self, path: &Path) { self.at.insert(path.into(), std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)); }
}

fn jsonl_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    v.sort();
    v
}

fn short(v: &Value, n: usize) -> String {
    let s = v.as_str().map(String::from).unwrap_or_else(|| v.to_string()).replace('\n', " ");
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s }
}

fn show_event(e: &Event) -> Option<String> {
    let b = &e.body;
    let t = e.time.with_timezone(&chrono::Local).format("%H:%M:%S");
    let line = match e.kind.as_str() {
        "you.said" => format!("you    › {}", short(&b["text"], 400)),
        "mind.said" => format!("entity › {}", short(&b["text"], 400)),
        "scene.set" => format!("scene  ▢ {} · {} · {} things", short(&b["caption"], 80), short(&b["status"], 60), b["things"].as_array().map_or(0, Vec::len)),
        "agent.spawned" => format!("agent  + {} ({}) {}", short(&b["id"], 20), short(&b["model"], 20), short(&b["brief"], 120)),
        "agent.done" if b["ok"] == true => format!("agent  ✓ {} {}", short(&b["id"], 20), short(&b["result"], 160)),
        "agent.done" => format!("agent  ✗ {} {}", short(&b["id"], 20), short(&b["error"], 160)),
        "mind.failed" => format!("error  ! {}", short(&b["error"], 200)),
        "file.written" => format!("file   ✎ {}", short(&b["path"], 120)),
        _ => return None,
    };
    Some(format!("{t} {line}"))
}

fn show_step(l: &TranscriptLine) -> Option<String> {
    use entity_proto::LineType::*;
    let what = match l.r#type {
        Text => short(&l.content, 160),
        ToolCall => format!("{} {}", short(&l.content["name"], 20), short(&l.content["input"], 120)),
        _ => return None,
    };
    Some(format!("         {} · {what}", l.agent))
}

async fn tail(data: &Path) -> anyhow::Result<()> {
    let mut f = Follow::default();
    let (events, agents) = (data.join("events"), data.join("agents"));
    let mut history: Vec<Event> = jsonl_files(&events).iter().flat_map(|p| f.new_lines(p)).filter_map(|l| serde_json::from_str(&l).ok()).collect();
    history.sort_by_key(|e| e.id);
    for e in history.iter().rev().take(20).rev() { if let Some(s) = show_event(e) { println!("{s}"); } }
    for p in jsonl_files(&agents) { f.skip_to_end(&p); }
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        for p in jsonl_files(&agents) {
            if p.file_stem().is_some_and(|s| s == "mind") { f.skip_to_end(&p); continue; }
            for l in f.new_lines(&p) {
                if let Some(s) = serde_json::from_str(&l).ok().as_ref().and_then(show_step) { println!("{s}"); }
            }
        }
        for p in jsonl_files(&events) {
            for l in f.new_lines(&p) {
                if let Some(s) = serde_json::from_str(&l).ok().as_ref().and_then(show_event) { println!("{s}"); }
            }
        }
    }
}
