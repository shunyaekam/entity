//! Engines: one trait over the model CLIs. An engine takes a brief, a context and a tool list,
//! and returns a stream of transcript lines ending in one `done` line (or a typed error).
//!
//! The stream is a tokio channel, so the trait needs no async machinery and stays object-safe.
use entity_proto::{LineType, TranscriptLine};
use serde_json::{json, Value};
use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

mod claude;
mod cmd;
mod codex;
mod gemini;
mod openai;
pub use claude::ClaudeCli;
pub use cmd::Cmd;
pub use codex::Codex;
pub use gemini::{Agy, Gemini};
pub use openai::OpenAiCompat;

/// One piece of context. Stable parts (who you are, the rules) go first so the prefix is cacheable.
#[derive(Debug, Clone)]
pub struct Part { pub name: String, pub text: String, pub stable: bool }

impl Part {
    pub fn stable(name: &str, text: impl Into<String>) -> Self { Self { name: name.into(), text: text.into(), stable: true } }
    pub fn live(name: &str, text: impl Into<String>) -> Self { Self { name: name.into(), text: text.into(), stable: false } }
}

/// One engine run.
#[derive(Debug, Clone, Default)]
pub struct Task {
    pub agent: String,
    pub parent: Option<String>,
    pub brief: String,
    pub context: Vec<Part>,
    /// Tool names the run may use. Empty = pure thinking, no tools.
    pub tools: Vec<String>,
    /// Engine session to continue.
    pub resume: Option<String>,
    /// With `resume`: continue in a copy, leaving the original session's file as it was (Claude
    /// `--fork-session`; other engines ignore it).
    pub fork: bool,
    pub cwd: Option<PathBuf>,
}

impl Task {
    /// (stable prefix, live rest + brief). Engines without a system prompt just join the two.
    pub fn prompt(&self) -> (String, String) {
        let join = |stable: bool| {
            self.context.iter().filter(|p| p.stable == stable)
                .map(|p| format!("<{0}>\n{1}\n</{0}>", p.name, p.text.trim_end()))
                .collect::<Vec<_>>().join("\n\n")
        };
        let live = join(false);
        let user = if live.is_empty() { self.brief.clone() } else { format!("{live}\n\n{}", self.brief) };
        (join(true), user)
    }

    pub fn flat_prompt(&self) -> String {
        let (sys, user) = self.prompt();
        if sys.is_empty() { user } else { format!("{sys}\n\n{user}") }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineError {
    /// Rate or usage limit hit. Hand the work to another engine, or wait until `resets_at`.
    Limited { engine: String, message: String, resets_at: Option<entity_proto::Time> },
    /// The CLI is not installed or would not start.
    Missing { engine: String, message: String },
    Failed { engine: String, message: String },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Limited { engine, message, .. } => write!(f, "{engine} limited: {message}"),
            Self::Missing { engine, message } => write!(f, "{engine} missing: {message}"),
            Self::Failed { engine, message } => write!(f, "{engine} failed: {message}"),
        }
    }
}
impl std::error::Error for EngineError {}

pub type Step = Result<TranscriptLine, EngineError>;
pub type Run = mpsc::Receiver<Step>;

pub trait Engine: Send + Sync {
    /// Short name written into transcripts, e.g. "claude:haiku".
    fn name(&self) -> String;
    fn run(&self, task: Task) -> Run;
    /// Can this engine think now (installed, logged in)? `Err` says why not. Default: yes.
    fn ready(&self) -> Result<(), String> { Ok(()) }
}

/// Pick an engine by model name: "codex[:m]", "gemini[:m]", "agy[:m]" (Antigravity),
/// "local[:m]" / "ollama[:m]" / "openai[:m]" (OpenAI-compatible HTTP endpoints for local/uncensored models),
/// "claude", a claude model ("haiku", "sonnet", "opus"), or "cmd:<shell command>".
pub fn by_name(model: &str) -> Arc<dyn Engine> {
    let (head, tail) = model.split_once(':').map(|(h, t)| (h, Some(t.to_string()))).unwrap_or((model, None));
    match head {
        "cmd" => Arc::new(Cmd { command: tail.unwrap_or_default() }),
        "codex" => Arc::new(Codex { model: tail }),
        "gemini" => Arc::new(Gemini { model: tail }),
        "agy" | "antigravity" => Arc::new(Agy { model: tail }),
        "openai" | "local" | "ollama" => Arc::new(OpenAiCompat::from_spec(head, tail)),
        "claude" | "" => Arc::new(ClaudeCli { model: tail }),
        m => Arc::new(ClaudeCli { model: Some(m.to_string()) }),
    }
}

