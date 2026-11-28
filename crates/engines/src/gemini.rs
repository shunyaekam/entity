//! `gemini -p` (minimal: plain text out, one text line per output line).
use crate::{run_cli, Engine, Out, Run, Task};
use entity_proto::LineType;
use serde_json::json;
use tokio::process::Command;

pub struct Gemini { pub model: Option<String> }

impl Engine for Gemini {
    fn name(&self) -> String { self.model.as_ref().map_or("gemini".into(), |m| format!("gemini:{m}")) }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new("gemini");
        if let Some(m) = &self.model { cmd.args(["-m", m]); }
        if !task.tools.is_empty() { cmd.arg("--yolo"); }
        cmd.args(["-p", &task.flat_prompt()]);
        run_cli(self.name(), cmd, None, task, |l| vec![Out::Line(LineType::Text, json!(l))])
    }
}
