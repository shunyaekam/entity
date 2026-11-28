//! The five shared shapes. See docs/contracts.md.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type Time = chrono::DateTime<chrono::Utc>;
/// "b3:<hex>", the BLAKE3 hash of a file's content.
pub type Hash = String;
pub type NodeId = String;

pub fn now() -> Time {
    chrono::Utc::now()
}

pub fn hash_bytes(b: &[u8]) -> Hash {
    format!("b3:{}", blake3::hash(b).to_hex())
}

/// Something happened.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub id: ulid::Ulid,
    pub time: Time,
    pub node: NodeId,
    pub source: String,
    /// noun.verb, e.g. "message.in", "file.new", "you.chose"
    pub kind: String,
    pub body: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ulid::Ulid>,
}

impl Event {
    pub fn new(node: &str, source: &str, kind: &str, body: Value) -> Self {
        Self { id: ulid::Ulid::new(), time: now(), node: node.into(), source: source.into(), kind: kind.into(), body, parent: None }
    }
}

/// One row of the index: the map of all files.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Thing {
    pub hash: Hash,
    /// "node:/path" locations; the same content can live in several places.
    pub r#where: Vec<String>,
    /// photo, video, audio, note, doc, mail, message, code, web, archive, other
    pub kind: String,
    pub arrived: Option<Time>,
    /// The thing's own time (EXIF, publish date), if known.
    pub time: Option<Time>,
    pub source: String,
    /// true = the user made it, false = it was received.
    pub made: bool,
    pub size: u64,
    #[serde(default)]
    pub people: Vec<String>,
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub topic: Vec<String>,
    #[serde(default)]
    pub links: Vec<Hash>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LineType { Text, ToolCall, ToolResult, Spawn, Done }

/// One step of an agent. One writer per file: agents/<agent>.jsonl
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptLine {
    pub time: Time,
    pub agent: String,
    pub parent: Option<String>,
    pub model: String,
    pub r#type: LineType,
    pub content: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_at: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Needs {
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub ram_gb: f32,
    /// Prefer the node holding this data / sensor.
    #[serde(default)]
    pub near: Option<NodeId>,
    #[serde(default)]
    pub kind: Option<WorkKind>,
    /// Spending cap for cloud nodes.
    #[serde(default)]
    pub max_usd: Option<f32>,
}

/// The four kinds of work, each placed differently (see docs/compute.md).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind { Realtime, Interactive, Session, Batch }

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState { Queued, Running, Done, Failed }

fn yes() -> bool { true }

/// Work to run on the best machine. Identified by its command and input hashes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Job {
    pub id: String,
    pub run: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<Hash>,
    #[serde(default)]
    pub needs: Needs,
    /// Hash of the toolchain/platform the job runs in. Part of the cache key,
    /// because the same command can give different bytes on different machines.
    #[serde(default)]
    pub env: Option<Hash>,
    /// false for impure jobs that must never be served from cache.
    #[serde(default = "yes")]
    pub cache: bool,
    pub state: JobState,
    pub node: Option<NodeId>,
    #[serde(default)]
    pub output: Vec<Hash>,
}

impl Job {
    /// The cache key: the same command on the same inputs in the same env gives the same result.
    pub fn key(&self) -> Hash {
        hash_bytes(serde_json::to_string(&(&self.run, &self.inputs, &self.env)).unwrap().as_bytes())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThingState { Idle, Working, Needs, Done }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SceneThing {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub sub: Option<String>,
    pub state: ThingState,
    /// node, photo, note, person, web, doc ... the true form the canvas should draw
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Choice { pub id: String, pub label: String }

/// What the canvas shows. The mind sends meaning; the canvas draws.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Scene {
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub things: Vec<SceneThing>,
    #[serde(default)]
    pub edges: Vec<(String, String)>,
    #[serde(default)]
    pub choices: Vec<Choice>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_roundtrip() {
        let e = Event::new("mac", "test", "you.said", serde_json::json!({"text":"hi"}));
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
    }
    #[test]
    fn job_key_stable() {
        let j = Job { id: "a".into(), run: vec!["echo".into()], inputs: vec![], needs: Needs::default(), env: None, cache: true, state: JobState::Queued, node: None, output: vec![] };
        let mut k = j.clone(); k.id = "b".into();
        assert_eq!(j.key(), k.key());
    }
}
