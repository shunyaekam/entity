//! entity-notify [--data <dir>] [--level info|needs-you|urgent] [--title <t>] [--click <url>] <message…>
//!
//! Pushes one notification to the user's phone through ntfy (`<data>/secrets/ntfy`).
use entity_presence::{Level, Note, Ntfy};
use std::path::PathBuf;

const USAGE: &str = "usage: entity-notify [--data <dir>] [--level info|needs-you|urgent] [--title <t>] [--click <url>] <message…>";

fn take(args: &mut Vec<String>, flag: &str) -> anyhow::Result<Option<String>> {
    let Some(i) = args.iter().position(|a| a == flag) else { return Ok(None) };
    anyhow::ensure!(i + 1 < args.len(), USAGE);
    let v = args.remove(i + 1);
    args.remove(i);
    Ok(Some(v))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let data = take(&mut args, "--data")?.map(PathBuf::from)
        .or_else(|| std::env::var("ENTITY_DATA").ok().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(home).join(".entity"));
    let level = match take(&mut args, "--level")? {
        Some(l) => Level::parse(&l).ok_or_else(|| anyhow::anyhow!("unknown level {l:?}\n{USAGE}"))?,
        None => Level::Info,
    };
    let title = take(&mut args, "--title")?;
    let click = take(&mut args, "--click")?;
    if args.is_empty() { eprintln!("{USAGE}"); std::process::exit(2) }
    let message = args.join(" ");
    let note = Note { title: title.as_deref(), message: &message, click: click.as_deref() };
    if Ntfy::from_data(&data).notify(level, &note).await? { eprintln!("sent"); }
    Ok(())
}
