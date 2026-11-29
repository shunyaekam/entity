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
pub enum LineType {
    Text, ToolCall, ToolResult, Spawn, Done,
    /// What the owner (or whoever drives the agent) typed. Added 2026-11-29 for agent sessions.
    User,
}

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

/// Where a coding-agent session stands (docs/contracts.md §3.1).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Mid-turn and written to in the last few minutes.
    Running,
    /// The turn ended (or stalled) recently: the agent waits for its owner.
    Waiting,
    /// Quiet for a long time.
    #[default]
    Done,
    /// Stopped by a rate or usage limit that has not reset yet.
    Limited,
}

/// Tokens a session used, summed once per model message.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(default)] pub input: u64,
    #[serde(default)] pub output: u64,
    #[serde(default)] pub cache_read: u64,
    #[serde(default)] pub cache_write: u64,
    #[serde(default)] pub reasoning: u64,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.input += o.input; self.output += o.output; self.cache_read += o.cache_read;
        self.cache_write += o.cache_write; self.reasoning += o.reasoning;
    }
    pub fn total(&self) -> u64 { self.input + self.output + self.cache_read + self.cache_write + self.reasoning }
}

/// One coding-agent session (Claude Code, Codex, Gemini, Antigravity, Cursor) found in an engine's
/// own store on some node. Its steps read as TranscriptLines; it indexes as a Thing (`Session::thing`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Session {
    /// The engine's own session id (what `--resume` takes).
    pub id: String,
    /// claude, codex, gemini, antigravity, cursor
    pub engine: String,
    pub node: NodeId,
    /// The store file on `node`.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<Time>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Time>,
    /// Prompts the owner typed.
    #[serde(default)]
    pub turns: u64,
    /// Transcript steps read.
    #[serde(default)]
    pub steps: u64,
    #[serde(default)]
    pub usage: Usage,
    /// true while the agent is mid-turn (a prompt or tool result waits for the model).
    #[serde(default)]
    pub open: bool,
    /// The last limit the session hit, and when it resets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited_until: Option<Time>,
    /// Who drives it: "human" (someone typing), "sdk" (`claude -p`/SDK), "codex_exec", an IDE originator…
    /// Headless runs (sdk, exec) never wait for the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The parent session for a subagent thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The first prompt, clipped: what the session is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    #[serde(default)]
    pub status: SessionStatus,
}

impl Session {
    /// `engine:id`, unique across engines and nodes (ids are UUIDs).
    pub fn key(&self) -> String { format!("{}:{}", self.engine, self.id) }

    /// A scripted run (`claude -p`, the SDK, `codex exec`), not a chat someone is in.
    pub fn headless(&self) -> bool { matches!(self.origin.as_deref(), Some("sdk" | "codex_exec" | "exec")) }

    /// Work out `status` at `now` from what was read.
    pub fn status_at(&self, now: Time) -> SessionStatus {
        let age = self.last.map(|l| now - l).unwrap_or(chrono::Duration::days(365));
        if self.limited_until.is_some_and(|t| t > now) { return SessionStatus::Limited; }
        if self.limit.is_some() && self.limited_until.is_none() && age < chrono::Duration::hours(5) { return SessionStatus::Limited; }
        if self.open && age < chrono::Duration::minutes(10) { return SessionStatus::Running; }
        if self.headless() && !self.open { return SessionStatus::Done; }
        if age < chrono::Duration::hours(12) { return SessionStatus::Waiting; }
        SessionStatus::Done
    }

