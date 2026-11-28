//! How a job reaches another node: `Local`, `wire::Wire` (iroh, the default) and `Ssh`
//! (the fallback, which drives the same binary on the far side).
use crate::blob::Blobs;
use crate::node::{probe, Ask, Node};
use crate::place::{pin, Placement, Placer};
use crate::run::{Outcome, Runner};
use anyhow::{bail, Context, Result};
use entity_proto::{Hash, Job};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

pub trait Transport {
    fn id(&self) -> &str;
    /// Fresh advert: live caps and state, which of `ask.holds` the node holds, and the
    /// env `ask.run` would run in there.
    fn advert(&self, ask: &Ask) -> Result<Node>;
    /// Of `hashes`, the ones the node lacks.
    fn missing(&self, hashes: &[Hash]) -> Result<Vec<Hash>>;
    /// Make a blob available to the node (sent now, or served for it to pull).
    fn push(&self, hash: &Hash, from: &Blobs) -> Result<()>;
    fn fetch(&self, hash: &Hash, into: &Blobs) -> Result<()>;
    /// Run there (its own cache first, if the job allows). Inputs must be pushed first.
    fn run(&self, job: &Job) -> Result<Outcome>;
    /// The node's cached result for this key, if it has one and still holds the outputs.
    fn cache_get(&self, _key: &Hash) -> Result<Option<Outcome>> {
        Ok(None)
    }
}

/// This machine's live advert for one job.
pub fn advert(r: &Runner, ask: &Ask) -> Result<Node> {
    let mut n = probe(&r.node);
    n.holds = ask.holds.iter().filter(|h| r.blobs.has(h)).cloned().collect();
    if !ask.run.is_empty() {
        n.env = Some(r.envs.env(&ask.run)?);
    }
    Ok(n)
}

/// This machine.
pub struct Local(pub Runner);

impl Transport for Local {
    fn id(&self) -> &str {
        &self.0.node
    }
    fn advert(&self, ask: &Ask) -> Result<Node> {
        advert(&self.0, ask)
    }
    fn missing(&self, hashes: &[Hash]) -> Result<Vec<Hash>> {
        Ok(hashes.iter().filter(|h| !self.0.blobs.has(h)).cloned().collect())
    }
    fn push(&self, hash: &Hash, from: &Blobs) -> Result<()> {
        if !self.0.blobs.has(hash) {
            self.0.blobs.put_verified(hash, std::fs::File::open(from.path(hash)?)?)?;
        }
        Ok(())
    }
    fn fetch(&self, hash: &Hash, into: &Blobs) -> Result<()> {
        if !into.has(hash) {
            into.put_verified(hash, std::fs::File::open(self.0.blobs.path(hash)?)?)?;
        }
        Ok(())
    }
    fn run(&self, job: &Job) -> Result<Outcome> {
        self.0.run(job)
    }
    fn cache_get(&self, key: &Hash) -> Result<Option<Outcome>> {
        Ok(self.0.cache.get(key).filter(|o| o.outputs.iter().all(|(_, h)| self.0.blobs.has(h))))
    }
}

/// A node reached with `ssh <target> <bin> --home <home> --node <id> <sub>`.
pub struct Ssh {
    pub id: String,
    pub target: String,
    pub bin: String,
    pub home: String,
}

impl Ssh {
    fn call(&self, sub: &[&str], stdin: &[u8]) -> Result<Vec<u8>> {
        for s in [&self.bin, &self.home, &self.id] {
            if s.chars().any(|c| c.is_whitespace() || "'\";&|$`".contains(c)) {
                bail!("unsafe character in ssh config: {s}");
            }
        }
        let remote = format!("{} --home {} --node {} {}", self.bin, self.home, self.id, sub.join(" "));
        // Short path: unix sockets are limited to ~104 bytes, and macOS temp dirs are long.
        let cp = std::path::Path::new("/tmp/entity-ssh-%C");
        let mut child = Command::new("ssh")
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ControlMaster=auto", "-o", "ControlPersist=60"])
            .arg("-o")
            .arg(format!("ControlPath={}", cp.display()))
            .arg(&self.target)
            .arg(remote)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("spawn ssh")?;
        child.stdin.take().unwrap().write_all(stdin)?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!("ssh {} {}: {}", self.target, sub.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }
}

impl Transport for Ssh {
    fn id(&self) -> &str {
        &self.id
    }
    fn advert(&self, ask: &Ask) -> Result<Node> {
        Ok(serde_json::from_slice(&self.call(&["advert"], &serde_json::to_vec(ask)?)?)?)
    }
    fn missing(&self, hashes: &[Hash]) -> Result<Vec<Hash>> {
        let out = self.call(&["missing"], hashes.join("\n").as_bytes())?;
        Ok(String::from_utf8(out)?.lines().filter(|l| !l.is_empty()).map(String::from).collect())
    }
    fn push(&self, hash: &Hash, from: &Blobs) -> Result<()> {
        crate::blob::hex(hash)?;
        self.call(&["put", hash], &from.get(hash)?).map(|_| ())
    }
    fn fetch(&self, hash: &Hash, into: &Blobs) -> Result<()> {
        crate::blob::hex(hash)?;
        if !into.has(hash) {
            into.put_verified(hash, &self.call(&["cat", hash], &[])?[..])?;
        }
        Ok(())
    }
    fn run(&self, job: &Job) -> Result<Outcome> {
        Ok(serde_json::from_slice(&self.call(&["exec"], &serde_json::to_vec(job)?)?)?)
    }
}

/// How nodes are listed in `<home>/nodes.json`:
/// `[{"id":"backdesk"}]` reaches backdesk over the wire (the paired peer of that name);
/// `{"id":"backdesk","via":"ssh","ssh":"user01@backdesk"}` forces SSH. With no `via`,
/// the wire is used when such a peer is paired, else SSH when `ssh` is set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeConf {
    pub id: String,
    /// "wire" or "ssh"; absent = wire if paired, else ssh.
    #[serde(default)]
    pub via: Option<String>,
    /// The wire peer's name or endpoint id; absent = `id`.
    #[serde(default)]
    pub wire: Option<String>,
    /// "user@host" for the SSH fallback.
    #[serde(default)]
    pub ssh: Option<String>,
    #[serde(default = "default_bin")]
    pub bin: String,
    #[serde(default = "default_home")]
    pub home: String,
}
fn default_bin() -> String {
    "~/entity-dev/bin/entity-compute".into()
}
fn default_home() -> String {
    "~/entity-dev/compute".into()
}

