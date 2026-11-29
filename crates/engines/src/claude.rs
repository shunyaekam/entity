//! `claude -p --output-format stream-json --verbose`
use crate::{classify, run_cli, Engine, EngineError, Out, Run, Task};
use entity_proto::LineType;
use serde_json::{json, Value};
use tokio::process::Command;

pub struct ClaudeCli { pub model: Option<String> }

impl Engine for ClaudeCli {
    fn name(&self) -> String { self.model.as_ref().map_or("claude".into(), |m| format!("claude:{m}")) }

    fn run(&self, task: Task) -> Run {
        let (system, user) = task.prompt();
        let mut cmd = Command::new(std::env::var("ENTITY_CLAUDE").unwrap_or("claude".into()));
        cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--strict-mcp-config"]);
        if let Some(m) = &self.model { cmd.args(["--model", m]); }
        if let Some(s) = &task.resume { cmd.args(["--resume", s]); }
        if task.tools.is_empty() {
            // Pure thinking: replace the coding-agent system prompt with ours, no tools.
            cmd.args(["--tools", ""]);
            if !system.is_empty() { cmd.args(["--system-prompt", &system]); }
        } else {
            let tools = task.tools.join(",");
            cmd.args(["--tools", &tools, "--allowedTools", &tools, "--permission-mode", "acceptEdits"]);
            if !system.is_empty() { cmd.args(["--append-system-prompt", &system]); }
        }
        let name = self.name();
        let parse_name = name.clone();
        run_cli(name, cmd, Some(user), task, move |l| parse(&parse_name, l))
    }

    fn ready(&self) -> Result<(), String> { logged_in(&std::env::var("ENTITY_CLAUDE").unwrap_or("claude".into())) }
}

/// `claude auth status` exits 0 only when logged in (subscription or token).
pub fn logged_in(bin: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    match Command::new(bin).args(["auth", "status"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err(format!("{bin} is not logged in (run: {bin} auth login)")),
        Err(e) => Err(format!("{bin} not found: {e}")),
    }
}

fn clip(v: &Value, n: usize) -> Value {
    let s = match v { Value::String(s) => s.clone(), other => other.to_string() };
    if s.len() <= n { return json!(s); }
    let mut end = n;
    while !s.is_char_boundary(end) { end -= 1; }
    json!(format!("{}…", &s[..end]))
}

/// One stream-json line into zero or more steps.
pub(crate) fn parse(engine: &str, line: &str) -> Vec<Out> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let content = || v["message"]["content"].as_array().cloned().unwrap_or_default();
    match v["type"].as_str().unwrap_or_default() {
        "system" => v["session_id"].as_str().map(|s| vec![Out::Session(s.into())]).unwrap_or_default(),
        "rate_limit_event" if v["rate_limit_info"]["status"] == "rejected" => {
            let info = &v["rate_limit_info"];
            let resets_at = info["resetsAt"].as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0));
            let kind = info["rateLimitType"].as_str().unwrap_or("rate");
            vec![Out::Err(EngineError::Limited { engine: engine.into(), message: format!("{kind} limit"), resets_at })]
        }
        "assistant" => content().iter().filter_map(|c| match c["type"].as_str()? {
            "text" => Some(Out::Line(LineType::Text, c["text"].clone())),
            "tool_use" => Some(Out::Line(LineType::ToolCall, json!({"id": c["id"], "name": c["name"], "input": c["input"]}))),
            _ => None,
        }).collect(),
        "user" => content().iter().filter(|c| c["type"] == "tool_result")
            .map(|c| Out::Line(LineType::ToolResult, json!({"id": c["tool_use_id"], "content": clip(&c["content"], 2000)})))
            .collect(),
        "result" => {
            let text = v["result"].as_str().unwrap_or_default();
            if v["is_error"] == true || v["subtype"] != "success" {
                let msg = if text.is_empty() { format!("{} {}", v["subtype"], v["api_error_status"]) } else { text.to_string() };
                let err = if v["api_error_status"] == 429 { classify(engine, format!("429 {msg}")) } else { classify(engine, msg) };
                return vec![Out::Err(err)];
            }
            vec![Out::Line(LineType::Done, json!({"text": text, "session": v["session_id"], "cost": v["total_cost_usd"], "turns": v["num_turns"]}))]
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lines: &[&str]) -> Vec<String> {
        lines.iter().flat_map(|l| parse("claude", l)).map(|o| match o {
            Out::Line(t, c) => format!("{t:?}:{c}"),
            Out::Session(s) => format!("session:{s}"),
            Out::Err(e) => format!("err:{e}"),
        }).collect()
    }

    #[test]
    fn logged_in_is_the_exit_code() {
        assert!(logged_in("true").is_ok());
        assert!(logged_in("false").unwrap_err().contains("not logged in"));
        assert!(logged_in("/no/such/claude").unwrap_err().contains("not found"));
    }

    #[test]
    fn parses_stream() {
        let got = kinds(&[
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}}"#,
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"a"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"hi","session_id":"s1","total_cost_usd":0.1,"num_turns":1}"#,
            "not json",
        ]);
        assert_eq!(got[0], "session:s1");
        assert_eq!(got[1], r#"Text:"hi""#);
        assert!(got[2].starts_with("ToolCall:"));
        assert!(got[3].starts_with("ToolResult:"));
        assert!(got[4].starts_with("Done:") && got[4].contains(r#""session":"s1""#));
        assert_eq!(got.len(), 5);
    }

    #[test]
    fn detects_limits() {
        let r = parse("claude", r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1795845000,"rateLimitType":"five_hour"}}"#);
        assert!(matches!(&r[0], Out::Err(EngineError::Limited { resets_at: Some(_), .. })));
        let r = parse("claude", r#"{"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached|1795845000"}"#);
        assert!(matches!(&r[0], Out::Err(EngineError::Limited { .. })));
        let r = parse("claude", r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":""}"#);
        assert!(matches!(&r[0], Out::Err(EngineError::Failed { .. })));
    }
}
