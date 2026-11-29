//! Live depth: compute the Depth view from the store index on start, every few minutes and
//! shortly after file events, and emit `depth.set` when it changed (the bridge sends `{"depth":…}`).
//!
//! The index is local (a path) or on another machine (`ssh:user@host[:path]`): then it is copied
//! over ssh (compressed, read-only on the far side) to `<data>/depth/<host>.sqlite`, only when its
//! size or mtime changed, and read here with store's own depth code.
use entity_kernel::Kernel;
use serde_json::Value;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Things in the `today` row.
pub const TODAY: usize = 12;
/// Wait this long after a file event before recomputing, so a burst costs one pass.
const SETTLE: Duration = Duration::from_secs(10);
const REMOTE_DEFAULT: &str = "~/.entity/index.sqlite";

#[derive(Debug, Clone, PartialEq)]
pub enum From {
    Local(PathBuf),
    Ssh { host: String, path: String },
}

impl From {
    /// "off" → None; "ssh:user@host[:path]" → Ssh; anything else is a local path.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if matches!(s, "" | "off" | "none" | "0") { return None; }
        Some(match s.strip_prefix("ssh:") {
            Some(rest) => match rest.split_once(':') {
                Some((host, path)) if !path.is_empty() => From::Ssh { host: host.into(), path: path.into() },
                _ => From::Ssh { host: rest.trim_end_matches(':').into(), path: REMOTE_DEFAULT.into() },
            },
            None => From::Local(s.into()),
        })
    }
}

impl fmt::Display for From {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            From::Local(p) => write!(f, "{}", p.display()),
            From::Ssh { host, path } => write!(f, "ssh:{host}:{path}"),
        }
    }
}

/// A path for a remote shell: `~/` stays expandable, the rest is single-quoted.
fn sh_path(p: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    match p.strip_prefix("~/") { Some(rest) => format!("~/{}", q(rest)), None => q(p) }
}

/// Where the index is read from, plus what it takes to keep a remote copy fresh.
pub struct Source {
    pub from: From,
    /// Local copy of a remote index.
    cache: PathBuf,
    /// The remote file's "size mtime" when it was last copied.
    stamp: Option<String>,
}

impl Source {
    pub fn new(from: From, data: &Path) -> Self {
        let name = match &from { From::Ssh { host, .. } => host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect(), _ => String::new() };
        let cache = data.join("depth").join(format!("{name}.sqlite"));
        // the stamp of the copy on disk, so a restart does not copy the same index again
        let stamp = std::fs::read_to_string(cache.with_extension("stamp")).ok().filter(|_| cache.is_file());
        Self { from, cache, stamp }
    }

    /// The index file to read now, copying a remote one first if it changed. None = no index.
    fn index(&mut self) -> anyhow::Result<Option<PathBuf>> {
        let (host, path) = match &self.from {
            From::Local(p) => return Ok(p.is_file().then(|| p.clone())),
            From::Ssh { host, path } => (host.clone(), path.clone()),
        };
        let ssh = |cmd: String| {
            let mut c = Command::new("ssh");
            c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-C", &host, &cmd]);
            c
        };
        let p = sh_path(&path);
        let out = ssh(format!("stat -c '%s %Y' {p} 2>/dev/null || stat -f '%z %m' {p}")).stderr(Stdio::null()).output()?;
        let stamp = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !out.status.success() || stamp.is_empty() {
            // unreachable host or no index there: keep using the last copy, if any
            return Ok(self.cache.is_file().then(|| self.cache.clone()));
        }
        if self.stamp.as_deref() == Some(&stamp) && self.cache.is_file() { return Ok(Some(self.cache.clone())); }
        std::fs::create_dir_all(self.cache.parent().unwrap())?;
        let tmp = self.cache.with_extension("part");
        let st = ssh(format!("cat {p}")).stdout(std::fs::File::create(&tmp)?).stderr(Stdio::null()).status()?;
        let want: u64 = stamp.split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let got = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if !st.success() || got != want {
            let _ = std::fs::remove_file(&tmp);
            anyhow::bail!("copy of {host}:{path} incomplete ({got} of {want} bytes)");
        }
        for side in ["sqlite-wal", "sqlite-shm"] { let _ = std::fs::remove_file(self.cache.with_extension(side)); }
        std::fs::rename(&tmp, &self.cache)?;
        std::fs::write(self.cache.with_extension("stamp"), &stamp)?;
        self.stamp = Some(stamp);
        Ok(Some(self.cache.clone()))
    }

