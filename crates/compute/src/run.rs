//! The local runner and the result cache.
//!
//! A job runs in a fresh temp dir:
//!   in/0, in/1 ...   the input blobs, in `job.inputs` order (also $IN0, $IN1 ...)
//!   out/             anything written here becomes an output blob
//! stdout and stderr are outputs too. The environment is pinned (LC_ALL, TZ,
//! SOURCE_DATE_EPOCH) for reproducibility; there is no security sandbox on purpose.
use crate::blob::{hex, Blobs};
use crate::env::Envs;
use anyhow::{bail, Context, Result};
use entity_proto::{Hash, Job, NodeId};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    pub key: Hash,
    /// Where it actually ran.
    pub node: NodeId,
    pub exit: i32,
    /// Named outputs: "stdout", "stderr", then "out/<path>" sorted.
    pub outputs: Vec<(String, Hash)>,
    pub ms: u64,
    /// true when this answer came from a cache, not a fresh run.
    #[serde(default)]
    pub cached: bool,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.exit == 0
    }
    pub fn output(&self, name: &str) -> Option<&Hash> {
        self.outputs.iter().find(|(n, _)| n == name).map(|(_, h)| h)
    }
    pub fn hashes(&self) -> Vec<Hash> {
        self.outputs.iter().map(|(_, h)| h.clone()).collect()
    }
}

/// Results keyed by `Job::key()`: `<dir>/<hex>.json`. Only successful runs are stored.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }
    fn path(&self, key: &str) -> Result<PathBuf> {
        Ok(self.dir.join(format!("{}.json", hex(key)?)))
    }
    pub fn get(&self, key: &str) -> Option<Outcome> {
        let o: Outcome = serde_json::from_slice(&fs::read(self.path(key).ok()?).ok()?).ok()?;
        Some(Outcome { cached: true, ..o })
    }
    pub fn put(&self, o: &Outcome) -> Result<()> {
        if o.ok() {
            fs::write(self.path(&o.key)?, serde_json::to_vec(&Outcome { cached: false, ..o.clone() })?)?;
        }
        Ok(())
    }
}

/// A node's local executor: blobs + cache + a place for working dirs.
pub struct Runner {
    pub node: NodeId,
    pub blobs: Blobs,
    pub cache: Cache,
    pub envs: Envs,
    pub work: PathBuf,
}

impl Runner {
    pub fn open(node: &str, home: &Path) -> Result<Self> {
        let work = home.join("work");
        fs::create_dir_all(&work)?;
        Ok(Self { node: node.into(), blobs: Blobs::open(home.join("blobs"))?, cache: Cache::open(home.join("cache"))?, envs: Envs::open(home), work })
    }

    /// The job as it runs here: `env` filled with this node's env. A job pinned to
    /// another env is refused, so a result is never filed under an env it did not run in.
    pub fn here(&self, job: &Job) -> Result<Job> {
        let env = self.envs.env(&job.run)?;
        match &job.env {
            Some(e) if *e != env => bail!("env mismatch: job wants {e:.14}…, {} has {env:.14}…", self.node),
            _ => Ok(Job { env: Some(env), ..job.clone() }),
        }
    }

    /// A cached result for this exact job (env included), if its outputs are still held.
    pub fn cached(&self, job: &Job) -> Option<Outcome> {
        let o = self.cache.get(&job.key())?;
        o.outputs.iter().all(|(_, h)| self.blobs.has(h)).then_some(o)
    }

    /// Answer from cache if allowed and possible, else run (and cache, if allowed).
    pub fn run(&self, job: &Job) -> Result<Outcome> {
        let job = self.here(job)?;
        if job.cache {
            if let Some(o) = self.cached(&job) {
                return Ok(o);
            }
        }
        let o = self.execute(&job)?;
        if job.cache {
            self.cache.put(&o)?;
        }
        Ok(o)
    }