/// The first engine in a comma list ("claude,codex,agy") that can think now, so a node runs on
/// whichever CLI is logged in there (e.g. backdesk without `claude`). None ready: the first one,
/// whose `ready` error the caller reports while it waits.
pub fn first_ready(models: &str) -> Arc<dyn Engine> {
    let names: Vec<&str> = models.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    for n in &names {
        let e = by_name(n);
        if e.ready().is_ok() { return e; }
    }
    by_name(names.first().copied().unwrap_or("claude"))
}

/// Does this error text look like a rate or usage limit?
pub fn looks_limited(text: &str) -> bool {
    let t = text.to_lowercase();
    ["rate limit", "rate_limit", "usage limit", "limit reached", "hit your limit", "quota", "429", "too many requests", "resource_exhausted"]
        .iter().any(|p| t.contains(p))
}

/// Turn an error message into a typed error.
pub fn classify(engine: &str, message: String) -> EngineError {
    let engine = engine.to_string();
    if looks_limited(&message) { EngineError::Limited { engine, message, resets_at: None } } else { EngineError::Failed { engine, message } }
}

pub(crate) fn clip(v: &Value, n: usize) -> Value {
    let s = match v { Value::String(s) => s.clone(), other => other.to_string() };
    if s.len() <= n { return json!(s); }
    let mut end = n;
    while !s.is_char_boundary(end) { end -= 1; }
    json!(format!("{}…", &s[..end]))
}

/// What a line parser hands back for one line of CLI output.
pub(crate) enum Out { Line(LineType, Value), Err(EngineError), Session(String) }

pub(crate) fn line(task: &Task, model: &str, t: LineType, content: Value) -> TranscriptLine {
    TranscriptLine { time: entity_proto::now(), agent: task.agent.clone(), parent: task.parent.clone(), model: model.into(), r#type: t, content, fork_at: None }
}

/// Run a CLI, feed it `stdin`, turn each stdout line into steps with `parse`, and always finish with
/// exactly one `done` line or one error.
pub(crate) fn run_cli<F>(engine: String, mut cmd: Command, stdin: Option<String>, task: Task, mut parse: F) -> Run
where F: FnMut(&str) -> Vec<Out> + Send + 'static {
    let (tx, rx) = mpsc::channel(64);
    if let Some(dir) = &task.cwd { cmd.current_dir(dir); }
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let spawned = cmd.spawn();
    tokio::spawn(async move {
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => { let _ = tx.send(Err(EngineError::Missing { engine: engine.clone(), message: e.to_string() })).await; return; }
        };
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            tokio::spawn(async move { let _ = pipe.write_all(text.as_bytes()).await; });
        }
        let mut stderr = child.stderr.take().unwrap();
        let err_task = tokio::spawn(async move { let mut s = String::new(); let _ = stderr.read_to_string(&mut s).await; s });
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (mut texts, mut session, mut done) = (Vec::<String>::new(), None::<String>, false);
        while let Ok(Some(l)) = lines.next_line().await {
            for out in parse(&l) {
                match out {
                    Out::Session(s) => session = Some(s),
                    Out::Err(e) => { let _ = tx.send(Err(e)).await; let _ = child.kill().await; return; }
                    Out::Line(t, c) => {
                        if t == LineType::Text { if let Some(s) = c.as_str() { texts.push(s.to_string()); } }
                        done |= t == LineType::Done;
                        if tx.send(Ok(line(&task, &engine, t, c))).await.is_err() { return; }
                    }
                }
            }
        }
        let status = child.wait().await;
        let errtext = err_task.await.unwrap_or_default();
        if done { return; }
        let ok = status.map(|s| s.success()).unwrap_or(false);
        let step = if ok {
            Ok(line(&task, &engine, LineType::Done, json!({"text": texts.join("\n"), "session": session})))
        } else {
            let tail: String = errtext.trim().chars().rev().take(800).collect::<String>().chars().rev().collect();
            Err(classify(&engine, if tail.is_empty() { texts.join("\n") } else { tail }))
        };
        let _ = tx.send(step).await;
    });
    rx
}

