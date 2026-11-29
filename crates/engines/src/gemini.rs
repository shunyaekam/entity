//! Google's two agent CLIs.
//!
//! - `gemini` (Gemini CLI): `gemini -p <prompt> -o stream-json [--yolo] [--resume <id>]`. Events:
//!   `init{session_id,model}`, `message{role,content,delta}`, `tool_use{tool_name,tool_id,parameters}`,
//!   `tool_result{tool_id,status,output}`, `error`, `result{status,stats}`. Old builds (< 0.2) have
//!   no `-o`; set ENTITY_GEMINI_PLAIN=1 to read plain text instead.
//! - `agy` (Antigravity CLI): `agy -p <prompt> --output-format stream-json [--dangerously-skip-permissions]
//!   [--conversation <id>]`. Events (verified 2026-11-29): `{"event":"init","conversation_id"}`,
//!   `{"event":"step_update","step_update":{step_index,state,step_type,text_delta,usage}}`,
//!   `{"event":"result","result":{conversation_id,status,response,usage}}`.
use crate::{classify, clip, run_cli, Engine, Out, Run, Task};
use entity_proto::LineType;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::process::Command;

pub struct Gemini { pub model: Option<String> }

impl Engine for Gemini {
    fn name(&self) -> String { self.model.as_ref().map_or("gemini".into(), |m| format!("gemini:{m}")) }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new(std::env::var("ENTITY_GEMINI").unwrap_or_else(|_| "gemini".into()));
        if let Some(m) = &self.model { cmd.args(["-m", m]); }
        if !task.tools.is_empty() { cmd.arg("--yolo"); }
        if let Some(s) = &task.resume { cmd.args(["--resume", s]); }
        cmd.args(["-p", &task.flat_prompt()]);
        if std::env::var("ENTITY_GEMINI_PLAIN").is_ok() {
            return run_cli(self.name(), cmd, None, task, |l| vec![Out::Line(LineType::Text, json!(l))]);
        }
        cmd.args(["-o", "stream-json"]);
        let name = self.name();
        let mut p = GeminiParser { engine: name.clone(), ..Default::default() };
        run_cli(name, cmd, None, task, move |l| p.line(l))
    }

    /// Logged in = OAuth creds or an API key exist (the CLI has no status command).
    fn ready(&self) -> Result<(), String> {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        let key = ["GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_GENAI_USE_VERTEXAI"].iter().any(|k| std::env::var(k).is_ok());
        if key || home.join(".gemini/oauth_creds.json").is_file() { Ok(()) } else { Err("gemini is not logged in (run: gemini, then sign in)".into()) }
    }
}

#[derive(Default)]
pub(crate) struct GeminiParser { engine: String, session: Option<String>, text: String, last: String }

impl GeminiParser {
    pub(crate) fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
        match v["type"].as_str().unwrap_or_default() {
            "init" => { self.session = v["session_id"].as_str().map(String::from); self.session.clone().map(|s| vec![Out::Session(s)]).unwrap_or_default() }
            "message" if v["role"] == "assistant" => {
                let c = v["content"].as_str().unwrap_or_default();
                if v["delta"] == true { self.text.push_str(c); vec![] } else { self.last = c.into(); vec![Out::Line(LineType::Text, json!(c))] }
            }
            "tool_use" => { let f = self.flush(); f.into_iter().chain([Out::Line(LineType::ToolCall, json!({"id": v["tool_id"], "name": v["tool_name"], "input": v["parameters"]}))]).collect() }
            "tool_result" => vec![Out::Line(LineType::ToolResult, json!({"id": v["tool_id"], "content": clip(&v["output"], 2000), "status": v["status"]}))],
            "error" if v["severity"] != "warning" => vec![Out::Err(classify(&self.engine, v["message"].as_str().unwrap_or("gemini error").into()))],
            "result" => {
                if v["status"] != "success" {
                    let msg = v["error"]["message"].as_str().unwrap_or("gemini failed").to_string();
                    return vec![Out::Err(classify(&self.engine, msg))];
                }
                let mut out = self.flush();
                out.push(Out::Line(LineType::Done, json!({"text": self.last, "session": self.session, "usage": v["stats"]})));
                out
            }
            _ => vec![],
        }
    }

    /// Streamed text becomes one Text step at the next tool call or the end.
    fn flush(&mut self) -> Vec<Out> {
        if self.text.is_empty() { return vec![]; }
        self.last = std::mem::take(&mut self.text);
        vec![Out::Line(LineType::Text, json!(self.last))]
    }
}

pub struct Agy { pub model: Option<String> }

/// `$ENTITY_AGY`, else `~/.gemini/bin/agy` (where the installer puts it), else `agy` on PATH.
pub fn agy_bin() -> String {
    if let Ok(b) = std::env::var("ENTITY_AGY") { return b; }
    let p = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".gemini/bin/agy");
    if p.is_file() { p.display().to_string() } else { "agy".into() }
}