    /// The session as a row of the index.
    pub fn thing(&self) -> Thing {
        Thing {
            hash: format!("session:{}", self.key()),
            r#where: vec![format!("{}:{}", self.node, self.path)],
            kind: "session".into(),
            arrived: self.started,
            time: self.last,
            source: self.engine.clone(),
            made: true,
            size: self.steps,
            topic: self.title.iter().cloned().collect(),
            ..Default::default()
        }
    }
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

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThingState { #[default] Idle, Working, Needs, Done }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SceneThing {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub sub: Option<String>,
    /// Missing = idle (models often leave it out on plain things; the whole scene must not be lost).
    #[serde(default)]
    pub state: ThingState,
    /// node, photo, note, person, web, doc ... the true form the canvas should draw
    pub kind: String,
    /// A pictogram name (see docs/contracts.md). Without it the canvas guesses from the words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The thing's own content, e.g. a message's text. Shown on touch.
    /// For `kind: "view"` it is model-written HTML/JS, drawn in a sandboxed iframe (no network).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Optional size hint in CSS px, [width, height]. Used by `view` things; the canvas clamps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    /// Hand fields (docs/interaction.md): how the owner's hand left the thing. Presentational only.
    /// `open`: its own content is showing (peek).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
    /// Where it was put, as fractions of the screen [x, y] (0..1). `[]` in a patch = back to its own spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Vec<f64>>,
    /// How near it is: 0 normal, + nearer, - farther; -3 = put away (never deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
    /// The id of the thing it is stacked on. `""` in a patch = not stacked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

impl SceneThing {
    pub fn new(id: &str, label: &str, kind: &str, state: ThingState) -> Self {
        Self { id: id.into(), label: label.into(), sub: None, state, kind: kind.into(), icon: None, body: None, size: None, open: None, at: None, z: None, on: None }
    }
}

/// A change to some fields of one scene thing, by id. Fields left out stay as they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ThingPatch {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ThingState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    /// Hand fields (docs/interaction.md): how the owner's hand left the thing. Presentational only.
    /// `open`: its own content is showing (peek).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
    /// Where it was put, as fractions of the screen [x, y] (0..1). `[]` in a patch = back to its own spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Vec<f64>>,
    /// How near it is: 0 normal, + nearer, - farther; -3 = put away (never deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
    /// The id of the thing it is stacked on. `""` in a patch = not stacked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

/// A small update to the current Scene (`scene.patch` event / `{"patch":…}` message): only what
/// changed, e.g. a `view` thing's new body. A patch for an unknown id adds the thing if it has
/// a label and a kind, and is ignored otherwise.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScenePatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub things: Vec<ThingPatch>,
    /// The thing the eye is on (hand field); `""` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

impl ScenePatch {
    /// Only the hand fields (open, at, z, on, focus) of things already in `scene`: what a gesture may
    /// change. Everything else (caption, label, state, body, new things) is dropped.
    pub fn hand_only(&self, scene: &Scene) -> ScenePatch {
        let known = |id: &str| scene.things.iter().any(|t| t.id == id);
        let things = self.things.iter().filter(|t| known(&t.id)).map(|t| ThingPatch {
            id: t.id.clone(), open: t.open, at: t.at.clone(), z: t.z, on: t.on.clone(), ..Default::default()
        }).filter(|t| t.open.is_some() || t.at.is_some() || t.z.is_some() || t.on.is_some()).collect();
        let focus = self.focus.clone().filter(|f| f.is_empty() || known(f));
        ScenePatch { caption: None, things, focus }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// yes, no, talk, next. Without it the canvas guesses from the words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A group of things in the depth view, drawn as a field of dots.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Cluster {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub count: u64,
    /// The kind of thing in the group (photo, person, code ...).
    #[serde(default)]
    pub kind: String,
    /// How many dots to draw. Default: about 1.6 * sqrt(count).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
}

/// What lies behind the blank screen: today, then everything, then the whole life.
/// Sent on its own (`depth.set` event / `{"depth":…}` message), not inside a Scene,
/// because it changes slowly and is not part of what the mind is saying now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Depth {
    /// Up to 12 things touched today. `state: working` draws an agent's light on one.
    #[serde(default)]
    pub today: Vec<SceneThing>,
    /// Up to 10 groups. The first photo group becomes the timeline strip.
    #[serde(default)]
    pub clusters: Vec<Cluster>,
    /// First and last year of the user's life in the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<(i32, i32)>,
}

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
    /// The thing the eye is on (hand field, docs/interaction.md); the rest recede.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

/// Cleared hand values are stored as absent, so "closed", "back in its spot", "normal distance"
/// and "not stacked" all look the same as never touched.
fn tidy_hand(t: &mut SceneThing) {
    if t.open == Some(false) { t.open = None; }
    if t.at.as_ref().is_some_and(|a| a.len() != 2) { t.at = None; }
    if t.z == Some(0.0) { t.z = None; }
    if t.on.as_deref() == Some("") || t.on.as_deref() == Some(t.id.as_str()) { t.on = None; }
}

impl Scene {
    /// Merge a patch into this scene.
    pub fn apply(&mut self, p: &ScenePatch) {
        if let Some(c) = &p.caption { self.caption = Some(c.clone()); }
        for tp in &p.things {
            let t = match self.things.iter_mut().find(|t| t.id == tp.id) {
                Some(t) => t,
                None => match (&tp.label, &tp.kind) {
                    (Some(l), Some(k)) => { self.things.push(SceneThing::new(&tp.id, l, k, ThingState::Idle)); self.things.last_mut().unwrap() }
                    _ => continue,
                },
            };
            if let Some(v) = &tp.label { t.label = v.clone(); }
            if let Some(v) = &tp.sub { t.sub = Some(v.clone()); }
            if let Some(v) = tp.state { t.state = v; }
            if let Some(v) = &tp.kind { t.kind = v.clone(); }
            if let Some(v) = &tp.icon { t.icon = Some(v.clone()); }
            if let Some(v) = &tp.body { t.body = Some(v.clone()); }
            if let Some(v) = tp.size { t.size = Some(v); }
            if let Some(v) = tp.open { t.open = Some(v); }
            if let Some(v) = &tp.at { t.at = Some(v.clone()); }
            if let Some(v) = tp.z { t.z = Some(v); }
            if let Some(v) = &tp.on { t.on = Some(v.clone()); }
            tidy_hand(t);
        }
        if let Some(f) = &p.focus { self.focus = Some(f.clone()); }
        self.tidy_focus();
    }

    fn tidy_focus(&mut self) {
        if let Some(f) = &self.focus { if f.is_empty() || !self.things.iter().any(|t| &t.id == f) { self.focus = None; } }
    }

    /// Mind wins, field by field: hand fields this (new) scene leaves out are kept from `prev` for
    /// things that are still here; the ones it sets win. Same rule as `keepHand` in apps/shell/src/touch.js.
    pub fn keep_hand(&mut self, prev: &Scene) {
        for t in &mut self.things {
            if let Some(o) = prev.things.iter().find(|o| o.id == t.id) {
                if t.open.is_none() { t.open = o.open; }
                if t.at.is_none() { t.at = o.at.clone(); }
                if t.z.is_none() { t.z = o.z; }
                if t.on.is_none() { t.on = o.on.clone(); }
            }
            tidy_hand(t);
        }
        if self.focus.is_none() { self.focus = prev.focus.clone(); }
        self.tidy_focus();
    }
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
    #[test]
    fn scene_new_fields_are_optional() {
        let s: Scene = serde_json::from_str(r#"{"things":[{"id":"a","label":"A","state":"idle","kind":"node"}],"choices":[{"id":"ok","label":"OK"}]}"#).unwrap();
        assert_eq!(s.things[0].icon, None);
        assert_eq!(s.choices[0].icon, None);
        let t = SceneThing { icon: Some("server".into()), body: Some("hi".into()), ..SceneThing::new("a", "A", "node", ThingState::Idle) };
        let j = serde_json::to_string(&t).unwrap();
        assert!(j.contains("\"icon\":\"server\""));
        assert!(!serde_json::to_string(&SceneThing::new("a", "A", "node", ThingState::Idle)).unwrap().contains("icon"));
        let d: Depth = serde_json::from_str(r#"{"today":[{"id":"p","label":"P","state":"working","kind":"photo"}],"clusters":[{"id":"c","name":"C","count":3,"kind":"photo"}],"span":[2007,2026]}"#).unwrap();
        assert_eq!(d.span, Some((2007, 2026)));
        let t: SceneThing = serde_json::from_str(r#"{"id":"r","label":"Reply","kind":"message"}"#).unwrap();
        assert_eq!(t.state, ThingState::Idle);
    }
    #[test]
    fn view_things_and_patches() {
        // old scenes (no size) still parse; a view carries HTML in body and an optional size
        let mut s: Scene = serde_json::from_str(r#"{"things":[{"id":"sleep","label":"Sleep","kind":"view","body":"<svg></svg>","size":[360,200]},{"id":"r","label":"R","kind":"note"}]}"#).unwrap();
        assert_eq!(s.things[0].size, Some((360, 200)));
        assert!(!serde_json::to_string(&s.things[1]).unwrap().contains("size"));
        let p: ScenePatch = serde_json::from_str(r#"{"caption":"Updated.","things":[{"id":"sleep","body":"<svg id=2></svg>"},{"id":"new","label":"N","kind":"view","body":"<p>"},{"id":"ghost","body":"x"}]}"#).unwrap();
        s.apply(&p);
        assert_eq!(s.caption.as_deref(), Some("Updated."));
        assert_eq!(s.things[0].body.as_deref(), Some("<svg id=2></svg>"));
        assert_eq!(s.things[0].label, "Sleep");
        assert_eq!(s.things[0].size, Some((360, 200)));
        assert_eq!(s.things.len(), 3);
        assert_eq!(s.things[2].kind, "view");
        assert_eq!(serde_json::to_string(&ScenePatch::default()).unwrap(), "{}");
    }
    #[test]
    fn hand_fields_apply_undo_and_keep() {
        let s0: Scene = serde_json::from_str(r#"{"things":[{"id":"a","label":"A","kind":"note"},{"id":"b","label":"B","kind":"photo"}]}"#).unwrap();
        assert!(!serde_json::to_string(&s0).unwrap().contains("focus"), "old scenes serialize as before");
        // a gesture's patch and its inverse (as touch.js writes them) bring the scene back exactly
        let p: ScenePatch = serde_json::from_str(r#"{"focus":"a","things":[{"id":"a","open":true,"at":[0.2,0.7]},{"id":"b","on":"a","z":-3}]}"#).unwrap();
        let inv: ScenePatch = serde_json::from_str(r#"{"focus":"","things":[{"id":"a","open":false,"at":[]},{"id":"b","on":"","z":0}]}"#).unwrap();
        let mut s = s0.clone();
        s.apply(&p);
        assert_eq!(s.focus.as_deref(), Some("a"));
        assert_eq!(s.things[0].at, Some(vec![0.2, 0.7]));
        assert_eq!(s.things[1].on.as_deref(), Some("a"));
        s.apply(&inv);
        assert_eq!(s, s0);
        // hand_only drops everything a gesture may not touch
        let bad: ScenePatch = serde_json::from_str(r#"{"caption":"x","focus":"ghost","things":[{"id":"a","state":"done","label":"Z","open":true},{"id":"ghost","label":"G","kind":"note","open":true},{"id":"b","body":"x"}]}"#).unwrap();
        let h = bad.hand_only(&s0);
        assert_eq!(serde_json::to_string(&h).unwrap(), r#"{"things":[{"id":"a","open":true}]}"#);
        // mind wins field by field
        let mut local = s0.clone();
        local.apply(&p);
        let mut next: Scene = serde_json::from_str(r#"{"caption":"Done.","things":[{"id":"a","label":"A","kind":"note","open":false},{"id":"c","label":"C","kind":"note"}]}"#).unwrap();
        next.keep_hand(&local);
        assert_eq!(next.things[0].open, None, "the mind closed it");
        assert_eq!(next.things[0].at, Some(vec![0.2, 0.7]), "where the owner put it stays");
        assert_eq!(next.focus.as_deref(), Some("a"));
        let mut gone: Scene = serde_json::from_str(r#"{"things":[{"id":"c","label":"C","kind":"note"}]}"#).unwrap();
        gone.keep_hand(&local);
        assert_eq!(gone.focus, None, "no focus on a thing that left");
    }
}
