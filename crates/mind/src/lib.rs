//! The mind: a neuron loop. Wait for an event, filter noise, build context (stable parts first),
//! make ONE engine call, run the actions it returns, sleep.
use entity_engines::{finish, Engine, EngineError, Part, Task};
use entity_kernel::{Agent, AgentState, Kernel, Transcript};
use entity_proto::{Event, LineType, Scene, TranscriptLine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const RULES: &str = include_str!("rules.md");
pub const WORKER_RULES: &str = include_str!("worker.md");
pub const WORKER_TOOLS: &[&str] = &["Read", "Write", "Edit", "Bash", "Glob", "Grep", "WebFetch", "WebSearch"];

/// What the model can ask for, one JSON object per line.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Say(String),
    Scene(Scene),
    Spawn { brief: String, #[serde(default)] model: Option<String> },
    Write { path: String, content: String },
    Now(String),
}

/// Pull actions out of a reply. Non-JSON lines are ignored; a reply with no actions at all is said as-is.
pub fn parse_actions(text: &str) -> Vec<Action> {
    let acts: Vec<Action> = text.lines().map(str::trim).filter(|l| l.starts_with('{'))
        .filter_map(|l| serde_json::from_str(l).ok()).collect();
    if acts.is_empty() && !text.trim().is_empty() { vec![Action::Say(text.trim().into())] } else { acts }
}

/// Cheap rules: which events are worth a model call.
pub fn wakes(ev: &Event) -> bool {
    if ev.source == "mind" || ev.kind == "agent.spawned" || ev.kind.ends_with(".tick") { return false; }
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

pub type Picker = Arc<dyn Fn(&str) -> Arc<dyn Engine> + Send + Sync>;

pub struct Mind {
    pub k: Arc<Kernel>,
    /// The engine the mind thinks with.
    pub think: Arc<dyn Engine>,
    /// Engines for spawned agents, by model name.
    pub pick: Picker,
    pub worker_model: String,
    transcript: Mutex<Transcript>,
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
        Ok(Arc::new(Self { k, think, pick, worker_model: worker_model.into(), transcript }))
    }

    /// The loop. Events are handled one at a time; the bus buffers what arrives meanwhile.
    pub async fn run(self: Arc<Self>) {
        let mut rx = self.k.subscribe();
        loop {
            match rx.recv().await {
                Ok(ev) if wakes(&ev) => self.handle(&ev).await,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    }

    fn read(&self, name: &str) -> String { std::fs::read_to_string(self.k.data.join(name)).unwrap_or_default() }

    /// [rules, you.md] are stable (cacheable prefix); [now.md, recent, event, related files] change.
    pub fn context(&self, ev: &Event) -> Vec<Part> {
        let recent: Vec<String> = self.k.events().iter().rev()
            .filter(|e| e.id != ev.id && matches!(e.kind.as_str(), "you.said" | "mind.said" | "agent.done"))
            .take(10).collect::<Vec<_>>().into_iter().rev()
            .map(|e| format!("{} {}: {}", e.time.format("%H:%M"), e.kind, clip(&e.body.get("text").or(e.body.get("result")).unwrap_or(&e.body).to_string(), 300)))
            .collect();
        let mut parts = vec![
            Part::stable("rules", RULES),
            Part::stable("you", self.read("you.md")),
            Part::live("now", self.read("now.md")),
        ];
        if !recent.is_empty() { parts.push(Part::live("recent", recent.join("\n"))); }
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

    /// One wake: one engine call, then act.
    pub async fn handle(self: &Arc<Self>, ev: &Event) {
        let task = Task {
            agent: "mind".into(),
            brief: "Respond to the event with action lines.".into(),
            context: self.context(ev),
            cwd: Some(self.k.data.clone()),
            ..Default::default()
        };
        let run = self.think.run(task);
        let result = finish(run, |l| { let _ = self.transcript.lock().unwrap().write(l); }).await;
        match result {
            Ok((text, _)) => for a in parse_actions(&text) { self.act(a, "mind"); },
            Err(e) => self.failed("mind", &e),
        }
    }

    fn failed(&self, who: &str, e: &EngineError) {
        let limited = matches!(e, EngineError::Limited { .. });
        let _ = self.k.emit(self.k.event("mind", "mind.failed", json!({"agent": who, "error": e.to_string(), "limited": limited})));
    }

    pub fn act(self: &Arc<Self>, a: Action, from: &str) {
        let k = &self.k;
        let r = match a {
            Action::Say(text) => k.emit(k.event("mind", "mind.said", json!({"text": text}))),
            Action::Scene(s) => k.emit(k.event("mind", "scene.set", serde_json::to_value(s).unwrap_or_default())),
            Action::Spawn { brief, model } => { self.spawn(&brief, model.as_deref(), from); Ok(()) }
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
        let id = format!("a{}", ulid::Ulid::new().to_string()[18..].to_lowercase());
        let model = model.unwrap_or(&self.worker_model).to_string();
        let engine = (self.pick)(&model);
        let k = self.k.clone();
        k.register(Agent { id: id.clone(), parent: Some(parent.into()), model: engine.name(), state: AgentState::Running });
        let _ = k.emit(k.event("mind", "agent.spawned", json!({"id": id, "parent": parent, "model": engine.name(), "brief": brief})));
        let me = self.clone();
        let (id2, brief, parent) = (id.clone(), brief.to_string(), parent.to_string());
        tokio::spawn(async move {
            let id = id2;
            let cwd = k.data.join("work");
            let mut tr = match Transcript::open(&k.data, &id) { Ok(t) => t, Err(e) => { me.failed(&id, &EngineError::Failed { engine: engine.name(), message: e.to_string() }); return; } };
            let line = |t, content| TranscriptLine { time: entity_proto::now(), agent: id.clone(), parent: Some(parent.clone()), model: engine.name(), r#type: t, content, fork_at: None };
            let _ = tr.write(&line(LineType::Spawn, json!({"brief": brief, "cwd": cwd})));
            let task = Task {
                agent: id.clone(), parent: Some(parent.clone()), brief: brief.clone(),
                context: vec![Part::stable("rules", WORKER_RULES)],
                tools: WORKER_TOOLS.iter().map(|s| s.to_string()).collect(),
                cwd: Some(cwd), resume: None,
            };
            let result = finish(engine.run(task), |l| { let _ = tr.write(l); }).await;
            let body = match &result {
                Ok((text, session)) => {
                    for a in parse_actions(text) { if let Action::Spawn { brief, model } = a { me.spawn(&brief, model.as_deref(), &id); } }
                    json!({"id": id, "parent": parent, "ok": true, "result": clip(text, 4000), "session": session})
                }
                Err(e) => {
                    let _ = tr.write(&line(LineType::Done, json!({"error": e.to_string()})));
                    json!({"id": id, "parent": parent, "ok": false, "error": e.to_string(), "limited": matches!(e, EngineError::Limited { .. })})
                }
            };
            k.set_state(&id, if result.is_ok() { AgentState::Done } else { AgentState::Failed });
            let _ = k.emit(k.event(&format!("agent.{id}"), "agent.done", body));
        });
        id
    }
}

#[cfg(test)]
mod tests;
