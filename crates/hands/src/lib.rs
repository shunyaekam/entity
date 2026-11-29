//! Hands act on this node: run a shell command, send a message, open a URL or file.
//!
//! An action is JSON with a `hand` field:
//! - `{"hand":"shell","cmd":"ls ~","timeout_s":60,"cwd":"/tmp"}`
//! - `{"hand":"message.out","via":"telegram","chat":123,"text":"hi"}`
//! - `{"hand":"message.out","via":"imessage","to":"+15550001111","text":"hi"}`
//! - `{"hand":"message.out","via":"whatsapp","chat":"15550001111@s.whatsapp.net","text":"hi"}` (queued for the sidecar)
//!
//! Telegram's API base can be overridden with `<data>/secrets/telegram_api` (a local Bot API server, or a mock).
//! - `{"hand":"open","target":"https://example.com"}`
//!
//! There is no permission gate. Every action is logged as events instead:
//! `message.out` when a message is sent, and `hand.done` (with `ok`) for every action.
use anyhow::{anyhow, bail, Context, Result};
use entity_proto::Event;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::mpsc::Sender;

/// Captured stdout/stderr are cut to this many bytes each.
const MAX_OUT: usize = 64 * 1024;

#[async_trait::async_trait]
pub trait Hand: Send + Sync {
    fn name(&self) -> &'static str;
    async fn act(&self, action: Value) -> Result<Value>;
}

pub fn log(msg: impl std::fmt::Display) {
    eprintln!("{} hands: {msg}", chrono::Local::now().format("%H:%M:%S"));
}

/// The trimmed contents of `<data>/secrets/<name>`, if present.
pub fn secret(data: &std::path::Path, name: &str) -> Option<String> {
    let s = std::fs::read_to_string(data.join("secrets").join(name)).ok()?;
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn cut(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(&b[..b.len().min(MAX_OUT)]).into_owned();
    if b.len() > MAX_OUT { format!("{s}\n…[cut {} bytes]", b.len() - MAX_OUT) } else { s }
}

// ---- shell ----

pub struct Shell {
    pub default_timeout: Duration,
}

#[async_trait::async_trait]
impl Hand for Shell {
    fn name(&self) -> &'static str { "shell" }

    async fn act(&self, a: Value) -> Result<Value> {
        let cmd = a["cmd"].as_str().context("shell needs \"cmd\"")?;
        let timeout = a["timeout_s"].as_f64().map(Duration::from_secs_f64).unwrap_or(self.default_timeout);
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(cwd) = a["cwd"].as_str() { c.current_dir(cwd); }
        let child = c.spawn()?;
        match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(out) => {
                let out = out?;
                Ok(json!({"code": out.status.code(), "stdout": cut(&out.stdout), "stderr": cut(&out.stderr), "timed_out": false}))
            }
            // The child is dropped, so kill_on_drop ends it.
            Err(_) => Ok(json!({"code": null, "stdout": "", "stderr": "", "timed_out": true})),
        }
    }
}

// ---- message.out ----

pub struct MessageOut {
    /// Base URL of the Telegram Bot API (a mock in tests).
    pub telegram_api: String,
    pub telegram_token: Option<String>,
    /// The AppleScript runner, `osascript` (swappable in tests).
    pub osascript: String,
    /// The data dir: WhatsApp sends are queued in `<data>/outbox/whatsapp.jsonl` for the sidecar.
    pub data: Option<PathBuf>,
}

/// Queue one line for a long-running sense (the WhatsApp sidecar reads it through `entity run`).
pub fn outbox_push(data: &std::path::Path, via: &str, line: &Value) -> Result<()> {
    use std::io::Write;
    let dir = data.join("outbox");
    std::fs::create_dir_all(&dir)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{via}.jsonl")))?;
    f.write_all(format!("{line}\n").as_bytes())?;
    Ok(())
}

/// AppleScript that sends argv[2] to argv[1] over iMessage. Text travels as an
/// argument, never spliced into the script, so quotes in it cannot break out.
pub const IMESSAGE_SCRIPT: [&str; 6] = [
    "on run argv",
    "tell application \"Messages\"",
    "set s to 1st account whose service type = iMessage",
    "send (item 2 of argv) to participant (item 1 of argv) of s",
    "end tell",
    "end run",
];

pub fn imessage_args(to: &str, text: &str) -> Vec<String> {
    let mut v: Vec<String> = IMESSAGE_SCRIPT.iter().flat_map(|l| ["-e".to_string(), l.to_string()]).collect();
    v.extend([to.to_string(), text.to_string()]);
    v
}

impl MessageOut {
    pub fn new(data: &std::path::Path) -> Self {
        let telegram_api = secret(data, "telegram_api").map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| "https://api.telegram.org".into());
        Self { telegram_api, telegram_token: secret(data, "telegram"), osascript: "osascript".into(), data: Some(data.to_path_buf()) }
    }
}

#[async_trait::async_trait]
impl Hand for MessageOut {
    fn name(&self) -> &'static str { "message.out" }