/// The fast path, before asking anyone: the job may run here, and here already did it.
pub fn cached_here(local: &Runner, job: &Job) -> Option<Outcome> {
    let may_run_here = job.needs.near.as_deref().is_none_or(|n| n == local.node);
    if !job.cache || !may_run_here {
        return None;
    }
    local.here(job).ok().and_then(|j| local.cached(&j))
}

/// The whole fleet as one computer: cache, then place, then move bytes, then run.
pub struct Fleet<'a> {
    pub local: &'a Runner,
    pub nodes: Vec<Box<dyn Transport + 'a>>,
    pub placer: Box<dyn Placer + 'a>,
    pub log: Box<dyn Fn(&str) + 'a>,
}

impl Fleet<'_> {
    /// The key is `run + inputs + env`, and env is the env of the node that runs the job,
    /// so a result made on one platform is only reused for a job placed on the same env.
    pub fn submit(&self, job: &Job) -> Result<(Outcome, Option<Placement>)> {
        let me = self.local.node.as_str();
        if let Some(o) = cached_here(self.local, job) {
            return Ok((o, None));
        }
        let sized: Vec<(Hash, u64)> = job.inputs.iter().map(|h| (h.clone(), self.local.blobs.size(h))).collect();
        let ask = Ask::job(job);
        let mut adverts = vec![];
        for t in &self.nodes {
            let t0 = Instant::now();
            match t.advert(&ask) {
                Ok(mut n) => {
                    n.id = t.id().to_string();
                    (self.log)(&format!("{} advert in {} ms", n.id, t0.elapsed().as_millis()));
                    adverts.push(n)
                }
                Err(e) => (self.log)(&format!("{} offline: {e:#}", t.id())),
            }
        }
        pin(job, me, &mut adverts)?;
        if job.env.is_some() {
            adverts.retain(|n| n.env == job.env);
        }
        // Retry on another node if the chosen one dies mid-job. Jobs are pure, so re-running is safe.
        loop {
            let p = self.placer.place(job, &sized, &adverts).context("no node can run this job")?;
            let n = adverts.iter().find(|n| n.id == p.node).unwrap();
            let t = self.nodes.iter().find(|t| t.id() == p.node).unwrap();
            let there = Job { env: job.env.clone().or_else(|| n.env.clone()), ..job.clone() };
            (self.log)(&format!("placing on {} ({}), env {:.14}…", p.node, p.why, there.env.as_deref().unwrap_or("none")));
            if there.cache {
                if let Some(o) = self.local.cached(&there) {
                    return Ok((o, Some(p)));
                }
            }
            match self.run_on(t.as_ref(), &there) {
                Ok(o) => {
                    if there.cache {
                        self.local.cache.put(&o)?;
                    }
                    return Ok((o, Some(p)));
                }
                Err(e) => {
                    (self.log)(&format!("{} failed: {e:#}; trying elsewhere", p.node));
                    adverts.retain(|n| n.id != p.node);
                }
            }
        }
    }

    fn run_on(&self, t: &dyn Transport, job: &Job) -> Result<Outcome> {
        let remote_hit = if job.cache { t.cache_get(&job.key())? } else { None };
        let o = match remote_hit {
            Some(o) => o,
            None => {
                for h in t.missing(&job.inputs)? {
                    let t0 = Instant::now();
                    t.push(&h, &self.local.blobs)?;
                    let size = crate::place::human(self.local.blobs.size(&h));
                    (self.log)(&format!("pushed {h:.14}… ({size}) to {} in {} ms", t.id(), t0.elapsed().as_millis()));
                }
                t.run(job)?
            }
        };
        let t0 = Instant::now();
        let want: Vec<Hash> = o.hashes().into_iter().filter(|h| !self.local.blobs.has(h)).collect();
        for h in &want {
            t.fetch(h, &self.local.blobs)?;
        }
        if !want.is_empty() {
            let bytes: u64 = want.iter().map(|h| self.local.blobs.size(h)).sum();
            (self.log)(&format!("fetched {} outputs ({}) from {} in {} ms", want.len(), crate::place::human(bytes), t.id(), t0.elapsed().as_millis()));
        }
        Ok(o)
    }
}
