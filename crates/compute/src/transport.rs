//! How a job reaches another node. Today: `Local` and `Ssh` (which drives the
//! same binary on the far side). Tomorrow: the iroh wire implements the same trait.
use crate::blob::Blobs;
use crate::node::{probe, Node};
use crate::place::{Placement, Placer};
use crate::run::{Outcome, Runner};
use anyhow::{bail, Context, Result};
use entity_proto::{Hash, Job};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::process::{Command, Stdio};

pub trait Transport {
    fn id(&self) -> &str;
    /// Fresh advert; `ask` = hashes we want to know whether the node holds.
    fn advert(&self, ask: &[Hash]) -> Result<Node>;
    /// Of `hashes`, the ones the node lacks.
    fn missing(&self, hashes: &[Hash]) -> Result<Vec<Hash>>;
    fn push(&self, hash: &Hash, from: &Blobs) -> Result<()>;
    fn fetch(&self, hash: &Hash, into: &Blobs) -> Result<()>;
    /// Run there (its own cache first). Inputs must already be held there.
    fn run(&self, job: &Job) -> Result<Outcome>;
}

/// This machine.
pub struct Local(pub Runner);

impl Transport for Local {
    fn id(&self) -> &str {
        &self.0.node
    }
    fn advert(&self, ask: &[Hash]) -> Result<Node> {
        let mut n = probe(&self.0.node);
        n.holds = ask.iter().filter(|h| self.0.blobs.has(h)).cloned().collect();
        Ok(n)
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
    fn advert(&self, ask: &[Hash]) -> Result<Node> {
        Ok(serde_json::from_slice(&self.call(&["advert"], ask.join("\n").as_bytes())?)?)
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

/// How nodes are listed in `<home>/nodes.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeConf {
    pub id: String,
    /// "user@host"; absent = this machine.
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

/// The whole fleet as one computer: cache, then place, then move bytes, then run.
pub struct Fleet<'a> {
    pub local: &'a Runner,
    pub nodes: Vec<Box<dyn Transport + 'a>>,
    pub placer: Box<dyn Placer + 'a>,
    pub log: Box<dyn Fn(&str) + 'a>,
}

impl Fleet<'_> {
    pub fn submit(&self, job: &Job) -> Result<(Outcome, Option<Placement>)> {
        let key = job.key();
        if let Some(o) = self.local.cache.get(&key) {
            if o.outputs.iter().all(|(_, h)| self.local.blobs.has(h)) {
                return Ok((o, None));
            }
        }
        let sized: Vec<(Hash, u64)> = job.inputs.iter().map(|h| (h.clone(), self.local.blobs.size(h))).collect();
        let mut adverts = vec![];
        for t in &self.nodes {
            match t.advert(&job.inputs) {
                Ok(n) => adverts.push(n),
                Err(e) => (self.log)(&format!("{} offline: {e:#}", t.id())),
            }
        }
        // Retry on another node if the chosen one dies mid-job. Jobs are pure, so re-running is safe.
        loop {
            let p = self.placer.place(job, &sized, &adverts).context("no node can run this job")?;
            let t = self.nodes.iter().find(|t| t.id() == p.node).unwrap();
            (self.log)(&format!("placing on {} ({})", p.node, p.why));
            match self.run_on(t.as_ref(), job) {
                Ok(o) => {
                    self.local.cache.put(&o)?;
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
        for h in t.missing(&job.inputs)? {
            (self.log)(&format!("sending {h:.14}… to {}", t.id()));
            t.push(&h, &self.local.blobs)?;
        }
        let o = t.run(job)?;
        for h in o.hashes() {
            t.fetch(&h, &self.local.blobs)?;
        }
        Ok(o)
    }
}