    /// The Depth body (`{today, clusters, span}`), or None when there is no index.
    pub fn depth(&mut self, now: i64) -> anyhow::Result<Option<Value>> {
        let Some(db) = self.index()? else { return Ok(None) };
        Ok(entity_store::depth::from_file(&db, TODAY, now)?.map(|v| v["depth"].clone()))
    }
}

/// Is this event a change to the files the index maps?
pub fn is_file_change(kind: &str) -> bool { kind.starts_with("file.") && kind != "file.written" }

/// Compute depth once and emit it if it differs from `last`. Returns the new last.
pub async fn refresh(k: &Kernel, src: Source, last: Option<Value>) -> (Source, Option<Value>) {
    let now = chrono::Utc::now().timestamp();
    let (src, r) = tokio::task::spawn_blocking(move || { let mut s = src; let r = s.depth(now); (s, r) }).await
        .unwrap_or_else(|e| panic!("depth task: {e}"));
    match r {
        Ok(Some(d)) if Some(&d) != last.as_ref() => {
            if let Err(e) = k.emit(k.event("depth", "depth.set", d.clone())) { eprintln!("entity: depth: {e}"); }
            (src, Some(d))
        }
        Ok(_) => (src, last),
        Err(e) => { eprintln!("entity: depth from {}: {e}", src.from); (src, last) }
    }
}

pub async fn run(k: Arc<Kernel>, from: From, every: Duration) {
    let mut rx = k.subscribe();
    let mut last = k.events().into_iter().rev().find(|e| e.kind == "depth.set").map(|e| e.body);
    let mut src = Source::new(from, &k.data);
    let mut next = Instant::now();
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(next) => {
                (src, last) = refresh(&k, src, last).await;
                next = Instant::now() + every;
            }
            ev = rx.recv() => match ev {
                Ok(ev) if is_file_change(&ev.kind) => next = next.min(Instant::now() + SETTLE),
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_parse() {
        assert_eq!(From::parse("off"), None);
        assert_eq!(From::parse("/x/i.sqlite"), Some(From::Local("/x/i.sqlite".into())));
        assert_eq!(From::parse("ssh:u@h"), Some(From::Ssh { host: "u@h".into(), path: REMOTE_DEFAULT.into() }));
        assert_eq!(From::parse("ssh:u@h:/srv/i.sqlite"), Some(From::Ssh { host: "u@h".into(), path: "/srv/i.sqlite".into() }));
        assert_eq!(sh_path("~/.entity/i.sqlite"), "~/'.entity/i.sqlite'");
        assert_eq!(sh_path("/a b/c'd"), "'/a b/c'\\''d'");
    }

    #[test]
    fn file_events_trigger_but_mind_writes_do_not() {
        assert!(is_file_change("file.new") && is_file_change("file.gone"));
        assert!(!is_file_change("file.written") && !is_file_change("you.said"));
    }

    /// A real index → one depth.set with the Depth body; the same index again → nothing new.
    #[tokio::test]
    async fn emits_depth_set_once_per_change() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("index.sqlite");
        {
            let idx = entity_store::Index::open(&db).unwrap();
            let home = dir.path().join("home/notes");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("a.md"), "hello").unwrap();
            entity_store::scan::scan_with(&idx, &dir.path().join("home"), "t", &entity_store::scan::Opts { quick: true, ..Default::default() }).unwrap();
        }
        let k = Kernel::open(dir.path().join("data"), "t").unwrap();
        let mut rx = k.subscribe();
        let src = Source::new(From::Local(db.clone()), &k.data);
        let (src, last) = refresh(&k, src, None).await;
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.kind, "depth.set");
        assert_eq!(ev.body["clusters"][0]["id"], "notes");
        assert!(ev.body.get("depth").is_none(), "body is the Depth itself");
        let (_, last2) = refresh(&k, src, last.clone()).await;
        assert_eq!(last, last2);
        assert!(rx.try_recv().is_err(), "unchanged depth is not emitted again");
        // no index at all: nothing, and nothing created
        let gone = dir.path().join("none.sqlite");
        let (_, l) = refresh(&k, Source::new(From::Local(gone.clone()), &k.data), None).await;
        assert!(l.is_none() && !gone.exists());
    }
}
