//! entity-hands [--data <dir>] '<action json>'
//!
//! Runs one action on this node and drops its events (`message.out`, `hand.done`)
//! in `<data>/inbox.jsonl`. Prints the result as JSON. Exit code 1 if it failed.
//! Example: entity-hands '{"hand":"shell","cmd":"uptime"}'
use entity_hands::Hands;
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "usage: entity-hands [--data <dir>] '{\"hand\":\"shell|message.out|open\", ...}'";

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
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let mut data = std::env::var("ENTITY_DATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(home).join(".entity"));
    if let Some(i) = args.iter().position(|a| a == "--data") {
        anyhow::ensure!(i + 1 < args.len(), USAGE);
        data = PathBuf::from(args.remove(i + 1));
        args.remove(i);
    }
    let [action] = args.as_slice() else { eprintln!("{USAGE}"); std::process::exit(2) };
    let action: serde_json::Value = serde_json::from_str(action)?;
    let hands = Hands::new(&data, &node());
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let res = hands.act(action, &tx).await;
    drop(tx);
    std::fs::create_dir_all(&data)?;
    let mut inbox = std::fs::OpenOptions::new().create(true).append(true).open(data.join("inbox.jsonl"))?;
    while let Some(ev) = rx.recv().await {
        inbox.write_all(format!("{}\n", serde_json::to_string(&ev)?).as_bytes())?;
    }
    match res {
        Ok(v) => { println!("{v}"); Ok(()) }
        Err(e) => { eprintln!("entity-hands: {e:#}"); std::process::exit(1) }
    }
}