impl Engine for Agy {
    fn name(&self) -> String { self.model.as_ref().map_or("agy".into(), |m| format!("agy:{m}")) }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new(agy_bin());
        cmd.args(["-p", &task.flat_prompt(), "--output-format", "stream-json"]);
        if let Some(m) = &self.model { cmd.args(["--model", m]); }
        if let Some(s) = &task.resume { cmd.args(["--conversation", s]); }
        if task.tools.is_empty() { cmd.args(["--mode", "plan"]); } else { cmd.arg("--dangerously-skip-permissions"); }
        let name = self.name();
        let mut p = AgyParser { engine: name.clone(), ..Default::default() };
        run_cli(name, cmd, None, task, move |l| p.line(l))
    }

    fn ready(&self) -> Result<(), String> {
        let b = agy_bin();
        match std::process::Command::new(&b).arg("--help").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status() {
            Ok(_) => Ok(()),
            Err(e) => Err(format!("{b} not found: {e}")),
        }
    }
}

#[derive(Default)]
pub(crate) struct AgyParser { engine: String, texts: BTreeMap<u64, String> }

impl AgyParser {
    pub(crate) fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
        match v["event"].as_str().unwrap_or_default() {
            "init" => v["conversation_id"].as_str().map(|s| vec![Out::Session(s.into())]).unwrap_or_default(),
            "step_update" => {
                let u = &v["step_update"];
                let i = u["step_index"].as_u64().unwrap_or(0);
                let kind = u["step_type"].as_str().unwrap_or_default();
                if let Some(d) = u["text_delta"].as_str() { self.texts.entry(i).or_default().push_str(d); }
                if u["state"] != "DONE" { return vec![]; }
                match kind {
                    "user_input" => vec![],
                    "agent_response" => self.texts.remove(&i).map(|t| vec![Out::Line(LineType::Text, json!(t.trim_end()))]).unwrap_or_default(),
                    other => {
                        let mut input = u.clone();
                        if let Some(o) = input.as_object_mut() { for k in ["conversation_id", "step_index", "state", "step_type", "duration_seconds", "usage"] { o.remove(k); } }
                        vec![Out::Line(LineType::ToolCall, json!({"id": i, "name": other, "input": input}))]
                    }
                }
            }
            "result" => {
                let r = &v["result"];
                if r["status"] != "SUCCESS" {
                    let msg = r["error"].as_str().or(r["response"].as_str()).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| format!("agy {}", r["status"]));
                    return vec![Out::Err(classify(&self.engine, msg))];
                }
                vec![Out::Line(LineType::Done, json!({"text": r["response"].as_str().unwrap_or_default().trim_end(), "session": r["conversation_id"], "usage": r["usage"]}))]
            }
            "error" => vec![Out::Err(classify(&self.engine, v["error"].as_str().or(v["message"].as_str()).unwrap_or("agy error").into()))],
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EngineError;

    fn show(o: Vec<Out>) -> Vec<String> {
        o.into_iter().map(|o| match o { Out::Line(t, c) => format!("{t:?}:{c}"), Out::Session(s) => format!("session:{s}"), Out::Err(e) => format!("err:{e}") }).collect()
    }

    #[test]
    fn agy_stream() {
        let mut p = AgyParser { engine: "agy".into(), ..Default::default() };
        let got: Vec<String> = [
            r#"{"event":"init","conversation_id":"c1","init":{"cwd":"/tmp"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"o"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"k\n"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_index":2,"state":"DONE","step_type":"run_command","command":"ls"}}"#,
            r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"ok\n","usage":{"input_tokens":5}}}"#,
        ].iter().flat_map(|l| show(p.line(l))).collect();
        assert_eq!(got[0], "session:c1");
        assert_eq!(got[1], r#"Text:"ok""#);
        assert!(got[2].contains("run_command") && got[2].contains(r#""command":"ls""#));
        assert!(got[3].starts_with("Done:") && got[3].contains(r#""session":"c1""#));
        let mut p = AgyParser { engine: "agy".into(), ..Default::default() };
        assert!(matches!(&p.line(r#"{"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED: quota"}}"#)[0], Out::Err(EngineError::Limited { .. })));
    }

    #[test]
    fn gemini_stream() {
        let mut p = GeminiParser { engine: "gemini".into(), ..Default::default() };
        let got: Vec<String> = [
            r#"{"type":"init","session_id":"g1","model":"gemini-3-pro"}"#,
            r#"{"type":"message","role":"user","content":"hi"}"#,
            r#"{"type":"message","role":"assistant","content":"Look","delta":true}"#,
            r#"{"type":"message","role":"assistant","content":"ing.","delta":true}"#,
            r#"{"type":"tool_use","tool_name":"read_file","tool_id":"t1","parameters":{"path":"a"}}"#,
            r#"{"type":"tool_result","tool_id":"t1","status":"success","output":"x"}"#,
            r#"{"type":"message","role":"assistant","content":"Done.","delta":true}"#,
            r#"{"type":"result","status":"success","stats":{"total_tokens":9}}"#,
        ].iter().flat_map(|l| show(p.line(l))).collect();
        assert_eq!(got, vec![
            "session:g1".to_string(), r#"Text:"Looking.""#.into(),
            r#"ToolCall:{"id":"t1","input":{"path":"a"},"name":"read_file"}"#.into(),
            r#"ToolResult:{"content":"x","id":"t1","status":"success"}"#.into(),
            r#"Text:"Done.""#.into(), r#"Done:{"session":"g1","text":"Done.","usage":{"total_tokens":9}}"#.into(),
        ]);
    }
}
