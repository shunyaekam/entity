//! `codex exec --json` (live since 2026-11-29).
//!
//! Events: `thread.started{thread_id}`, `turn.started`, `item.started|updated|completed{item}` with
//! item types agent_message, reasoning, command_execution, file_change, mcp_tool_call, web_search,
//! plan_update (todo_list), `turn.completed{usage}`, `turn.failed{error}`, `error{message}`.
//! A session continues with `codex exec … resume <thread_id> -` (the prompt on stdin).
use crate::{classify, clip, run_cli, Engine, Out, Run, Task};
use entity_proto::LineType;
use serde_json::{json, Value};
use std::process::{Command as StdCommand, Stdio};
use tokio::process::Command;

pub struct Codex { pub model: Option<String> }

pub fn bin() -> String { std::env::var("ENTITY_CODEX").unwrap_or_else(|_| "codex".into()) }

impl Engine for Codex {
    fn name(&self) -> String { self.model.as_ref().map_or("codex".into(), |m| format!("codex:{m}")) }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new(bin());
        cmd.args(args(self.model.as_deref(), &task));
        let name = self.name();
        let mut p = Parser { engine: name.clone(), ..Default::default() };
        run_cli(name, cmd, Some(task.flat_prompt()), task, move |l| p.line(l))
    }

    /// `codex login status` exits 0 only when logged in.
    fn ready(&self) -> Result<(), String> {
        let b = bin();
        match StdCommand::new(&b).args(["login", "status"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status() {
            Ok(s) if s.success() => Ok(()),
            Ok(_) => Err(format!("{b} is not logged in (run: {b} login)")),
            Err(e) => Err(format!("{b} not found: {e}")),
        }
    }
}

/// Reasoning effort override for Codex runs.
/// Pure-thinking mind turns default to `"low"` (`ENTITY_MIND_EFFORT`); tool-using workers also
/// default to `"low"` (`ENTITY_WORKER_EFFORT`) for fast responsiveness. Set `"default"`/`"off"` to omit.
fn effort_for(is_mind: bool) -> Option<String> {
    let key = if is_mind { "ENTITY_MIND_EFFORT" } else { "ENTITY_WORKER_EFFORT" };
    match std::env::var(key) {
        Ok(v) => {
            let t = v.trim();
            if t.is_empty() || matches!(t.to_ascii_lowercase().as_str(), "default" | "off" | "none") {
                None
            } else {
                Some(t.to_string())
            }
        }
        Err(_) => Some("low".into()),
    }
}

/// The argument list: exec options first, then `resume <id>` if continuing, then `-` (prompt on stdin).
pub(crate) fn args(model: Option<&str>, task: &Task) -> Vec<String> {
    let mut a: Vec<String> = ["exec", "--json", "--skip-git-repo-check"].map(String::from).into();
    if task.resume.is_none() {
        // `resume` takes no --sandbox; a resumed thread keeps its own sandbox setting.
        a.extend(["--sandbox".into(), if task.tools.is_empty() { "read-only" } else { "workspace-write" }.into()]);
    }
    if let Some(effort) = effort_for(task.tools.is_empty()) {
        a.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
    }
    if let Some(m) = model { a.extend(["-m".into(), m.into()]); }
    if let Some(s) = &task.resume { a.extend(["resume".into(), s.clone()]); }
    a.push("-".into());
    a
}

#[derive(Default)]
pub(crate) struct Parser { engine: String, thread: Option<String>, last_text: String }

impl Parser {
    pub(crate) fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
        let item = &v["item"];
        match (v["type"].as_str().unwrap_or_default(), item["type"].as_str().unwrap_or_default()) {
            ("thread.started", _) => {
                self.thread = v["thread_id"].as_str().map(String::from);
                self.thread.clone().map(|s| vec![Out::Session(s)]).unwrap_or_default()
            }
            ("item.completed", "agent_message") => {
                self.last_text = item["text"].as_str().unwrap_or_default().to_string();
                vec![Out::Line(LineType::Text, item["text"].clone())]
            }
            ("item.completed", "command_execution") => vec![
                Out::Line(LineType::ToolCall, json!({"id": item["id"], "name": "shell", "input": item["command"]})),
                Out::Line(LineType::ToolResult, json!({"id": item["id"], "content": clip(&item["aggregated_output"], 2000), "exit": item["exit_code"]})),
            ],
            ("item.completed", "file_change") => vec![Out::Line(LineType::ToolCall, json!({"id": item["id"], "name": "apply_patch", "input": item["changes"]}))],
            ("item.completed", "mcp_tool_call") => vec![Out::Line(LineType::ToolCall, json!({"id": item["id"], "name": format!("{}.{}", item["server"].as_str().unwrap_or("mcp"), item["tool"].as_str().unwrap_or("?")), "input": item["arguments"]}))],
            ("item.completed", "web_search") => vec![Out::Line(LineType::ToolCall, json!({"id": item["id"], "name": "web_search", "input": item["query"]}))],
            ("turn.completed", _) => vec![Out::Line(LineType::Done, json!({"text": self.last_text, "session": self.thread, "usage": v["usage"]}))],
            ("turn.failed", _) | ("error", _) => {
                let msg = v["error"]["message"].as_str().or(v["message"].as_str()).unwrap_or("codex error");
                // Codex reports reconnect attempts as `error` too; only a final failure ends the run.
                if v["type"] == "error" && msg.to_lowercase().contains("reconnecting") { return vec![]; }
                vec![Out::Err(classify(&self.engine, msg.into()))]
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EngineError;

    fn run(lines: &[&str]) -> Vec<String> {
        let mut p = Parser { engine: "codex".into(), ..Default::default() };
        lines.iter().flat_map(|l| p.line(l)).map(|o| match o {
            Out::Line(t, c) => format!("{t:?}:{c}"),
            Out::Session(s) => format!("session:{s}"),
            Out::Err(e) => format!("err:{e}"),
        }).collect()
    }

    #[test]
    fn args_new_and_resumed() {
        let t = Task { tools: vec!["Bash".into()], ..Default::default() };
        assert_eq!(
            args(None, &t).join(" "),
            "exec --json --skip-git-repo-check --sandbox workspace-write -c model_reasoning_effort=\"low\" -"
        );
        let mind = Task::default();
        assert_eq!(
            args(None, &mind).join(" "),
            "exec --json --skip-git-repo-check --sandbox read-only -c model_reasoning_effort=\"low\" -"
        );
        let t = Task { resume: Some("th1".into()), tools: vec!["Bash".into()], ..Default::default() };
        assert_eq!(
            args(Some("gpt-5"), &t).join(" "),
            "exec --json --skip-git-repo-check -c model_reasoning_effort=\"low\" -m gpt-5 resume th1 -"
        );
    }

    #[test]
    fn parses_exec_json() {
        let got = run(&[
            r#"{"type":"thread.started","thread_id":"th1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"thinking"}}"#,
            r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"ls","aggregated_output":"a\n","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"i2","type":"file_change","changes":[{"path":"a.txt","kind":"add"}],"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"i3","type":"agent_message","text":"done"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":0,"output_tokens":3}}"#,
        ]);
        assert_eq!(got[0], "session:th1");
        assert!(got[1].starts_with("ToolCall:") && got[2].starts_with("ToolResult:") && got[3].contains("apply_patch"));
        assert_eq!(got[4], r#"Text:"done""#);
        assert!(got[5].starts_with("Done:") && got[5].contains(r#""session":"th1""#) && got[5].contains("output_tokens"));
    }

    #[test]
    fn limits_and_reconnects() {
        assert!(run(&[r#"{"type":"error","message":"Reconnecting... 1/5"}"#]).is_empty());
        let mut p = Parser { engine: "codex".into(), ..Default::default() };
        let out = p.line(r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Try again in 3 hours."}}"#);
        assert!(matches!(&out[0], Out::Err(EngineError::Limited { .. })));
    }
}
