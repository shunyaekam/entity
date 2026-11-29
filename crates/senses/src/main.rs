//! entity-senses [--data <dir>] [telegram|imessage|mail ...]
//! entity-senses [--data <dir>] setup telegram [--token <t>] [--user <id>]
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
    if args.first().map(String::as_str) == Some("setup") {
        return setup(&data, &args[1..]).await;
    }
    let ctx = Ctx::new(&data, &node());
    let senses: Vec<_> = all(&ctx).into_iter().filter(|s| args.is_empty() || args.iter().any(|a| a == s.name())).collect();
    anyhow::ensure!(!senses.is_empty(), "no sense named {args:?}; known: telegram imessage mail");
    eprintln!("entity-senses: node {}, data {}", ctx.node, data.display());

    if std::env::var_os("ENTITY_SUPERVISED").is_some() {
        // Started by `entity run`: our stdin is its pipe. End-of-file means it died, so stop too.
        tokio::spawn(async {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 64];
            let mut stdin = tokio::io::stdin();
            while matches!(stdin.read(&mut buf).await, Ok(n) if n > 0) {}
            eprintln!("entity-senses: entity run is gone, stopping");
            std::process::exit(0);
        });
    }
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

const SETUP_USAGE: &str = "usage: entity-senses setup telegram [--token <bot token>] [--user <your numeric id>]";

/// `setup telegram [--token T] [--user ID]`: asks for what is missing on the terminal.
async fn setup(data: &std::path::Path, args: &[String]) -> anyhow::Result<()> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    match args.first().map(String::as_str) {
        Some("telegram") => {
            let user = flag("--user").map(|u| u.parse::<i64>()).transpose().map_err(|_| anyhow::anyhow!("--user takes a number\n{SETUP_USAGE}"))?;
            let api = std::fs::read_to_string(data.join("secrets/telegram_api")).ok().map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()).unwrap_or_else(|| entity_senses::telegram::API.into());
            entity_senses::setup::telegram(data, &api, flag("--token"), user, 30, &mut entity_senses::setup::Terminal).await?;
            Ok(())
        }
        _ => { eprintln!("{SETUP_USAGE}"); std::process::exit(2) }
    }
}
