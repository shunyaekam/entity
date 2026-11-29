//! Event logs across nodes: `entity-wire --data <data> serve` as a child process (or the one
//! already serving this data dir). The wire gossips `events/<node>.jsonl` between paired nodes;
//! here, new lines that arrive in other nodes' logs are put on this node's bus, so they reach
//! the shell and wake the mind like local events (they are not copied into this node's log).
use crate::bridge::{jsonl_files, Follow};
use entity_kernel::Kernel;
use entity_proto::Event;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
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

/// Other nodes' new events, from their synced logs. Where this node stopped reading each log is
/// kept in `<data>/wire/relayed.json`, so lines that arrived while it was off (or asleep, or not
/// yet synced) are relayed when it starts again: the mind catches up. A log with no saved place
/// is new to this node: lines already there at start, and events older than `since` (a newly
/// synced log's history), are skipped.
pub struct Remote { f: Follow, own: String, since: entity_proto::Time, cursor: std::path::PathBuf, known: HashSet<String> }

fn file_name(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

impl Remote {
    pub fn new(data: &Path, own: &str) -> Self {
        let cursor = data.join("wire").join("relayed.json");
        let saved: HashMap<String, u64> = std::fs::read(&cursor).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut f = Follow::default();
        let mut known = HashSet::new();
        for p in jsonl_files(&data.join("events")) {
            let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            match saved.get(&file_name(&p)) {
                Some(&at) if at <= len => { f.seek(&p, at); known.insert(file_name(&p)); }
                _ => f.skip_to_end(&p),
            }
        }
        let r = Self { f, own: format!("{own}.jsonl"), since: entity_proto::now(), cursor, known };
        r.save(data); // so a log seen now is caught up after a stop, even if nothing new arrived
        r
    }

    pub fn poll(&mut self, data: &Path) -> Vec<Event> {
        let mut out = vec![];
        let mut moved = false;
        for p in jsonl_files(&data.join("events")) {
            let name = file_name(&p);
            if name == self.own { continue; }
            let before = self.f.offset(&p);
            let lines = self.f.new_lines(&p);
            moved |= self.f.offset(&p) != before;
            let evs = lines.iter().filter_map(|l| serde_json::from_str::<Event>(l).ok());
            if self.known.contains(&name) { out.extend(evs) } else { out.extend(evs.filter(|e| e.time >= self.since)) }
        }
        if moved { self.save(data); }
        out.sort_by_key(|e| (e.time, e.id));
        out
    }

    fn save(&self, data: &Path) {
        let at: HashMap<String, u64> = jsonl_files(&data.join("events")).iter()
            .filter_map(|p| Some((file_name(p), self.f.offset(p)?))).filter(|(n, _)| *n != self.own).collect();
        let tmp = self.cursor.with_extension("tmp");
        let ok = std::fs::create_dir_all(self.cursor.parent().unwrap()).is_ok()
            && std::fs::write(&tmp, serde_json::to_vec(&at).unwrap_or_default()).is_ok()
            && std::fs::rename(&tmp, &self.cursor).is_ok();
        if !ok { eprintln!("entity: wire: cannot save {}", self.cursor.display()); }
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

    #[test]
    fn events_that_arrived_while_off_are_caught_up() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("events")).unwrap();
        let log = d.path().join("events/backdesk.jsonl");
        let append = |e: &Event| {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
            std::io::Write::write_all(&mut f, (serde_json::to_string(e).unwrap() + "\n").as_bytes()).unwrap();
        };
        append(&Event::new("backdesk", "x", "you.said", json!({"text": "history"})));
        // first run: history is skipped, a new line is relayed, the place is saved
        let mut r = Remote::new(d.path(), "mac");
        append(&Event::new("backdesk", "x", "you.said", json!({"text": "live"})));
        assert_eq!(r.poll(d.path()).iter().map(|e| e.body["text"].clone()).collect::<Vec<_>>(), [json!("live")]);
        drop(r);
        // off: backdesk's events sync in (older than the next start)
        append(&Event::new("backdesk", "x", "you.said", json!({"text": "while off 1"})));
        append(&Event::new("backdesk", "x", "you.said", json!({"text": "while off 2"})));
        std::thread::sleep(std::time::Duration::from_millis(5));
        // next run: both are relayed once, nothing older
        let mut r = Remote::new(d.path(), "mac");
        let got: Vec<_> = r.poll(d.path()).iter().map(|e| e.body["text"].clone()).collect();
        assert_eq!(got, [json!("while off 1"), json!("while off 2")]);
        assert!(r.poll(d.path()).is_empty());
        drop(r);
        assert!(Remote::new(d.path(), "mac").poll(d.path()).is_empty(), "nothing is relayed twice");
    }
}
