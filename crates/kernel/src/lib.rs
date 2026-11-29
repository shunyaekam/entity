//! The kernel: an append-only event log, an in-process bus, timers, and the agent tree.
//!
//! Files under `<data>`:
//! - `events/<node>.jsonl`  this node's event log (one writer: the kernel)
//! - `agents/<id>.jsonl`    one transcript per agent (one writer: that agent)
//! - `agents/tree.json`     snapshot of the agent tree
//! - `inbox.jsonl`          events dropped in by other processes (`entity say`)
use entity_proto::{Event, Time, TranscriptLine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

pub use tokio::sync::broadcast::Receiver;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentState { Running, Done, Failed }

/// One node of the agent tree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Agent {
    pub id: String,
    pub parent: Option<String>,
    pub model: String,
    pub state: AgentState,
}

pub struct Kernel {
    pub data: PathBuf,
    pub node: String,
    log: Mutex<File>,
    bus: broadcast::Sender<Event>,
    agents: Mutex<BTreeMap<String, Agent>>,
}

pub fn log_path(data: &Path, node: &str) -> PathBuf { data.join("events").join(format!("{node}.jsonl")) }
pub fn transcript_path(data: &Path, agent: &str) -> PathBuf { data.join("agents").join(format!("{agent}.jsonl")) }
pub fn inbox_path(data: &Path) -> PathBuf { data.join("inbox.jsonl") }

fn append_line(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(format!("{}\n", serde_json::to_string(value)?).as_bytes())?;
    Ok(())
}

/// Read every parseable line of a JSONL file. Bad lines are skipped.
pub fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    let Ok(f) = File::open(path) else { return vec![] };
    BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()
}

/// Drop an event in the inbox for a running daemon to pick up.
pub fn inbox_push(data: &Path, ev: &Event) -> anyhow::Result<()> {
    fs::create_dir_all(data)?;
    append_line(&inbox_path(data), ev)
}

impl Kernel {
    pub fn open(data: impl Into<PathBuf>, node: &str) -> anyhow::Result<Arc<Self>> {
        let data = data.into();
        fs::create_dir_all(data.join("events"))?;
        fs::create_dir_all(data.join("agents"))?;
        let log = OpenOptions::new().create(true).append(true).open(log_path(&data, node))?;
        let (bus, _) = broadcast::channel(1024);
        Ok(Arc::new(Self { data, node: node.into(), log: Mutex::new(log), bus, agents: Mutex::new(BTreeMap::new()) }))
    }

    /// Make an event that happened on this node.
    pub fn event(&self, source: &str, kind: &str, body: serde_json::Value) -> Event {
        Event::new(&self.node, source, kind, body)
    }

    /// Append to the log, then put it on the bus. The log is the truth; the bus is a convenience.
    pub fn emit(&self, ev: Event) -> anyhow::Result<()> {
        let line = format!("{}\n", serde_json::to_string(&ev)?);
        self.log.lock().unwrap().write_all(line.as_bytes())?;
        let _ = self.bus.send(ev); // no subscribers is fine
        Ok(())
    }

    pub fn subscribe(&self) -> Receiver<Event> { self.bus.subscribe() }

    /// Put an event that is already logged elsewhere (another node's log, synced by the wire)
    /// on the bus, without writing it to this node's log.
    pub fn publish(&self, ev: Event) { let _ = self.bus.send(ev); }

    pub fn events(&self) -> Vec<Event> { read_jsonl(&log_path(&self.data, &self.node)) }

