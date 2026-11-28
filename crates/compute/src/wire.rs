//! Compute over the wire (iroh, `crates/wire`): the `Wire` transport, and the RPC methods
//! a node serves to paired peers:
//!
//!   compute.caps       {holds, run}  -> live advert (caps, state, holds, env)
//!   compute.missing    {hashes}      -> the hashes not held
//!   compute.cache_get  {key}         -> Outcome | null (outputs made fetchable)
//!   compute.run        {job}         -> {outcome, pulled, pull_ms}
//!
//! Bytes never ride the RPC: inputs are pulled by the runner from the caller, and outputs
//! by the caller from the runner, as iroh blobs (BLAKE3-verified while streaming, and
//! re-verified when they enter the compute blob dir).
use crate::blob::Blobs;
use crate::node::{Ask, Node};
use crate::run::{Outcome, Runner};
use crate::transport::{advert, Transport};
use anyhow::{anyhow, bail, Context, Result};
use entity_proto::{Hash, Job};
use entity_wire::{Handler, Node as WireNode, RPC_ALPN};
use iroh::endpoint::Connection;
use iroh::EndpointId;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A peer reached over the wire. The calls are sync (the `Transport` trait is), so each one
/// blocks on the runtime that owns the wire node. Never call it from inside that runtime.
pub struct Wire {
    pub id: String,
    pub peer: EndpointId,
    node: Arc<WireNode>,
    rt: tokio::runtime::Handle,
    conn: Mutex<Option<Connection>>,
}

/// A paired peer by name or endpoint id.
pub fn find_peer(node: &WireNode, who: &str) -> Option<EndpointId> {
    node.peers().into_iter().find(|p| p.name == who || p.id.to_string() == who).map(|p| p.id)
}

impl Wire {
    pub fn new(id: &str, peer: EndpointId, node: Arc<WireNode>, rt: tokio::runtime::Handle) -> Self {
        Self { id: id.into(), peer, node, rt, conn: Mutex::new(None) }
    }

    /// One RPC on a kept-open connection; reconnects once if the connection died.
    fn call(&self, method: &str, mut req: Value) -> Result<Value> {
        req["method"] = method.into();
        self.rt.block_on(async {
            for attempt in 0..2 {
                let cached = self.conn.lock().unwrap().clone();
                let conn = match cached {
                    Some(c) if c.close_reason().is_none() => c,
                    _ => {
                        let c = tokio::time::timeout(Duration::from_secs(15), self.node.endpoint.connect(self.peer, RPC_ALPN))
                            .await
                            .map_err(|_| anyhow!("connect timed out"))??;
                        *self.conn.lock().unwrap() = Some(c.clone());
                        c
                    }
                };
                match entity_wire::request(&conn, &req).await {
                    Err(_) if attempt == 0 && conn.close_reason().is_some() => continue,
                    r => return r,
                }
            }
            unreachable!()
        })
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        if let Some(c) = self.conn.lock().unwrap().take() {
            c.close(0u32.into(), b"done");
        }
    }
}

impl Transport for Wire {
    fn id(&self) -> &str {
        &self.id
    }
    fn advert(&self, ask: &Ask) -> Result<Node> {
        Ok(serde_json::from_value(self.call("compute.caps", json!(ask))?)?)
    }
    fn missing(&self, hashes: &[Hash]) -> Result<Vec<Hash>> {
        Ok(serde_json::from_value(self.call("compute.missing", json!({ "hashes": hashes }))?)?)
    }
    /// Serve the blob from our wire store; the runner pulls it in `compute.run`.
    fn push(&self, hash: &Hash, from: &Blobs) -> Result<()> {
        let got = self.rt.block_on(self.node.add(&from.path(hash)?))?;
        if &got != hash {
            bail!("blob store mismatch: {hash} hashed as {got}");
        }
        Ok(())
    }
    fn fetch(&self, hash: &Hash, into: &Blobs) -> Result<()> {
        if !into.has(hash) {
            let tmp = into.path(hash)?.with_extension("wire");
            self.rt.block_on(self.node.fetch_from(self.peer, hash, &tmp))?;
            let r = into.put_verified(hash, std::fs::File::open(&tmp)?);
            let _ = std::fs::remove_file(&tmp);
            r?;
        }
        Ok(())
    }
    fn run(&self, job: &Job) -> Result<Outcome> {
        let mut v = self.call("compute.run", json!({ "job": job }))?;
        let pulled = v["pulled"].as_u64().unwrap_or(0);
        if pulled > 0 {
            eprintln!("  · {} pulled {} of input over the wire in {} ms", self.id, crate::place::human(pulled), v["pull_ms"]);
        }
        Ok(serde_json::from_value(v["outcome"].take())?)
    }
    fn cache_get(&self, key: &Hash) -> Result<Option<Outcome>> {
        Ok(serde_json::from_value(self.call("compute.cache_get", json!({ "key": key }))?)?)
    }
}

fn handler<F, Fut>(f: F) -> Handler
where
    F: Fn(EndpointId, Value) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Value>> + Send + 'static,
{
    Arc::new(move |peer, req| Box::pin(f(peer, req)))
}

/// Make `hashes` fetchable from our wire store (referenced in place, not copied).
async fn offer(node: &WireNode, blobs: &Blobs, hashes: &[Hash]) -> Result<()> {
    for h in hashes {
        node.add(&blobs.path(h)?).await?;
    }
    Ok(())
}