/// A scripted engine for tests: answers each task with whatever the closure returns.
pub type Script = Arc<dyn Fn(&Task) -> Result<String, EngineError> + Send + Sync>;
pub struct Fake(pub Script);

impl Fake {
    pub fn new(f: impl Fn(&Task) -> Result<String, EngineError> + Send + Sync + 'static) -> Arc<Self> { Arc::new(Self(Arc::new(f))) }
}

impl Engine for Fake {
    fn name(&self) -> String { "fake".into() }
    fn run(&self, task: Task) -> Run {
        let (tx, rx) = mpsc::channel(4);
        let reply = (self.0)(&task);
        tokio::spawn(async move {
            match reply {
                Ok(text) => {
                    let _ = tx.send(Ok(line(&task, "fake", LineType::Text, json!(text)))).await;
                    let _ = tx.send(Ok(line(&task, "fake", LineType::Done, json!({"text": text})))).await;
                }
                Err(e) => { let _ = tx.send(Err(e)).await; }
            }
        });
        rx
    }
}

/// Drain a run: every line goes to `on_line`; returns the final text from the `done` line.
pub async fn finish(mut run: Run, mut on_line: impl FnMut(&TranscriptLine)) -> Result<(String, Option<String>), EngineError> {
    while let Some(step) = run.recv().await {
        let l = step?;
        on_line(&l);
        if l.r#type == LineType::Done {
            let text = l.content["text"].as_str().unwrap_or_default().to_string();
            let session = l.content["session"].as_str().map(String::from);
            return Ok((text, session));
        }
    }
    Err(EngineError::Failed { engine: "?".into(), message: "stream ended without done".into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_puts_stable_first() {
        let t = Task { brief: "go".into(), context: vec![Part::live("now", "n"), Part::stable("you", "y")], ..Default::default() };
        let (sys, user) = t.prompt();
        assert_eq!(sys, "<you>\ny\n</you>");
        assert!(user.starts_with("<now>") && user.ends_with("go"));
    }

    #[test]
    fn limits_detected() {
        assert!(looks_limited("Claude AI usage limit reached|1700000000"));
        assert!(looks_limited("API Error: 429 Too Many Requests"));
        assert!(!looks_limited("file not found"));
    }

    #[test]
    fn by_name_picks() {
        assert_eq!(by_name("haiku").name(), "claude:haiku");
        assert_eq!(by_name("claude").name(), "claude");
        assert_eq!(by_name("codex").name(), "codex");
        assert_eq!(by_name("gemini:flash").name(), "gemini:flash");
        assert_eq!(by_name("cmd:echo hi").name(), "cmd");
        assert_eq!(by_name("agy").name(), "agy");
        assert_eq!(first_ready("cmd:true, codex").name(), "cmd", "cmd is always ready");
        assert_eq!(first_ready("").name(), "claude");
    }

    #[tokio::test]
    async fn cmd_engine_reads_the_prompt_on_stdin() {
        let task = Task { agent: "a".into(), brief: "ping".into(), ..Default::default() };
        let (text, _) = finish(by_name("cmd:sed s/ping/pong/").run(task), |_| {}).await.unwrap();
        assert_eq!(text, "pong");
    }

    #[tokio::test]
    async fn run_cli_plain_text_ends_in_done() {
        let task = Task { agent: "a".into(), ..Default::default() };
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo one; echo two"]);
        let run = run_cli("sh".into(), cmd, None, task, |l| vec![Out::Line(LineType::Text, json!(l))]);
        let (text, _) = finish(run, |_| {}).await.unwrap();
        assert_eq!(text, "one\ntwo");
    }

    #[tokio::test]
    async fn run_cli_failure_is_typed() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 'usage limit reached' >&2; exit 1"]);
        let run = run_cli("sh".into(), cmd, None, Task::default(), |_| vec![]);
        assert!(matches!(finish(run, |_| {}).await, Err(EngineError::Limited { .. })));
        let run = run_cli("nope".into(), Command::new("/no/such/bin"), None, Task::default(), |_| vec![]);
        assert!(matches!(finish(run, |_| {}).await, Err(EngineError::Missing { .. })));
    }
}
