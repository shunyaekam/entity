//! `cmd:<shell command>`: any program as an engine. The whole prompt goes in on stdin and every
//! stdout line comes back as text. For local models, other CLIs, and scripted minds in tests.
use crate::{run_cli, Engine, Out, Run, Task};
use entity_proto::LineType;
use serde_json::json;
use tokio::process::Command;

pub struct Cmd { pub command: String }

impl Engine for Cmd {
    fn name(&self) -> String { "cmd".into() }

    fn run(&self, task: Task) -> Run {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &self.command]);
        let prompt = task.flat_prompt();
        run_cli(self.name(), cmd, Some(prompt), task, |l| vec![Out::Line(LineType::Text, json!(l))])
    }
}