/// Register the compute methods on a wire node, running jobs with the runner at `home`.
pub fn serve(node: &Arc<WireNode>, me: &str, home: PathBuf) -> Result<()> {
    let runner = Arc::new(Runner::open(me, &home)?);
    let weak = Arc::downgrade(node);
    let blocking = |r: Arc<Runner>, f: fn(&Runner, Value) -> Result<Value>| {
        handler(move |_, req| {
            let r = r.clone();
            async move { tokio::task::spawn_blocking(move || f(&r, req)).await? }
        })
    };
    node.on("compute.caps", blocking(runner.clone(), |r, req| {
        let ask: Ask = serde_json::from_value(req)?;
        Ok(json!(advert(r, &ask)?))
    }));
    node.on("compute.missing", blocking(runner.clone(), |r, req| {
        let hs: Vec<Hash> = serde_json::from_value(req["hashes"].clone())?;
        Ok(json!(hs.into_iter().filter(|h| !r.blobs.has(h)).collect::<Vec<_>>()))
    }));
    let (r, w) = (runner.clone(), weak.clone());
    node.on("compute.cache_get", handler(move |_, req| {
        let (r, w) = (r.clone(), w.clone());
        async move {
            let key = req["key"].as_str().unwrap_or_default();
            let hit = r.cache.get(key).filter(|o| o.outputs.iter().all(|(_, h)| r.blobs.has(h)));
            if let (Some(o), Some(node)) = (&hit, w.upgrade()) {
                offer(&node, &r.blobs, &o.hashes()).await?;
            }
            Ok(json!(hit))
        }
    }));
    let (r, w) = (runner, weak);
    node.on("compute.run", handler(move |peer, req| {
        let (r, w) = (r.clone(), w.clone());
        async move {
            let node = w.upgrade().context("node shut down")?;
            let job: Job = serde_json::from_value(req["job"].clone())?;
            let t0 = Instant::now();
            let mut pulled = 0;
            for h in job.inputs.iter().filter(|h| !r.blobs.has(h)) {
                let tmp = r.blobs.path(h)?.with_extension("wire");
                pulled += node.fetch_from(peer, h, &tmp).await.with_context(|| format!("pull {h:.14}… from caller"))?;
                let res = r.blobs.put_verified(h, std::fs::File::open(&tmp)?);
                let _ = std::fs::remove_file(&tmp);
                res?;
            }
            let pull_ms = t0.elapsed().as_millis() as u64;
            let r2 = r.clone();
            let o = tokio::task::spawn_blocking(move || r2.run(&job)).await??;
            offer(&node, &r.blobs, &o.hashes()).await?;
            Ok(json!({ "outcome": o, "pulled": pulled, "pull_ms": pull_ms }))
        }
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Rules;
    use crate::transport::{Fleet, Local};
    use entity_proto::{JobState, Needs};

    /// Two compute nodes in one process, paired over the wire: a job placed on "b" moves its
    /// input and output as blobs, then hits the cache; cache=false always runs.
    #[test]
    fn job_runs_over_the_wire() -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let dir = crate::scratch_dir("wire");
        let (ha, hb) = (dir.join("a"), dir.join("b"));
        for (d, n) in [(&ha, "a"), (&hb, "b")] {
            std::fs::create_dir_all(d.join("wire"))?;
            std::fs::write(d.join("wire/config.json"), format!("{{\"name\":\"{n}\"}}"))?;
        }
        let (a, b) = rt.block_on(async { anyhow::Ok((WireNode::start(&ha).await?, WireNode::start(&hb).await?)) })?;
        serve(&b, "b", hb.clone())?;
        rt.block_on(async { a.accept(&b.pair_ticket().await).await })?;
        let peer = find_peer(&a, "b").context("paired")?;

        let local = Runner::open("a", &ha)?;
        let input = local.blobs.put_bytes(&vec![42u8; 300_000])?;
        let fleet = Fleet {
            local: &local,
            nodes: vec![Box::new(Local(Runner::open("a", &ha)?)), Box::new(Wire::new("b", peer, a.clone(), rt.handle().clone()))],
            placer: Box::new(Rules),
            log: Box::new(|_| {}),
        };
        let run = vec!["sh".into(), "-c".into(), "wc -c < in/0 | tr -d ' '; cp in/0 out/copy".into()];
        let job = Job { id: "j".into(), run, inputs: vec![input.clone()], needs: Needs { near: Some("b".into()), ..Default::default() }, env: None, cache: true, state: JobState::Queued, node: None, output: vec![] };
        let (o, p) = fleet.submit(&job)?;
        assert_eq!((o.node.as_str(), p.unwrap().node.as_str(), o.cached), ("b", "b", false));
        assert_eq!(local.blobs.get(o.output("stdout").unwrap())?, b"300000\n");
        assert_eq!(o.output("out/copy"), Some(&input));
        assert!(Runner::open("b", &hb)?.blobs.has(&input), "b pulled the input");
        let (o2, _) = fleet.submit(&job)?;
        assert!(o2.cached && o2.key == o.key);
        // b's own cache answers when ours is gone.
        std::fs::remove_dir_all(ha.join("cache"))?;
        let fresh = Runner::open("a", &ha)?;
        let fleet = Fleet { local: &fresh, ..fleet };
        let (o3, _) = fleet.submit(&job)?;
        assert!(o3.cached && o3.node == "b");
        let (o4, _) = fleet.submit(&Job { cache: false, ..job.clone() })?;
        assert!(!o4.cached);
        drop(fleet);
        rt.block_on(async {
            a.shutdown().await;
            b.shutdown().await;
        });
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }
}
