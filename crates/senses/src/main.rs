//! entity-senses [--data <dir>] [telegram|imessage|mail ...]
//!
//! Runs the senses (all of them, or the ones named) and drops every event in
//! `<data>/inbox.jsonl`, where a running `entity run` picks it up and the mind wakes.
//! Env: ENTITY_DATA (default ~/.entity), ENTITY_NODE (default hostname).
use entity_senses::{all, inbox_push, log, Ctx};
use std::path::PathBuf;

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
        anyhow::ensure!(i + 1 < args.len(), "usage: entity-senses [--data <dir>] [telegram|imessage|mail ...]");
        data = PathBuf::from(args.remove(i + 1));
        args.remove(i);
    }
    let ctx = Ctx::new(&data, &node());
    let senses: Vec<_> = all(&ctx).into_iter().filter(|s| args.is_empty() || args.iter().any(|a| a == s.name())).collect();
    anyhow::ensure!(!senses.is_empty(), "no sense named {args:?}; known: telegram imessage mail");
    eprintln!("entity-senses: node {}, data {}", ctx.node, data.display());

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    for s in senses {
        let tx = tx.clone();
        tokio::spawn(async move { s.run(tx).await });
    }
    drop(tx);
    while let Some(ev) = rx.recv().await {
        let src = ev.source.trim_start_matches("senses.").to_string();
        match inbox_push(&data, &ev) {
            Ok(()) => log(&src, format!("{} from {}", ev.kind, ev.body["from"])),
            Err(e) => log(&src, format!("could not write the inbox: {e}")),
        }
    }
    eprintln!("entity-senses: no sense is running (see the messages above for what to configure)");
    Ok(())
}