    async fn act(&self, a: Value) -> Result<Value> {
        let text = a["text"].as_str().context("message.out needs \"text\"")?;
        match a["via"].as_str().unwrap_or("telegram") {
            "telegram" => {
                let token = self.telegram_token.as_deref()
                    .ok_or_else(|| anyhow!("telegram not configured: put the bot token in <data>/secrets/telegram"))?;
                let chat = a.get("chat").or(a.get("to")).filter(|c| !c.is_null()).context("telegram needs \"chat\"")?;
                let res: Value = http().post(format!("{}/bot{token}/sendMessage", self.telegram_api))
                    .json(&json!({"chat_id": chat, "text": text})).send().await?.json().await?;
                if res["ok"] != true { bail!("sendMessage: {}", res["description"].as_str().unwrap_or("not ok")); }
                Ok(json!({"message_id": res["result"]["message_id"]}))
            }
            "imessage" => {
                if !cfg!(target_os = "macos") && self.osascript == "osascript" { bail!("iMessage needs macOS"); }
                let to = a["to"].as_str().context("imessage needs \"to\"")?;
                let out = Command::new(&self.osascript).args(imessage_args(to, text)).stdin(Stdio::null()).output().await?;
                if !out.status.success() { bail!("osascript: {}", String::from_utf8_lossy(&out.stderr).trim()); }
                Ok(json!({"sent": true}))
            }
            "whatsapp" => {
                // The sidecar owns the WhatsApp session; it sends at human pace and reports back
                // (`message.out` when sent, `hand.done` with ok=false if it could not).
                let data = self.data.as_deref().context("whatsapp needs the data dir")?;
                let chat = a.get("chat").or(a.get("to")).and_then(Value::as_str).context("whatsapp needs \"chat\" (the chat id from message.in)")?;
                outbox_push(data, "whatsapp", &json!({"chat": chat, "text": text, "reply_to": a.get("reply_to")}))?;
                Ok(json!({"queued": true}))
            }
            other => bail!("unknown message.out via {other:?} (telegram | imessage | whatsapp)"),
        }
    }
}

fn http() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().timeout(Duration::from_secs(30)).build().expect("http client")
}

// ---- open ----

pub struct Open {
    pub program: String,
}

impl Default for Open {
    fn default() -> Self {
        Self { program: if cfg!(target_os = "macos") { "open" } else { "xdg-open" }.into() }
    }
}

#[async_trait::async_trait]
impl Hand for Open {
    fn name(&self) -> &'static str { "open" }

    async fn act(&self, a: Value) -> Result<Value> {
        let target = a["target"].as_str().or(a["url"].as_str()).or(a["path"].as_str()).context("open needs \"target\"")?;
        let out = Command::new(&self.program).arg(target).stdin(Stdio::null()).output().await?;
        if !out.status.success() { bail!("{} {target}: {}", self.program, String::from_utf8_lossy(&out.stderr).trim()); }
        Ok(json!({"opened": target}))
    }
}

// ---- all hands ----

/// Routes actions to hands and turns each into events.
pub struct Hands {
    pub node: String,
    pub hands: BTreeMap<&'static str, Box<dyn Hand>>,
}

impl Hands {
    pub fn new(data: impl Into<PathBuf>, node: &str) -> Self {
        let data = data.into();
        Self::with(node, vec![
            Box::new(Shell { default_timeout: Duration::from_secs(120) }),
            Box::new(MessageOut::new(&data)),
            Box::new(Open::default()),
        ])
    }

    pub fn with(node: &str, hands: Vec<Box<dyn Hand>>) -> Self {
        Self { node: node.into(), hands: hands.into_iter().map(|h| (h.name(), h)).collect() }
    }

    /// Run one action. Sends `message.out` (when a message went out) and `hand.done` to `events`.
    pub async fn act(&self, action: Value, events: &Sender<Event>) -> Result<Value> {
        let name = action["hand"].as_str().unwrap_or_default().to_string();
        let started = Instant::now();
        let res = match self.hands.get(name.as_str()) {
            Some(h) => h.act(action.clone()).await,
            None => Err(anyhow!("no hand {name:?}; have {:?}", self.hands.keys().collect::<Vec<_>>())),
        };
        let ms = started.elapsed().as_millis() as u64;
        let source = format!("hands.{name}");
        match &res {
            Ok(_) => log(format!("{name} ok in {ms} ms")),
            Err(e) => log(format!("{name} failed in {ms} ms: {e}")),
        }
        if name == "message.out" {
            // A queued send (WhatsApp) is logged as message.out by the sidecar once it really went out.
            if let Some(r) = res.as_ref().ok().filter(|r| r["queued"] != true) {
                let body = json!({"kind": action["via"].as_str().unwrap_or("telegram"), "to": action.get("chat").or(action.get("to")),
                    "text": action["text"], "result": r});
                let _ = events.send(Event::new(&self.node, &source, "message.out", body)).await;
            }
        }
        let body = match &res {
            Ok(r) => json!({"hand": name, "action": action, "ok": true, "result": r, "ms": ms}),
            Err(e) => json!({"hand": name, "action": action, "ok": false, "error": format!("{e:#}"), "ms": ms}),
        };
        let _ = events.send(Event::new(&self.node, &source, "hand.done", body)).await;
        res
    }
}

#[cfg(test)]
mod tests;
