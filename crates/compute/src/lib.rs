//! entity-compute: make the fleet behave as one computer. See docs/compute.md.
//!
//! node      the advert (caps + live state + which hashes a node holds + env)
//! env       the env hash (os, arch, tool paths + versions) that goes into `Job::key()`
//! place     `pin` by work kind, then v1 rules / v2 scorer behind `Placer`
//! blob      local content-addressed store
//! run       local runner + result cache keyed by `Job::key()`
//! transport `Transport` trait, `Local`, `Ssh` (fallback), and `Fleet::submit`
//! wire      `Wire` transport + the `compute.*` RPC methods over crates/wire (iroh)
pub mod blob;
pub mod env;
pub mod node;
pub mod place;
pub mod run;
pub mod transport;
pub mod wire;

/// A fresh empty directory under the system temp dir.
pub fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("entity-compute-{tag}-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(test)]
mod tests {
    use crate::node::Node;
    use crate::place::Rules;
    use crate::run::{Outcome, Runner};
    use crate::transport::{Fleet, Local, Transport};
    use anyhow::{bail, Result};
    use entity_proto::{Hash, Job, JobState, Needs};

    /// A node that answers adverts and then dies mid-job.
    struct Flaky(Node);
    impl Transport for Flaky {
        fn id(&self) -> &str {
            &self.0.id
        }
        fn advert(&self, _: &crate::node::Ask) -> Result<Node> {
            Ok(self.0.clone())
        }
        fn missing(&self, h: &[Hash]) -> Result<Vec<Hash>> {
            Ok(h.to_vec())
        }
        fn push(&self, _: &Hash, _: &crate::blob::Blobs) -> Result<()> {
            Ok(())
        }
        fn fetch(&self, _: &Hash, _: &crate::blob::Blobs) -> Result<()> {
            bail!("gone")
        }
        fn run(&self, _: &Job) -> Result<Outcome> {
            bail!("connection lost")
        }
    }

    #[test]
    fn node_dies_mid_job_then_cache_hit() {
        let home = crate::scratch_dir("fleet");
        let local = Runner::open("me", &home).unwrap();
        let input = local.blobs.put_bytes(b"data").unwrap();
        let mut flaky = Node { id: "flaky".into(), ..Default::default() };
        flaky.state.on_ac = true;
        flaky.holds = vec![input.clone()];
        let fleet = Fleet {
            local: &local,
            nodes: vec![Box::new(Flaky(flaky)), Box::new(Local(Runner::open("me", &home).unwrap()))],
            placer: Box::new(Rules),
            log: Box::new(|_| {}),
        };
        let job = Job { id: "j".into(), run: vec!["cat".into(), "in/0".into()], inputs: vec![input], needs: Needs { near: Some("flaky".into()), ..Default::default() }, env: None, cache: true, state: JobState::Queued, node: None, output: vec![] };
        let (o, p) = fleet.submit(&job).unwrap();
        assert_eq!(p.unwrap().node, "me");
        assert_eq!(local.blobs.get(o.output("stdout").unwrap()).unwrap(), b"data");
        // The retry lands on me again, and my result (keyed with my env) is reused.
        let (o2, p2) = fleet.submit(&job).unwrap();
        assert!(o2.cached && p2.unwrap().node == "me");
        // Without near, the fast path answers before any advert.
        let free = Job { needs: Needs::default(), ..job.clone() };
        let (o3, p3) = fleet.submit(&free).unwrap();
        assert!(o3.cached && p3.is_none());
        // A result filed under another env (say, Linux) is never reused here.
        let only_other = Job { run: vec!["cat".into(), "in/0".into(), "-".into()], ..free.clone() };
        let foreign = Job { env: Some(entity_proto::hash_bytes(b"x86_64-linux")), ..only_other.clone() };
        local.cache.put(&Outcome { key: foreign.key(), node: "linux".into(), ..o3.clone() }).unwrap();
        let (o4, _) = fleet.submit(&only_other).unwrap();
        assert!(!o4.cached && o4.node == "me", "{o4:?}");
        // cache=false always runs.
        let (o5, _) = fleet.submit(&Job { cache: false, ..free }).unwrap();
        assert!(!o5.cached);
        std::fs::remove_dir_all(home).unwrap();
    }
}
