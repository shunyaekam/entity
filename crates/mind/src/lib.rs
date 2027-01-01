//! The mind: a neuron loop. Wait for an event, filter noise, build context (stable parts first),
//! make ONE engine call, run the actions it returns, sleep.
use entity_engines::{finish, Engine, EngineError, Part, Task};
use entity_kernel::{Agent, AgentState, Kernel, Transcript};
use entity_proto::{Event, LineType, Scene, ScenePatch, ThingState, TranscriptLine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

pub mod ams;
pub mod body;
pub mod bridge;
pub mod dream;
pub mod forage;
pub mod hand;
pub mod jobs;
pub mod map;
pub mod media;
pub mod memory;
pub mod sessions;
pub mod supervise;
pub mod vault;
pub mod wake;

pub const RULES: &str = include_str!("rules.md");
pub const WORKER_RULES: &str = include_str!("worker.md");
pub const WORKER_TOOLS: &[&str] = &["Read", "Write", "Edit", "Bash", "Glob", "Grep", "WebFetch", "WebSearch"];

/// What the model can ask for, one JSON object per line.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Say(String),
    Scene(Scene),
    /// Change some fields of things already on screen (e.g. a view's body), without resending the scene.
    Patch(ScenePatch),
    /// `node`: the id of the scene thing this work belongs to. It goes `working` while the agent
    /// (and the agents it spawns) run, then `done` (or `needs` if it failed), with no model call.
    Spawn { brief: String, #[serde(default)] model: Option<String>, #[serde(default)] node: Option<String> },
    /// Immediately abort a running worker (`"all"` or `null` cancels all active workers).
    Cancel(#[serde(default)] Option<String>),
    Write { path: String, content: String },
    Now(String),
    /// One `entity-hands` action, e.g. a reply (`message.out`). Outward ones wait for the owner (see hand.rs).
    Hand(Value),
    /// AMS Explore -> Independent Cross-Lab Judge run (escapes idea basins / groupthink).
    Ams {
        goal: String,
        #[serde(default)]
        node: Option<String>,
        #[serde(default = "default_explorers")]
        explorers: usize,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        judge_model: Option<String>,
    },
    /// Save or invalidate an L0 hot-cache fact with provenance (Bitter-Lesson memory).
    Remember {
        key: String,
        value: String,
        #[serde(default)]
        source: String,
        #[serde(default)]
        ttl_hours: Option<i64>,
    },
    Forget {
        key: String,
        #[serde(default)]
        reason: String,
    },
    /// Save a standing delegation rule (graduated autonomy: what may auto-run vs wake owner).
    Delegate {
        #[serde(default)]
        id: Option<String>,
        rule: String,
        #[serde(default)]
        scope: String,
        #[serde(default = "default_auto")]
        auto: bool,
    },
    /// Execute a real job inside a real project folder on a target machine (e.g. `mac`) with live streaming
    /// and automatic `claude -> codex` limit handoff.
    Exec {
        #[serde(default = "default_mac")]
        machine: String,
        #[serde(default)]
        project_id: String,
        #[serde(default)]
        project_name: String,
        cwd: String,
        #[serde(default = "default_auto_engine")]
        engine: String,
        brief: String,
    },
}

fn default_explorers() -> usize { 3 }
fn default_auto() -> bool { true }
fn default_mac() -> String { "mac".into() }
fn default_auto_engine() -> String { "auto".into() }

/// Pull actions out of a reply, also returning errors for malformed JSON / `<invoke>` action lines
/// so callers can log them instead of dropping them silently.
/// Non-JSON prose lines are ignored; a plain-text reply with no action lines at all is said as-is.
pub fn parse_actions_checked(text: &str) -> (Vec<Action>, Vec<String>) {
    let mut acts = Vec::new();
    let mut dropped = Vec::new();
    for l in text.lines().map(str::trim) {
        if l.starts_with('{') {
            match serde_json::from_str::<Action>(l) {
                Ok(a) => acts.push(a),
                Err(e) => dropped.push(format!("dropped malformed action line: {e}: {}", clip(l, 200))),
            }
        } else if let Some(rest) = l.strip_prefix("<invoke name=\"") {
            let parsed = rest.split_once("\">").and_then(|(name, json)| {
                let v: Value = serde_json::from_str(json.trim().trim_end_matches("</invoke>").trim()).ok()?;
                serde_json::from_value::<Action>(json!({ name: v })).ok()
            });
            match parsed {
                Some(a) => acts.push(a),
                None => dropped.push(format!("dropped malformed invoke line: {}", clip(l, 200))),
            }
        }
    }
    if acts.is_empty() && dropped.is_empty() && !text.trim().is_empty() {
        acts.push(Action::Say(text.trim().into()));
    }
    (acts, dropped)
}

/// Pull actions out of a reply. Non-JSON lines are ignored; a reply with no actions at all is said as-is.
pub fn parse_actions(text: &str) -> Vec<Action> {
    parse_actions_checked(text).0
}

/// Cheap rules: which events are worth a model call.
pub fn wakes(ev: &Event) -> bool {
    if ev.source == "mind"
        || ev.kind == "agent.spawned"
        || ev.kind == "ams.started"
        || ev.kind == "face.hush"
        || ev.kind == "import.done"
        || ev.kind.ends_with(".tick")
        || ev.kind.ends_with(".set")
    {
        return false;
    }
    if ev.kind == "ambient.diff" {
        return ev.body["priority"].as_str() == Some("high") || ev.body["wake"] == true;
    }
    if let Some(w) = wake::hands_rule(ev) { return w; }
    if let Some(w) = wake::sessions_rule(ev) { return w; }
    // a connector's health matters to the owner only when they must act (log in) or it broke
    if ev.kind == "connector.health" { return matches!(ev.body["state"].as_str(), Some("auth_needed" | "broken" | "schema_drift")); }
    // a quiet gesture (drag, throw, pinch, undo…) is logged and shown, but is not worth a model call
    if ev.kind == "you.touched" && ev.body["quiet"] == true { return false; }
    !(ev.kind == "you.said" && ev.body["text"].as_str().is_none_or(|t| t.trim().is_empty()))
}

/// A relative path that stays inside its root.
fn inside(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| root.join(p))
}

fn clip(s: &str, n: usize) -> String {
    if s.len() <= n { return s.into(); }
    let mut end = n;
    while !s.is_char_boundary(end) { end -= 1; }
    format!("{}…", &s[..end])
}

/// True only when an event explicitly asks to clear/close/dismiss the current canvas.
fn wants_clear_canvas(ev: &Event) -> bool {
    if ev.kind == "you.chose" {
        return ev.body["id"].as_str().is_some_and(|id| matches!(id, "ignore" | "dismiss" | "clear" | "close"));
    }
    if ev.kind != "you.said" {
        return true;
    }
    let text = ev.body["text"].as_str().unwrap_or("").to_ascii_lowercase();
    ["clear", "close", "hide", "dismiss", "reset", "blank", "wipe", "start over", "start fresh", "remove all", "get rid of", "ignore"]
        .iter()
        .any(|kw| text.contains(kw))
}

/// Wait until the engine can think (e.g. `claude` is logged in): check, then sleep the next delay
/// in `backoff` (the last one repeats) and check again. The first failure is logged once as
/// `mind.failed`, so the shell shows why the entity is silent; nothing crashes or restarts.
pub async fn wait_ready(k: &Kernel, think: Arc<dyn Engine>, backoff: &[std::time::Duration]) {
    let mut said = false;
    for i in 0.. {
        let t = think.clone();
        let Err(why) = tokio::task::spawn_blocking(move || t.ready()).await.unwrap_or(Ok(())) else { break };
        let wait = backoff[i.min(backoff.len() - 1)];
        eprintln!("entity: mind waits: {why}; next check in {}s", wait.as_secs());
        if !said {
            said = true;
            let _ = k.emit(k.event("mind", "mind.failed", json!({"agent": "mind", "error": why, "waiting": true})));
        }
        tokio::time::sleep(wait).await;
    }
    if said { eprintln!("entity: mind ready"); }
}

pub type Picker = Arc<dyn Fn(&str) -> Arc<dyn Engine> + Send + Sync>;

pub struct Mind {
    pub k: Arc<Kernel>,
    /// The engine the mind thinks with.
    pub think: Arc<dyn Engine>,
    /// Engines for spawned agents, by model name.
    pub pick: Picker,
    pub worker_model: String,
    transcript: Mutex<Transcript>,
    /// What the canvas shows now.
    scene: Mutex<Scene>,
    /// Scene node id -> number of agents running for it.
    busy: Mutex<HashMap<String, usize>>,
    /// Active worker id -> (optional scene node id, abort handle) so `{"cancel":"all"}` stops them immediately.
    workers: Mutex<HashMap<String, (Option<String>, tokio::task::AbortHandle)>>,
    /// Consecutive worker failures per scene node (two-strike rule -> emit `ams.rescope`).
    strikes: Mutex<HashMap<String, u32>>,
}

/// "2 agents working · 1 thing needs you", or None when nothing is active.
pub fn auto_status(s: &Scene) -> Option<String> {
    let n = |st| s.things.iter().filter(|t| t.state == st).count();
    let (w, needs) = (n(ThingState::Working), n(ThingState::Needs));
    let mut parts = vec![];
    if w > 0 { parts.push(format!("{w} agent{} working", if w == 1 { "" } else { "s" })); }
    if needs > 0 { parts.push(format!("{needs} thing{} need{} you", if needs == 1 { "" } else { "s" }, if needs == 1 { "s" } else { "" })); }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl Mind {
    pub fn new(k: Arc<Kernel>, think: Arc<dyn Engine>, pick: Picker, worker_model: &str) -> anyhow::Result<Arc<Self>> {
        for (f, init) in [("you.md", "# You\n\nWho the user is, what they care about. Edit me.\n"), ("now.md", "Nothing is going on yet.\n")] {
            let p = k.data.join(f);
            if !p.exists() { std::fs::write(p, init)?; }
        }
        std::fs::create_dir_all(k.data.join("work"))?;
        k.register(Agent { id: "mind".into(), parent: None, model: think.name(), state: AgentState::Running });
        let transcript = Mutex::new(Transcript::open(&k.data, "mind")?);
        // Start from the last scene in the log; nodes left `working` by a dead process are idle again.
        let evs = k.events();
        let last = evs.iter().rposition(|e| e.kind == "scene.set");
        let mut scene: Scene = last.and_then(|i| serde_json::from_value(evs[i].body.clone()).ok()).unwrap_or_default();
        for e in &evs[last.map_or(0, |i| i + 1)..] {
            if e.kind == "scene.patch" { if let Ok(p) = serde_json::from_value::<ScenePatch>(e.body.clone()) { scene.apply(&p); } }
            if e.kind == "you.touched" { if let Ok(p) = serde_json::from_value::<ScenePatch>(e.body["patch"].clone()) { scene.apply(&p.hand_only(&scene)); } }
        }
        for t in &mut scene.things { if t.state == ThingState::Working { t.state = ThingState::Idle; } }
        if scene.status.is_some() { scene.status = auto_status(&scene); }
        Ok(Arc::new(Self {
            k,
            think,
            pick,
            worker_model: worker_model.into(),
            transcript,
            scene: Mutex::new(scene),
            busy: Mutex::default(),
            workers: Mutex::default(),
            strikes: Mutex::default(),
        }))
    }

    pub fn scene(&self) -> Scene { self.scene.lock().unwrap().clone() }

    /// A gesture's hand patch (already on the owner's screen) goes into the mind's scene too, so its
    /// context matches what is shown. No event is emitted: the `you.touched` event is the log.
    pub fn hand(&self, ev: &Event) {
        if ev.kind != "you.touched" { return; }
        let Ok(p) = serde_json::from_value::<ScenePatch>(ev.body["patch"].clone()) else { return };
        let mut s = self.scene.lock().unwrap();
        let h = p.hand_only(&s);
        s.apply(&h);
    }

    /// Show a scene. `working` is the truth: a thing is working exactly while an agent runs for it.
    /// With no status given, one is derived from the states, so it appears only while something is active.
    pub fn set_scene(&self, mut s: Scene) -> anyhow::Result<()> {
        {
            let busy = self.busy.lock().unwrap();
            for t in &mut s.things {
                let runs = busy.get(&t.id).is_some_and(|n| *n > 0);
                if runs { t.state = ThingState::Working; } else if t.state == ThingState::Working { t.state = ThingState::Idle; }
            }
        }
        if s.status.as_deref().is_none_or(|x| x.trim().is_empty()) { s.status = auto_status(&s); }
        // mind wins field by field: hand fields it leaves out stay as the owner left them
        s.keep_hand(&self.scene.lock().unwrap());
        let body = serde_json::to_value(&s)?;
        *self.scene.lock().unwrap() = s;
        self.k.emit(self.k.event("mind", "scene.set", body))
    }

    /// Patch what is on screen. `working` stays the truth, as in `set_scene`. The event carries only the
    /// patch, so a view's new body is logged once and the shell gets a small `{"patch":…}`.
    pub fn patch_scene(&self, mut p: ScenePatch) -> anyhow::Result<()> {
        let busy = self.busy.lock().unwrap().clone();
        for t in &mut p.things {
            if busy.get(&t.id).is_some_and(|n| *n > 0) { t.state = Some(ThingState::Working); }
            else if t.state == Some(ThingState::Working) { t.state = None; }
        }
        let mut s = self.scene.lock().unwrap();
        s.apply(&p);
        self.k.emit(self.k.event("mind", "scene.patch", serde_json::to_value(&p)?))
    }

    /// One more (+1) or one fewer (-1) agent on a scene node; redraws the scene when the node's state changes.
    pub(crate) fn mark(&self, node: &str, delta: i32, ok: bool) {
        let n = {
            let mut busy = self.busy.lock().unwrap();
            let n = busy.entry(node.into()).or_default();
            *n = if delta > 0 { *n + 1 } else { n.saturating_sub(1) };
            *n
        };
        // Read, change and emit under one lock, so two agents finishing at once both land.
        let mut s = self.scene.lock().unwrap();
        let Some(t) = s.things.iter_mut().find(|t| t.id == node) else { return };
        let st = if n > 0 { ThingState::Working } else if ok { ThingState::Done } else { ThingState::Needs };
        if t.state == st { return; }
        t.state = st;
        s.status = auto_status(&s);
        let _ = self.k.emit(self.k.event("mind", "scene.set", serde_json::to_value(&*s).unwrap_or_default()));
    }

    /// The loop. Events are handled one at a time; the bus buffers what arrives meanwhile.
    pub async fn run(self: Arc<Self>) { let rx = self.k.subscribe(); self.run_from(rx).await }

    /// The loop on a receiver taken earlier (events published since then are handled too).
    /// Drains queued waking events so stale rapid-fire taps or superseded fragments do not pile up.
    pub async fn run_from(self: Arc<Self>, mut rx: entity_kernel::Receiver<Event>) {
        let mut pending: Vec<Event> = Vec::new();
        loop {
            if pending.is_empty() {
                match rx.recv().await {
                    Ok(ev) if wakes(&ev) => pending.push(ev),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            // Non-blocking drain of any additional events that arrived while we were busy.
            loop {
                match rx.try_recv() {
                    Ok(ev) if wakes(&ev) => pending.push(ev),
                    Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                    Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                }
            }
            // Drop superseded `you.touched` events if a newer `you.touched` or `you.said` is already queued.
            let mut ev = pending.remove(0);
            if ev.kind == "you.touched" && pending.iter().any(|p| p.kind == "you.touched" || p.kind == "you.said") {
                continue;
            }
            // Coalesce consecutive queued `you.said` fragments into one combined utterance so rapid
            // mid-thought follow-ups ("visualization of how?" + "Yang Mills") are answered together
            // instead of firing stale back-to-back turns.
            if ev.kind == "you.said" {
                let mut parts: Vec<String> = Vec::new();
                if let Some(t) = ev.body["text"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    parts.push(t.to_string());
                }
                while let Some(pos) = pending.iter().position(|p| p.kind == "you.said") {
                    let next = pending.remove(pos);
                    if let Some(t) = next.body["text"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if parts.last().map(String::as_str) != Some(t) {
                            parts.push(t.to_string());
                        }
                    }
                    ev = next;
                }
                if parts.len() > 1 {
                    if let Some(obj) = ev.body.as_object_mut() {
                        obj.insert("text".into(), json!(parts.join(" ")));
                    }
                }
            }
            self.handle(&ev).await;
        }
    }

    fn read(&self, name: &str) -> String { std::fs::read_to_string(self.k.data.join(name)).unwrap_or_default() }

    /// [rules, you.md, taste.md] are stable (cacheable prefix); [now.md, sessions, recent, scene, memory, event, related files] change.
    pub fn context(&self, ev: &Event) -> Vec<Part> {
        let recent: Vec<String> = self.k.events().iter().rev()
            .filter(|e| {
                e.id != ev.id
                    && matches!(e.kind.as_str(), "you.said" | "you.chose" | "you.touched" | "mind.said" | "agent.done")
                    && !(e.kind == "you.touched" && e.body["quiet"] == true)
            })
            .take(24).collect::<Vec<_>>().into_iter().rev()
            .map(|e| format!("{} {}: {}", e.time.format("%H:%M"), e.kind, clip(&e.body.get("text").or(e.body.get("result")).unwrap_or(&e.body).to_string(), 800)))
            .collect();
        let mut parts = vec![
            Part::stable("rules", RULES),
            Part::stable("you", self.read("you.md")),
        ];
        let taste = self.read("taste.md");
        if !taste.trim().is_empty() {
            parts.push(Part::stable("taste", taste));
        }
        parts.push(Part::live("now", self.read("now.md")));
        if let Some(sess) = memory::sessions_snapshot(&self.k.data) {
            parts.push(Part::live("sessions", sess));
        }
        if let Some(ws) = bridge::workspace_snapshot_text(&self.k.data) {
            parts.push(Part::live("workspace", ws));
        }
        if let Some(l0) = forage::l0_prompt_block(&self.k.data) {
            parts.push(Part::live("l0_cache", l0));
        }
        if let Some(del) = ams::delegation_prompt_block(&self.k.data) {
            parts.push(Part::live("delegation", del));
        }
        if !recent.is_empty() { parts.push(Part::live("recent", recent.join("\n"))); }
        let scene = self.scene();
        if scene != Scene::default() { parts.push(Part::live("scene", serde_json::to_string(&scene).unwrap_or_default())); }
        if let Some(p) = hand::messages(&self.k, ev) { parts.push(p); }
        let query = ev.body["text"].as_str().or(ev.body["label"].as_str());
        if let Some(q) = query {
            if let Some(mem) = memory::recall(&self.k.data, q) {
                parts.push(Part::live("memory", mem));
            }
            if let Some(scent) = forage::event_scent_for(&self.k.data, q) {
                parts.push(Part::live("event_scent", scent));
            }
        }
        parts.push(Part::live("event", serde_json::to_string(ev).unwrap_or_default()));
        for path in self.related(&ev.body) {
            if let Ok(text) = std::fs::read_to_string(self.k.data.join(&path)) {
                parts.push(Part::live("file", format!("{path}\n{}", clip(&text, 4000))));
            }
        }
        parts
    }

    /// Files under the data dir that the event names.
    fn related(&self, v: &Value) -> Vec<String> {
        let mut out = vec![];
        let mut walk = vec![v];
        while let Some(v) = walk.pop() {
            match v {
                Value::String(s) if s.len() < 256 && inside(&self.k.data, s).is_some_and(|p| p.is_file()) => out.push(s.clone()),
                Value::Array(a) => walk.extend(a),
                Value::Object(o) => walk.extend(o.values()),
                _ => {}
            }
        }
        out.truncate(4);
        out
    }

    /// One wake: one engine call (plus optional parallel local draft via `ENTITY_DRAFT_MODEL`), then act.
    pub async fn handle(self: &Arc<Self>, ev: &Event) {
        let _ = self.k.emit(self.k.event("mind", "mind.thinking", json!({"for": ev.id, "kind": ev.kind})));
        let ctx = self.context(ev);

        // Optional local fast scene draft (`ENTITY_DRAFT_MODEL`, e.g. `local:qwen3-1.7b` on Mac MLX):
        // races in parallel on `you.said`; never emits outward choices; cancelled the instant the main mind finishes.
        let main_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let draft_handle = if ev.kind == "you.said" {
            std::env::var("ENTITY_DRAFT_MODEL").ok().filter(|s| !s.trim().is_empty()).map(|model| {
                let eng = (self.pick)(model.trim());
                let me = self.clone();
                let done_flag = main_done.clone();
                let draft_ctx = ctx.clone();
                let cwd = self.k.data.clone();
                tokio::spawn(async move {
                    let t = Task {
                        agent: "draft".into(),
                        brief: "Draft one fast visual Scene JSON line only (no spawn, no hand, no choices).".into(),
                        context: draft_ctx,
                        cwd: Some(cwd),
                        ..Default::default()
                    };
                    if let Ok((text, _)) = finish(eng.run(t), |_| {}).await {
                        if done_flag.load(std::sync::atomic::Ordering::SeqCst) { return; }
                        for a in parse_actions(&text) {
                            if let Action::Scene(mut s) = a {
                                s.choices.clear();
                                let _ = me.set_scene(s);
                                break;
                            }
                        }
                    }
                })
            })
        } else {
            None
        };

        let task = Task {
            agent: "mind".into(),
            brief: "Respond to the event with action lines.".into(),
            context: ctx,
            cwd: Some(self.k.data.clone()),
            ..Default::default()
        };
        let run = self.think.run(task);
        let result = finish(run, |l| { let _ = self.transcript.lock().unwrap().write(l); }).await;
        main_done.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = draft_handle { h.abort(); }
        let ok = result.is_ok();
        match result {
            Ok((text, _)) => {
                let (acts, dropped) = parse_actions_checked(&text);
                for err in dropped {
                    let _ = self.k.emit(self.k.event("mind", "mind.failed", json!({"agent": "mind", "error": err})));
                }
                for a in acts {
                    if let Action::Scene(s) = a {
                        if s.things.is_empty() && !self.scene().things.is_empty() && !wants_clear_canvas(ev) {
                            if let Some(cap) = s.caption.filter(|c| !c.trim().is_empty()) {
                                let _ = self.patch_scene(ScenePatch { caption: Some(cap), ..Default::default() });
                            }
                            continue;
                        }
                        self.act_on(Action::Scene(s), "mind", Some(ev));
                    } else {
                        self.act_on(a, "mind", Some(ev));
                    }
                }
            }
            Err(e) => self.failed("mind", &e),
        }
        let _ = self.k.emit(self.k.event("mind", "mind.done", json!({"for": ev.id, "ok": ok})));
    }

    fn failed(&self, who: &str, e: &EngineError) {
        let limited = matches!(e, EngineError::Limited { .. });
        let _ = self.k.emit(self.k.event("mind", "mind.failed", json!({"agent": who, "error": e.to_string(), "limited": limited})));
    }

    pub fn act(self: &Arc<Self>, a: Action, from: &str) {
        let k = &self.k;
        let r = match a {
            Action::Say(text) => k.emit(k.event("mind", "mind.said", json!({"text": text}))),
            Action::Scene(s) => self.set_scene(s),
            Action::Patch(p) => self.patch_scene(p),
            Action::Spawn { brief, model, node } => { self.spawn_on(&brief, model.as_deref(), from, node.as_deref()); Ok(()) }
            Action::Cancel(target) => { self.cancel_workers(target.as_deref()); Ok(()) }
            Action::Hand(h) => hand::run(self, h, None),
            Action::Ams { goal, node, explorers, mode, judge_model } => {
                ams::start_run(self.clone(), goal, node, explorers, mode, judge_model);
                Ok(())
            }
            Action::Remember { key, value, source, ttl_hours } => {
                forage::l0_set(&k.data, &key, &value, &source, ttl_hours).map(|_| ())
            }
            Action::Forget { key, reason } => {
                forage::l0_invalidate(&k.data, &key, &reason).map(|_| ())
            }
            Action::Delegate { id, rule, scope, auto } => {
                ams::upsert_delegation(&k.data, id.as_deref(), &rule, &scope, auto).map(|_| ())
            }
            Action::Exec { machine, project_id, project_name, cwd, engine, brief } => {
                jobs::create_job(&k.data, &machine, &project_id, &project_name, &cwd, &engine, &brief)
                    .and_then(|j| k.emit(k.event("mind", "job.queued", serde_json::to_value(&j).unwrap_or_default())))
            }
            Action::Now(text) => {
                let tmp = k.data.join("now.md.tmp");
                std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, k.data.join("now.md"))).map_err(Into::into)
            }
            Action::Write { path, content } => match inside(&k.data, &path) {
                Some(p) => p.parent().map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|_| std::fs::write(&p, content)).map_err(anyhow::Error::from)
                    .and_then(|_| k.emit(k.event("mind", "file.written", json!({"path": path})))),
                None => Err(anyhow::anyhow!("refused path outside data: {path}")),
            },
        };
        if let Err(e) = r { let _ = k.emit(k.event("mind", "mind.failed", json!({"agent": from, "error": e.to_string()}))); }
    }

    /// Start a child agent. Its transcript is its own file; its end becomes an `agent.done` event.
    pub fn spawn(self: &Arc<Self>, brief: &str, model: Option<&str>, parent: &str) -> String {
        self.spawn_on(brief, model, parent, None)
    }

    /// Abort one worker by id, or all active workers when `target` is None / `"all"` / `""`.
    pub fn cancel_workers(&self, target: Option<&str>) -> usize {
        let cancel_all = target.map(str::trim).is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("all"));
        let killed: Vec<(String, Option<String>, tokio::task::AbortHandle)> = {
            let mut w = self.workers.lock().unwrap();
            let ids: Vec<String> = if cancel_all {
                w.keys().cloned().collect()
            } else if let Some(id) = target.map(str::trim) {
                w.contains_key(id).then(|| vec![id.to_string()]).unwrap_or_default()
            } else {
                vec![]
            };
            ids.into_iter().filter_map(|id| w.remove(&id).map(|(n, h)| (id, n, h))).collect()
        };
        for (id, node, handle) in &killed {
            handle.abort();
            self.k.set_state(id, AgentState::Failed);
            if let Some(n) = node {
                self.mark(n, -1, true);
            }
        }
        killed.len()
    }

    /// Spawn for a scene node: the node shows `working` until this agent and its children finish.
    pub fn spawn_on(self: &Arc<Self>, brief: &str, model: Option<&str>, parent: &str, node: Option<&str>) -> String {
        let id = format!("a{}", ulid::Ulid::new().to_string()[18..].to_lowercase());
        let requested = model.map(str::trim).filter(|m| !m.is_empty());
        let engine = match requested {
            Some(m) if m != self.worker_model => {
                let candidate = (self.pick)(m);
                if candidate.ready().is_ok() {
                    candidate
                } else {
                    (self.pick)(&self.worker_model)
                }
            }
            _ => (self.pick)(&self.worker_model),
        };
        let k = self.k.clone();
        k.register(Agent { id: id.clone(), parent: Some(parent.into()), model: engine.name(), state: AgentState::Running });
        let _ = k.emit(k.event("mind", "agent.spawned", json!({"id": id, "parent": parent, "model": engine.name(), "brief": brief, "node": node})));
        if let Some(n) = node { self.mark(n, 1, true); }
        let me = self.clone();
        let (id2, brief, parent, node2) = (id.clone(), brief.to_string(), parent.to_string(), node.map(String::from));
        let jh = tokio::spawn(async move {
            let id = id2;
            let cwd = k.data.join("work");
            let mut tr = match Transcript::open(&k.data, &id) { Ok(t) => t, Err(e) => { me.failed(&id, &EngineError::Failed { engine: engine.name(), message: e.to_string() }); return; } };
            let line = |t, content| TranscriptLine { time: entity_proto::now(), agent: id.clone(), parent: Some(parent.clone()), model: engine.name(), r#type: t, content, fork_at: None };
            let _ = tr.write(&line(LineType::Spawn, json!({"brief": brief, "cwd": cwd})));
            let task = Task {
                agent: id.clone(), parent: Some(parent.clone()), brief: brief.clone(),
                context: vec![Part::stable("rules", WORKER_RULES)],
                tools: WORKER_TOOLS.iter().map(|s| s.to_string()).collect(),
                cwd: Some(cwd), resume: None, fork: false,
            };
            let result = finish(engine.run(task), |l| { let _ = tr.write(l); }).await;
            let body = match &result {
                Ok((text, session)) => {
                    for a in parse_actions(text) {
                        if let Action::Spawn { brief, model, node: n } = a { me.spawn_on(&brief, model.as_deref(), &id, n.as_deref().or(node2.as_deref())); }
                    }
                    json!({"id": id, "parent": parent, "ok": true, "result": clip(text, 4000), "session": session})
                }
                Err(e) => {
                    let _ = tr.write(&line(LineType::Done, json!({"error": e.to_string()})));
                    json!({"id": id, "parent": parent, "ok": false, "error": e.to_string(), "limited": matches!(e, EngineError::Limited { .. })})
                }
            };
            me.workers.lock().unwrap().remove(&id);
            k.set_state(&id, if result.is_ok() { AgentState::Done } else { AgentState::Failed });
            if let Some(n) = &node2 {
                me.mark(n, -1, result.is_ok());
                let strike_count = {
                    let mut st = me.strikes.lock().unwrap();
                    if result.is_ok() {
                        st.remove(n);
                        0
                    } else {
                        let c = st.entry(n.clone()).or_default();
                        *c += 1;
                        *c
                    }
                };
                if strike_count >= 2 {
                    let _ = k.emit(k.event(
                        "ams",
                        "ams.rescope",
                        json!({"node": n, "strikes": strike_count, "agent": id, "message": "Two consecutive failures: re-scope task before retrying."}),
                    ));
                }
            }
            let _ = k.emit(k.event(&format!("agent.{id}"), "agent.done", body));
        });
        self.workers.lock().unwrap().insert(id.clone(), (node.map(String::from), jh.abort_handle()));
        id
    }
}

#[cfg(test)]
mod tests;
