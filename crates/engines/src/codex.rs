//! `codex exec --json` (minimal: messages, commands, errors).
use crate::{classify, run_cli, Engine, Out, Run, Task};
use entity_proto::LineType;
use serde_json::{json, Value};
use tokio::process::Command;

pub struct Codex { pub model: Option<String> }

impl Engine for Codex {
    fn name(&self) -> String { self.model.as_ref().map_or("codex".into(), |m| format!("codex:{m}")) }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new("codex");
        cmd.arg("exec");
        if let Some(s) = &task.resume { cmd.args(["resume", s]); }
        cmd.args(["--json", "--skip-git-repo-check"]);
        if let Some(m) = &self.model { cmd.args(["-m", m]); }
        cmd.args(["--sandbox", if task.tools.is_empty() { "read-only" } else { "workspace-write" }, "-"]);
        let name = self.name();
        let n = name.clone();
        run_cli(name, cmd, Some(task.flat_prompt()), task, move |l| parse(&n, l))
    }
}

fn parse(engine: &str, line: &str) -> Vec<Out> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let item = &v["item"];
    match (v["type"].as_str().unwrap_or_default(), item["type"].as_str().unwrap_or_default()) {
        ("thread.started", _) => v["thread_id"].as_str().map(|s| vec![Out::Session(s.into())]).unwrap_or_default(),
        ("item.completed", "agent_message") => vec![Out::Line(LineType::Text, item["text"].clone())],
        ("item.completed", "command_execution") => vec![Out::Line(LineType::ToolCall, json!({"name": "shell", "input": item["command"]}))],
        ("turn.failed", _) | ("error", _) => {
            let msg = v["error"]["message"].as_str().or(v["message"].as_str()).unwrap_or("codex error");
            vec![Out::Err(classify(engine, msg.into()))]
        }
        _ => vec![],
    }
}
