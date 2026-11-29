//! The body: the parts `entity run` starts next to the mind, each behind its own flag.
//!
//! - depth (on by default): the Depth view from the store index → `depth.set` → `{"depth":…}`.
//! - voice (`--voice`, `--mic`): the face as a child process; you.said in, mind.said out.
//! - wire (`--wire`): `entity-wire serve` as a child, so event logs sync between paired nodes;
//!   other nodes' new events are put on the bus (they wake the mind and reach the shell).
//!
//! - sessions (on by default, `--no-sessions`): the owner's coding-agent sessions on this node →
//!   `session.seen`; runs `session.continue` requests (body/sessions.rs).
//!
//! Flags win over env: ENTITY_SESSIONS (=off), ENTITY_SESSIONS_EVERY (s), ENTITY_DEPTH_FROM, ENTITY_DEPTH_EVERY, ENTITY_VOICE, ENTITY_MIC,
//! ENTITY_FACE_DIR, ENTITY_FACE (=python), ENTITY_FACE_BIN, ENTITY_WIRE, ENTITY_WIRE_BIN.
use entity_kernel::Kernel;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub mod depth;
pub mod sessions;
pub mod voice;
pub mod wire;

pub use depth::From as DepthFrom;

pub const FLAGS: &str = "[--no-depth | --depth-from <path|ssh:user@host[:path]>] [--voice] [--mic] [--wire] [--no-sessions]";

#[derive(Debug, Clone, PartialEq)]
pub struct Opts {
    /// Where the index is; None = no live depth.
    pub depth: Option<DepthFrom>,
    pub depth_every: Duration,
    /// Start the face (speaks mind.said).
    pub voice: bool,
    /// Also listen on the mic (implies voice).
    pub mic: bool,
    pub face_dir: PathBuf,
    /// Start (or use a running) `entity-wire serve`.
    pub wire: bool,
    /// Watch this node's agent sessions every this often; None = off.
    pub sessions: Option<Duration>,
}

fn on(key: &str) -> bool { std::env::var(key).is_ok_and(|v| !matches!(v.as_str(), "" | "0" | "false" | "off")) }

impl Opts {
    /// Body options from the environment alone.
    pub fn from_env() -> Self {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
        let depth = match std::env::var("ENTITY_DEPTH_FROM") {
            Ok(s) if !s.is_empty() => DepthFrom::parse(&s),
            _ => Some(DepthFrom::Local(std::env::var("ENTITY_DB").map(PathBuf::from).unwrap_or_else(|_| home.join(".entity/index.sqlite")))),
        };
        let every = std::env::var("ENTITY_DEPTH_EVERY").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
        let mic = on("ENTITY_MIC");
        Self {
            depth,
            depth_every: Duration::from_secs(every),
            voice: mic || on("ENTITY_VOICE"),
            mic,
            face_dir: std::env::var("ENTITY_FACE_DIR").map(PathBuf::from)
                .unwrap_or_else(|_| { let p = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../face")); p.canonicalize().unwrap_or(p) }),
            wire: on("ENTITY_WIRE"),
            sessions: (!matches!(std::env::var("ENTITY_SESSIONS").as_deref(), Ok("off" | "0" | "false" | "no")))
                .then(|| Duration::from_secs(std::env::var("ENTITY_SESSIONS_EVERY").ok().and_then(|s| s.parse().ok()).unwrap_or(15))),
        }
    }

    /// Take the body flags out of `args` (leaving the rest), on top of the environment.
    pub fn take(args: &mut Vec<String>) -> anyhow::Result<Self> {
        let mut o = Self::from_env();
        let mut i = 0;
        while i < args.len() {
            let mut used = 1;
            match args[i].as_str() {
                "--no-depth" => o.depth = None,
                "--depth-from" => {
                    let v = args.get(i + 1).ok_or_else(|| anyhow::anyhow!("--depth-from needs a value"))?;
                    o.depth = DepthFrom::parse(v);
                    used = 2;
                }
                a if a.starts_with("--depth-from=") => o.depth = DepthFrom::parse(&a["--depth-from=".len()..]),
                "--voice" => o.voice = true,
                "--mic" => { o.voice = true; o.mic = true; }
                "--wire" => o.wire = true,
                "--no-sessions" => o.sessions = None,
                _ => used = 0,
            }
            if used == 0 { i += 1; } else { args.drain(i..i + used); }
        }
        Ok(o)
    }

    /// Start every part that is switched on. Each runs in the background and logs its own trouble;
    /// none of them can stop the mind.
    pub fn start(&self, k: &Arc<Kernel>) {
        if let Some(from) = self.depth.clone() {
            eprintln!("entity: depth from {from}, every {} s and on file events", self.depth_every.as_secs());
            tokio::spawn(depth::run(k.clone(), from, self.depth_every));
        }
        if self.voice {
            eprintln!("entity: voice on ({}), python fallback in {}", if self.mic { "mic + speaker" } else { "speaker only; --mic to listen" }, self.face_dir.display());
            tokio::spawn(voice::run(k.clone(), self.face_dir.clone(), self.mic));
        }
        if self.wire {
            tokio::spawn(wire::run(k.clone()));
        }
        if let Some(every) = self.sessions {
            eprintln!("entity: agent sessions watched every {} s (--no-sessions to stop)", every.as_secs());
            tokio::spawn(sessions::run(k.clone(), every));
        }
    }
}

/// Resolves on Ctrl-C or SIGTERM.
pub async fn stopped() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending().await } } => {}
    }
}

/// A binary that ships with entity: `$env`, else next to this executable, else on PATH.
pub fn sibling(env: &str, name: &str) -> PathBuf {
    if let Ok(p) = std::env::var(env) { return p.into(); }
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(name))).filter(|p| p.is_file()).unwrap_or_else(|| name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_taken_and_the_rest_left() {
        let mut a: Vec<String> = ["run", "--voice", "--depth-from", "ssh:me@box", "--no-ws", "--wire"].map(String::from).into();
        let o = Opts::take(&mut a).unwrap();
        assert_eq!(a, ["run", "--no-ws"]);
        assert!(o.voice && !o.mic && o.wire);
        assert_eq!(o.depth, Some(DepthFrom::Ssh { host: "me@box".into(), path: "~/.entity/index.sqlite".into() }));
        let mut a: Vec<String> = ["run", "--mic", "--no-depth", "--no-sessions"].map(String::from).into();
        let o = Opts::take(&mut a).unwrap();
        assert!(o.voice && o.mic && o.depth.is_none() && o.sessions.is_none());
    }
}
