use anyhow::{bail, Context, Result};
use entity_store::{depth, query::Filter, scan, watch, Index};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "usage:
  entity-store scan  <dir>...     [--quick] [--throttle MS] [--skip NAME]... [--node N] [--db PATH] [--threads N]
  entity-store watch <dir>        [--node N] [--db PATH] [--threads N]   (events as JSONL on stdout)
  entity-store query \"<filter>\"   [--db PATH] [--limit N]   e.g. kind:photo year:2019 source:takeout text:\"tokyo\"
  entity-store depth              [--db PATH] [--today N]   the shell's {\"depth\":…} message
  entity-store hash  <file>       [--node N] [--db PATH]    the real BLAKE3 hash, replacing a quick placeholder
  entity-store dups               [--db PATH]
  entity-store mount <mountpoint> [--node N] [--db PATH]   (needs the `fuse` feature, Linux)
scan --quick reads only headers (EXIF, video moov) and stores q:… placeholder hashes; a later
plain scan, or `hash`, fills in the real ones. Scans lower their own CPU and I/O priority.
defaults: --db $ENTITY_DB or ~/.entity/index.sqlite, --node $ENTITY_NODE or the hostname, --threads 2, --today 12";

struct Args {
    pos: Vec<String>,
    node: String,
    db: PathBuf,
    limit: usize,
    today: usize,
    scan: scan::Opts,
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
        limit: 1000,
        today: 12,
        scan: scan::Opts { progress: true, ..scan::Opts::default() },
    };
    let mut it = std::env::args().skip(1);
    while let Some(s) = it.next() {
        let mut val = || it.next().with_context(|| format!("{s} needs a value"));
        match s.as_str() {
            "--node" => a.node = val()?,
            "--db" => a.db = val()?.into(),
            "--threads" => a.scan.threads = val()?.parse()?,
            "--limit" => a.limit = val()?.parse()?,
            "--today" => a.today = val()?.parse()?,
            "--quick" => a.scan.quick = true,
            "--throttle" => a.scan.throttle = Duration::from_millis(val()?.parse()?),
            "--skip" => a.scan.skip.push(val()?),
            "-h" | "--help" => bail!("{USAGE}"),
            _ => a.pos.push(s),
        }
    }
    Ok(a)
}

/// Lowest CPU and idle I/O priority for this process, before any worker thread starts
/// (threads inherit both). Best effort: the tools may be missing.
fn be_gentle() {
    #[cfg(target_os = "linux")]
    {
        let pid = std::process::id().to_string();
        let quiet = |cmd: &str, args: &[&str]| {
            std::process::Command::new(cmd).args(args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().ok()
        };
        quiet("ionice", &["-c3", "-p", &pid]);
        quiet("renice", &["-n", "19", "-p", &pid]);
    }
}

fn main() -> Result<()> {
    let a = args()?;
    let pos: Vec<&str> = a.pos.iter().map(|s| s.as_str()).collect();
    let mut out = std::io::stdout().lock();
    match pos.as_slice() {
        ["scan", dirs @ ..] if !dirs.is_empty() => {
            be_gentle();
            let idx = Index::open(&a.db)?;
            for dir in dirs {
                let st = scan::scan_with(&idx, dir.as_ref(), &a.node, &a.scan)?;
                eprintln!("{dir}: {st}");
            }
        }
        ["watch", dir] => watch::watch(&Index::open(&a.db)?, dir.as_ref(), &a.node, a.scan.threads)?,
        ["query", rest @ ..] => {
            let idx = Index::open(&a.db)?;
            for t in idx.query(&Filter::parse(&rest.join(" ")), a.limit)? {
                writeln!(out, "{}", serde_json::to_string(&t)?)?;
            }
        }
        ["depth"] => {
            let idx = Index::open(&a.db)?;
            writeln!(out, "{}", depth::depth(&idx, a.today, chrono::Utc::now().timestamp())?)?;
        }
        ["hash", file] => {
            let idx = Index::open(&a.db)?;
            writeln!(out, "{}", scan::full_hash(&idx, &a.node, file.as_ref())?)?;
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