    /// Always run, never consult the cache.
    pub fn execute(&self, job: &Job) -> Result<Outcome> {
        let Some((cmd, args)) = job.run.split_first() else { bail!("empty command") };
        let missing: Vec<&Hash> = job.inputs.iter().filter(|h| !self.blobs.has(h)).collect();
        if !missing.is_empty() {
            bail!("inputs not held here: {missing:?}");
        }
        let dir = self.work.join(ulid::Ulid::new().to_string());
        let (ind, outd, tmpd) = (dir.join("in"), dir.join("out"), dir.join("tmp"));
        for d in [&ind, &outd, &tmpd] {
            fs::create_dir_all(d)?;
        }
        let mut c = Command::new(cmd);
        c.args(args).current_dir(&dir).env_clear();
        for k in ["PATH", "HOME", "USER"] {
            if let Ok(v) = std::env::var(k) {
                c.env(k, v);
            }
        }
        c.env("LC_ALL", "C").env("TZ", "UTC").env("SOURCE_DATE_EPOCH", "0").env("TMPDIR", &tmpd).env("IN", &ind).env("OUT", &outd);
        for (i, h) in job.inputs.iter().enumerate() {
            let p = ind.join(i.to_string());
            let src = self.blobs.path(h)?;
            if fs::hard_link(&src, &p).is_err() {
                fs::copy(&src, &p)?;
            }
            c.env(format!("IN{i}"), &p);
        }
        let t = Instant::now();
        let out = c.stdin(Stdio::null()).output().with_context(|| format!("spawn {cmd}"))?;
        let ms = t.elapsed().as_millis() as u64;
        let mut outputs = vec![("stdout".to_string(), self.blobs.put_bytes(&out.stdout)?), ("stderr".to_string(), self.blobs.put_bytes(&out.stderr)?)];
        let mut files = vec![];
        walk(&outd, &mut files)?;
        files.sort();
        for f in files {
            let name = format!("out/{}", f.strip_prefix(&outd)?.display());
            outputs.push((name, self.blobs.put_file(&f)?));
        }
        let _ = fs::remove_dir_all(&dir);
        Ok(Outcome { key: job.key(), node: self.node.clone(), exit: out.status.code().unwrap_or(-1), outputs, ms, cached: false })
    }
}

fn walk(d: &Path, acc: &mut Vec<PathBuf>) -> Result<()> {
    for e in fs::read_dir(d)? {
        let p = e?.path();
        if p.is_dir() {
            walk(&p, acc)?;
        } else {
            acc.push(p);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use entity_proto::{JobState, Needs};

    #[test]
    fn runs_caches_and_materialises() {
        let home = crate::scratch_dir("runtest");
        let r = Runner::open("me", &home).unwrap();
        let input = r.blobs.put_bytes(b"abc\n").unwrap();
        let job = Job {
            id: "j".into(),
            run: vec!["sh".into(), "-c".into(), "wc -c < in/0 | tr -d ' '; cp $IN0 out/copy".into()],
            inputs: vec![input.clone()],
            needs: Needs::default(),
            env: None,
            cache: true,
            state: JobState::Queued,
            node: None,
            output: vec![],
        };
        let a = r.run(&job).unwrap();
        assert!(a.ok() && !a.cached);
        assert_eq!(r.blobs.get(a.output("stdout").unwrap()).unwrap(), b"4\n");
        assert_eq!(a.output("out/copy"), Some(&input));
        let b = r.run(&job).unwrap();
        assert!(b.cached);
        assert_eq!(a.outputs, b.outputs);
        assert_eq!(a.key, r.here(&job).unwrap().key(), "the key carries this node's env");
        assert_ne!(a.key, job.key());
        // A job pinned to another env is refused; cache=false always runs and never writes.
        assert!(r.run(&Job { env: Some(entity_proto::hash_bytes(b"other os")), ..job.clone() }).is_err());
        let fresh = Job { cache: false, ..job.clone() };
        assert!(!r.run(&fresh).unwrap().cached);
        let nc = Job { cache: false, run: vec!["echo".into(), "x".into()], ..job.clone() };
        assert!(!r.run(&nc).unwrap().cached && !r.run(&nc).unwrap().cached);
        assert!(r.cache.get(&r.here(&nc).unwrap().key()).is_none());
        // Failures are not cached.
        let bad = Job { run: vec!["false".into()], ..job };
        assert!(!r.run(&bad).unwrap().ok());
        assert!(r.cache.get(&r.here(&bad).unwrap().key()).is_none());
        fs::remove_dir_all(home).unwrap();
    }
}