    /// Emit `ev` after `after`.
    pub fn wake_after(self: &Arc<Self>, after: Duration, ev: Event) {
        let k = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let _ = k.emit(ev);
        });
    }

    /// Emit `ev` at `at` (immediately if `at` is past).
    pub fn wake_at(self: &Arc<Self>, at: Time, ev: Event) {
        let after = (at - entity_proto::now()).to_std().unwrap_or_default();
        self.wake_after(after, ev);
    }

    /// Poll the inbox and emit what arrives. The file is renamed before reading so no line is read twice.
    pub fn watch_inbox(self: &Arc<Self>, every: Duration) {
        let k = self.clone();
        tokio::spawn(async move {
            loop {
                for ev in k.take_inbox() {
                    let _ = k.emit(ev);
                }
                tokio::time::sleep(every).await;
            }
        });
    }

    pub fn take_inbox(&self) -> Vec<Event> {
        let inbox = inbox_path(&self.data);
        let taken = self.data.join(format!("inbox.{}.taken", ulid::Ulid::new()));
        if fs::rename(&inbox, &taken).is_err() {
            return vec![];
        }
        std::thread::sleep(Duration::from_millis(20)); // let an in-flight append land
        let evs = read_jsonl(&taken);
        let _ = fs::remove_file(&taken);
        evs
    }

    // ---- agent tree ----

    pub fn register(&self, agent: Agent) { self.agents.lock().unwrap().insert(agent.id.clone(), agent); self.save_tree(); }

    pub fn set_state(&self, id: &str, state: AgentState) {
        if let Some(a) = self.agents.lock().unwrap().get_mut(id) { a.state = state; }
        self.save_tree();
    }

    pub fn agent(&self, id: &str) -> Option<Agent> { self.agents.lock().unwrap().get(id).cloned() }

    pub fn agents(&self) -> Vec<Agent> { self.agents.lock().unwrap().values().cloned().collect() }

    pub fn children(&self, id: &str) -> Vec<Agent> {
        self.agents.lock().unwrap().values().filter(|a| a.parent.as_deref() == Some(id)).cloned().collect()
    }

    fn save_tree(&self) {
        let tree: Vec<Agent> = self.agents();
        if let Ok(s) = serde_json::to_string_pretty(&tree) {
            let _ = fs::write(self.data.join("agents").join("tree.json"), s);
        }
    }
}

/// The single writer of one agent's transcript file.
pub struct Transcript { file: File, pub lines: u64 }

impl Transcript {
    pub fn open(data: &Path, agent: &str) -> anyhow::Result<Self> {
        let path = transcript_path(data, agent);
        if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
        let lines = read_jsonl::<serde_json::Value>(&path).len() as u64;
        Ok(Self { file: OpenOptions::new().create(true).append(true).open(path)?, lines })
    }

    pub fn write(&mut self, line: &TranscriptLine) -> anyhow::Result<()> {
        self.file.write_all(format!("{}\n", serde_json::to_string(line)?).as_bytes())?;
        self.lines += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use entity_proto::LineType;
    use serde_json::json;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("entity-kernel-{name}-{}", ulid::Ulid::new()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[tokio::test]
    async fn emit_logs_and_broadcasts() {
        let d = tmp("emit");
        let k = Kernel::open(&d, "n1").unwrap();
        let mut rx = k.subscribe();
        k.emit(k.event("test", "you.said", json!({"text":"hi"}))).unwrap();
        assert_eq!(rx.recv().await.unwrap().kind, "you.said");
        assert_eq!(k.events().len(), 1);
        assert!(log_path(&d, "n1").exists());
    }

    #[tokio::test]
    async fn inbox_is_taken_once() {
        let d = tmp("inbox");
        let k = Kernel::open(&d, "n1").unwrap();
        inbox_push(&d, &Event::new("n1", "cli", "you.said", json!({"text":"a"}))).unwrap();
        inbox_push(&d, &Event::new("n1", "cli", "you.said", json!({"text":"b"}))).unwrap();
        assert_eq!(k.take_inbox().len(), 2);
        assert!(k.take_inbox().is_empty());
    }

    #[tokio::test]
    async fn timer_fires() {
        let k = Kernel::open(tmp("timer"), "n1").unwrap();
        let mut rx = k.subscribe();
        k.wake_after(Duration::from_millis(10), k.event("kernel", "timer.fired", json!({})));
        assert_eq!(rx.recv().await.unwrap().kind, "timer.fired");
    }

    #[test]
    fn tree_and_transcript() {
        let d = tmp("tree");
        let k = Kernel::open(&d, "n1").unwrap();
        k.register(Agent { id: "a1".into(), parent: Some("mind".into()), model: "claude".into(), state: AgentState::Running });
        k.set_state("a1", AgentState::Done);
        assert_eq!(k.children("mind")[0].state, AgentState::Done);
        let mut t = Transcript::open(&d, "a1").unwrap();
        t.write(&TranscriptLine { time: entity_proto::now(), agent: "a1".into(), parent: Some("mind".into()), model: "claude".into(), r#type: LineType::Text, content: json!("hi"), fork_at: None }).unwrap();
        assert_eq!(Transcript::open(&d, "a1").unwrap().lines, 1);
    }
}
