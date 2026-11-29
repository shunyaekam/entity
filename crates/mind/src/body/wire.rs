//! Event logs across nodes: `entity-wire --data <data> serve` as a child process (or the one
//! already serving this data dir). The wire gossips `events/<node>.jsonl` between paired nodes;
//! here, new lines that arrive in other nodes' logs are put on this node's bus, so they reach
//! the shell and wake the mind like local events (they are not copied into this node's log).
use crate::bridge::{jsonl_files, Follow};
use entity_kernel::Kernel;
use entity_proto::Event;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Make the wire write and gossip the same log file the kernel writes: its config `name` must be
/// this node's name. Sets it when missing; warns when it differs.
pub fn align_name(data: &Path, node: &str) -> anyhow::Result<()> {
    let p = data.join("wire").join("config.json");
    let mut cfg: Value = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| serde_json::json!({}));
    match cfg["name"].as_str() {
        Some(n) if !n.is_empty() && n != node => eprintln!("entity: wire name {n:?} differs from node {node:?}: this node's events will not sync (fix {})", p.display()),
        Some(n) if !n.is_empty() => {}
        _ => {
            cfg["name"] = node.into();
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(&p, serde_json::to_vec_pretty(&cfg)?)?;
        }
    }
    Ok(())
}

/// Other nodes' new events, from their synced logs. Lines already there at start, and events
/// older than `since` (a newly synced log's history), are skipped.
pub struct Remote { f: Follow, own: String, since: entity_proto::Time }

impl Remote {
    pub fn new(data: &Path, own: &str) -> Self {
        let mut f = Follow::default();
        for p in jsonl_files(&data.join("events")) { f.skip_to_end(&p); }
        Self { f, own: format!("{own}.jsonl"), since: entity_proto::now() }
    }

    pub fn poll(&mut self, data: &Path) -> Vec<Event> {
        let mut out = vec![];
        for p in jsonl_files(&data.join("events")) {
            if p.file_name().is_some_and(|n| n.to_string_lossy() == self.own) { continue; }
            out.extend(self.f.new_lines(&p).iter().filter_map(|l| serde_json::from_str::<Event>(l).ok()).filter(|e| e.time >= self.since));
        }
        out.sort_by_key(|e| e.id);
        out
    }
}

pub async fn run(k: Arc<Kernel>) {
    if let Err(e) = align_name(&k.data, &k.node) { eprintln!("entity: wire config: {e}"); }
    let sock = k.data.join("wire").join("ctl.sock");
    let _child = if tokio::net::UnixStream::connect(&sock).await.is_ok() {
        eprintln!("entity: wire: using the entity-wire already serving {}", k.data.display());
        None
    } else {
        let bin = super::sibling("ENTITY_WIRE_BIN", "entity-wire");
        let spawned = Command::new(&bin).arg("--data").arg(&k.data).arg("serve")
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn();
        match spawned {
            Ok(mut c) => {
                eprintln!("entity: wire: started {} (pair once with: entity-wire --data {} pair)", bin.display(), k.data.display());
                for out in [c.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), c.stderr.take().map(|s| Box::new(s) as _)].into_iter().flatten() {
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(out).lines();
                        while let Ok(Some(l)) = lines.next_line().await { eprintln!("wire: {l}"); }
                    });
                }
                Some(c)
            }
            Err(e) => {
                eprintln!("entity: wire off: cannot start {} ({e}; build it: cargo build -p entity-wire)", bin.display());
                None
            }
        }
    };
    // Keep relaying even without our own child: another entity-wire may be serving this dir.
    let mut remote = Remote::new(&k.data, &k.node);
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        for ev in remote.poll(&k.data) { k.publish(ev); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn name_is_set_once() {
        let d = tempfile::tempdir().unwrap();
        align_name(d.path(), "mac").unwrap();
        let cfg: Value = serde_json::from_slice(&std::fs::read(d.path().join("wire/config.json")).unwrap()).unwrap();
        assert_eq!(cfg["name"], "mac");
        std::fs::write(d.path().join("wire/config.json"), r#"{"name":"other","relay":"https://r"}"#).unwrap();
        align_name(d.path(), "mac").unwrap();
        let cfg: Value = serde_json::from_slice(&std::fs::read(d.path().join("wire/config.json")).unwrap()).unwrap();
        assert_eq!(cfg["name"], "other", "an existing name is left alone");
    }

    #[test]
    fn only_new_lines_of_other_nodes_are_relayed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("events")).unwrap();
        let line = |e: &Event| serde_json::to_string(e).unwrap() + "\n";
        let old = Event::new("backdesk", "senses", "message.in", json!({"text": "old"}));
        std::fs::write(d.path().join("events/backdesk.jsonl"), line(&old)).unwrap();
        let mut r = Remote::new(d.path(), "mac");
        assert!(r.poll(d.path()).is_empty());
        let new = Event::new("backdesk", "senses", "message.in", json!({"text": "new"}));
        let mine = Event::new("mac", "you", "you.said", json!({"text": "mine"}));
        let mut f = std::fs::OpenOptions::new().append(true).open(d.path().join("events/backdesk.jsonl")).unwrap();
        std::io::Write::write_all(&mut f, line(&new).as_bytes()).unwrap();
        std::fs::write(d.path().join("events/mac.jsonl"), line(&mine)).unwrap();
        // a node seen for the first time: its history is skipped, its new events are not
        let mut hist = Event::new("phone", "x", "x.y", json!({}));
        hist.time = old.time - chrono::Duration::days(1);
        std::fs::write(d.path().join("events/phone.jsonl"), line(&hist)).unwrap();
        let got = r.poll(d.path());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].body["text"], "new");
    }
}
