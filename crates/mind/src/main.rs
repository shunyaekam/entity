//! entity run [--ws[=addr] | --no-ws] [--no-senses] [--no-mind] [body flags] | say "<text>" | tail | sessions … | connect … | import <path> | setup telegram|whatsapp   [--data <dir>]
//!
//! `run` also serves the shell on a websocket (default 127.0.0.1:7878, see apps/shell/README.md),
//! starts the body parts that are switched on (live depth by default; voice, wire by flag;
//! see body/mod.rs), starts the senses whose secrets exist (restarting them if they exit;
//! `--no-senses` to skip), and pushes to the phone when something needs you (if secrets/ntfy exists).
//! `--no-mind` (or ENTITY_MIND=off): everything but the mind, for a node whose events another
//! node's mind handles over the wire (one mind per body).
//!
//! Env: ENTITY_DATA (default ~/.entity), ENTITY_NODE (default hostname),
//!      ENTITY_MIND_MODEL (default sonnet; a comma list = the first that is logged in on this node,
//!      e.g. "sonnet,codex,agy"), ENTITY_WORKER_MODEL (default sonnet),
//!      ENTITY_WS (websocket address, default 127.0.0.1:7878).
use entity_kernel::{inbox_push, Kernel};
use entity_mind::bridge::{self, jsonl_files, Follow};
use entity_mind::Mind;
use entity_proto::{Event, TranscriptLine};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

const USAGE: &str = "usage: entity run [--ws[=addr] | --no-ws] [--no-senses] [--no-mind] [--no-depth | --depth-from <path|ssh:user@host[:path]>] [--voice] [--mic] [--wire] [--no-sessions]\n       entity say \"<text>\" | tail | connect [<name>… | --all] [--watch] | import <path> [--as kind] [--land] | sessions [list|search|show|tail|continue] … | setup telegram|whatsapp   [--data <dir>]";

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
    // `sessions` has its own flags; it runs before the run flags are parsed.
    if args.first().is_some_and(|a| a == "sessions") {
        return entity_mind::sessions::main(&data, &node(), args[1..].to_vec()).await;
    }
    let body = entity_mind::body::Opts::take(&mut args)?;
    let mut ws = Some(env_or("ENTITY_WS", bridge::DEFAULT_ADDR));
    let mut senses = true;
    let mut think = !matches!(env_or("ENTITY_MIND", "on").as_str(), "off" | "0" | "false" | "no");
    args.retain(|a| match a.as_str() {
        "--no-ws" => { ws = None; false }
        "--no-senses" => { senses = false; false }
        "--no-mind" => { think = false; false }
        "--ws" => false,
        a if a.starts_with("--ws=") => { ws = Some(a[5..].into()); false }
        _ => true,
    });
    match args.first().map(String::as_str) {
        Some("run") => run(data, ws, body, senses, think).await,
        Some("setup") => entity_mind::supervise::setup(&data, &args[1..]),
        Some("say") if args.len() > 1 => {
            let text = args[1..].join(" ");
            inbox_push(&data, &Event::new(&node(), "you", "you.said", serde_json::json!({"text": text})))
        }
        Some("tail") => tail(&data).await,
        // connectors live in their own binary (parts share only proto); pass straight through
        Some(c @ ("connect" | "import")) => {
            let mut rest: Vec<String> = args[1..].to_vec();
            if c == "import" { rest.insert(0, "import".into()); }
            let st = std::process::Command::new(entity_mind::body::sibling("ENTITY_CONNECT_BIN", "entity-connect"))
                .args(&rest).env("ENTITY_DATA", &data).status()?;
            std::process::exit(st.code().unwrap_or(1))
        }
        _ => { eprintln!("{USAGE}"); std::process::exit(2) }
    }
}

async fn run(data: PathBuf, ws: Option<String>, body: entity_mind::body::Opts, senses: bool, on: bool) -> anyhow::Result<()> {
    let node = node();
    let k = Kernel::open(&data, &node)?;
    let think = entity_engines::first_ready(&env_or("ENTITY_MIND_MODEL", "sonnet"));
    let mind = Mind::new(k.clone(), think, std::sync::Arc::new(entity_engines::by_name), &env_or("ENTITY_WORKER_MODEL", "sonnet"))?;
    k.watch_inbox(Duration::from_millis(250));
    // Subscribe before the body starts, so events the wire catches up on at start (other nodes'
    // lines that arrived while this node was off) reach the mind even while it waits for its engine.
    let rx = mind.k.subscribe();
    if on { eprintln!("entity: node {node}, data {}, mind {}", data.display(), mind.think.name()); }
    else { eprintln!("entity: node {node}, data {}, mind off (--no-mind): another node's mind handles these events over the wire", data.display()); }
    if let Some(addr) = ws {
        eprintln!("entity: shell bridge on ws://{addr}");
        let m = mind.clone();
        tokio::spawn(async move { if let Err(e) = bridge::serve(m, &addr).await { eprintln!("entity: shell bridge on {addr} stopped: {e}"); } });
    }
    body.start(&mind.k);
    if senses { entity_mind::supervise::start(&k); } else { eprintln!("entity: senses off (--no-senses)"); }
    entity_mind::supervise::notify_needs(&k);
    if !on {
        drop(rx);
        entity_mind::body::stopped().await;
        eprintln!("entity: stopping");
        return Ok(());
    }
    // The bridge and the body run meanwhile; the mind starts once its engine can think
    // (e.g. after `claude auth login`), checking every 15 s at first, then every 5 min.
    let backoff: Vec<Duration> = [15, 30, 60, 120, 300].map(Duration::from_secs).into();
    let think = mind.think.clone();
    let start = async { entity_mind::wait_ready(&mind.k, think, &backoff).await; mind.run_from(rx).await };
    // On Ctrl-C or SIGTERM, return: the runtime drops the body's tasks, which kills its children.
    tokio::select! { _ = start => {}, _ = entity_mind::body::stopped() => eprintln!("entity: stopping") }
    Ok(())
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
