use anyhow::{bail, Context, Result};
use entity_store::{query::Filter, scan, watch, Index};
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "usage:
  entity-store scan  <dir>        [--node N] [--db PATH] [--threads N]
  entity-store watch <dir>        [--node N] [--db PATH] [--threads N]   (events as JSONL on stdout)
  entity-store query \"<filter>\"   [--db PATH] [--limit N]   e.g. kind:photo year:2019 source:takeout text:\"tokyo\"
  entity-store dups               [--db PATH]
  entity-store mount <mountpoint> [--node N] [--db PATH]   (needs the `fuse` feature, Linux)
defaults: --db $ENTITY_DB or ~/.entity/index.sqlite, --node $ENTITY_NODE or the hostname, --threads 2";

struct Args {
    pos: Vec<String>,
    node: String,
    db: PathBuf,
    threads: usize,
    limit: usize,
}

fn hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().trim_end_matches(".local").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".into())
}

fn args() -> Result<Args> {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let mut a = Args {
        pos: vec![],
        node: std::env::var("ENTITY_NODE").unwrap_or_else(|_| hostname()),
        db: std::env::var("ENTITY_DB").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(home).join(".entity/index.sqlite")),
        threads: 2,
        limit: 1000,
    };
    let mut it = std::env::args().skip(1);
    while let Some(s) = it.next() {
        let mut val = || it.next().with_context(|| format!("{s} needs a value"));
        match s.as_str() {
            "--node" => a.node = val()?,
            "--db" => a.db = val()?.into(),
            "--threads" => a.threads = val()?.parse()?,
            "--limit" => a.limit = val()?.parse()?,
            "-h" | "--help" => bail!("{USAGE}"),
            _ => a.pos.push(s),
        }
    }
    Ok(a)
}

fn main() -> Result<()> {
    let a = args()?;
    let pos: Vec<&str> = a.pos.iter().map(|s| s.as_str()).collect();
    let mut out = std::io::stdout().lock();
    match pos.as_slice() {
        ["scan", dir] => {
            let idx = Index::open(&a.db)?;
            let st = scan::scan(&idx, dir.as_ref(), &a.node, a.threads, true)?;
            eprintln!("{st}");
        }
        ["watch", dir] => watch::watch(&Index::open(&a.db)?, dir.as_ref(), &a.node, a.threads)?,
        ["query", rest @ ..] => {
            let idx = Index::open(&a.db)?;
            for t in idx.query(&Filter::parse(&rest.join(" ")), a.limit)? {
                writeln!(out, "{}", serde_json::to_string(&t)?)?;
            }
        }
        ["dups"] => {
            let idx = Index::open(&a.db)?;
            let (mut n, mut reclaim) = (0u64, 0u64);
            for (hash, size, wh) in idx.dups()? {
                let r = size * (wh.len() as u64 - 1);
                n += 1;
                reclaim += r;
                let line = serde_json::json!({"hash": hash, "size": size, "count": wh.len(), "reclaim": r, "where": wh});
                writeln!(out, "{line}")?;
            }
            eprintln!("{n} duplicated things, {:.1} MB reclaimable", reclaim as f64 / 1e6);
        }
        #[cfg(feature = "fuse")]
        ["mount", at] => entity_store::fuse::mount(Index::open(&a.db)?, &a.node, at.as_ref())?,
        #[cfg(not(feature = "fuse"))]
        ["mount", _] => bail!("built without FUSE: cargo build --features fuse (Linux)"),
        _ => bail!("{USAGE}"),
    }
    Ok(())
}
