//! Senses bring the world in. Each sense turns something outside (a chat, a mail box)
//! into `message.in` events and sends them down a channel. `entity-senses` drops them
//! in `<data>/inbox.jsonl`, where the kernel picks them up and the mind wakes.
//!
//! Tokens live in `<data>/secrets/<name>`. A sense without its secret logs
//! "not configured" once and returns, so the others keep going.
use entity_proto::{Event, Hash};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc::Sender;

pub mod imessage;
pub mod mail;
pub mod setup;
pub mod telegram;

/// Something that watches the world and sends events. Runs until the channel closes.
#[async_trait::async_trait]
pub trait Sense: Send + Sync {
    fn name(&self) -> &'static str;
    async fn run(&self, out: Sender<Event>);
}

/// Where a sense lives: the data dir and the node it runs on.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub data: PathBuf,
    pub node: String,
}

impl Ctx {
    pub fn new(data: impl Into<PathBuf>, node: &str) -> Self {
        Self { data: data.into(), node: node.into() }
    }

    /// The trimmed contents of `<data>/secrets/<name>`, or None if missing or empty.
    pub fn secret(&self, name: &str) -> Option<String> {
        let s = fs::read_to_string(self.data.join("secrets").join(name)).ok()?;
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    pub fn event(&self, source: &str, kind: &str, body: serde_json::Value) -> Event {
        Event::new(&self.node, source, kind, body)
    }

    /// Small per-sense state (cursors) under `<data>/senses/`.
    pub fn load_state(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.data.join("senses").join(name)).ok().map(|s| s.trim().to_string())
    }

    pub fn save_state(&self, name: &str, value: &str) {
        let dir = self.data.join("senses");
        let _ = fs::create_dir_all(&dir);
        let tmp = dir.join(format!(".{name}.tmp"));
        if fs::write(&tmp, value).is_ok() {
            let _ = fs::rename(tmp, dir.join(name));
        }
    }

    /// Save received bytes to `<data>/inbox/<hex>[.ext]` and return their BLAKE3 hash.
    pub fn store_media(&self, bytes: &[u8], name_hint: &str) -> anyhow::Result<Hash> {
        let hash = entity_proto::hash_bytes(bytes);
        let hex = hash.trim_start_matches("b3:");
        let ext = Path::new(name_hint).extension().and_then(|e| e.to_str())
            .filter(|e| e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .map(|e| format!(".{}", e.to_lowercase())).unwrap_or_default();
        let dir = self.data.join("inbox");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{hex}{ext}"));
        if !path.exists() {
            let tmp = dir.join(format!(".{hex}.part"));
            fs::write(&tmp, bytes)?;
            fs::rename(tmp, path)?;
        }
        Ok(hash)
    }
}

pub fn log(sense: &str, msg: impl std::fmt::Display) {
    eprintln!("{} senses.{sense}: {msg}", chrono::Local::now().format("%H:%M:%S"));
}

/// Append an event to `<data>/inbox.jsonl` (same format the kernel's `inbox_push` writes).
pub fn inbox_push(data: &Path, ev: &Event) -> anyhow::Result<()> {
    fs::create_dir_all(data)?;
    let mut f = OpenOptions::new().create(true).append(true).open(data.join("inbox.jsonl"))?;
    f.write_all(format!("{}\n", serde_json::to_string(ev)?).as_bytes())?;
    Ok(())
}

/// An HTTP client with rustls (ring) set up.
pub fn http(timeout: std::time::Duration) -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().timeout(timeout).build().expect("http client")
}

/// Every sense this build knows. Unconfigured ones say so and return.
pub fn all(ctx: &Ctx) -> Vec<Arc<dyn Sense>> {
    vec![
        Arc::new(telegram::Telegram::new(ctx.clone())),
        Arc::new(imessage::IMessage::new(ctx.clone())),
        Arc::new(mail::Mail::new(ctx.clone())),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_media() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let ctx = Ctx::new(d, "n1");
        assert_eq!(ctx.secret("telegram"), None);
        fs::create_dir_all(d.join("secrets")).unwrap();
        fs::write(d.join("secrets/telegram"), "  abc:123\n").unwrap();
        assert_eq!(ctx.secret("telegram").as_deref(), Some("abc:123"));
        let h = ctx.store_media(b"hello", "photos/file_1.JPG").unwrap();
        assert_eq!(h, entity_proto::hash_bytes(b"hello"));
        assert!(d.join("inbox").join(format!("{}.jpg", &h[3..])).exists());
        ctx.save_state("x", "42");
        assert_eq!(ctx.load_state("x").as_deref(), Some("42"));
    }

    #[test]
    fn inbox_lines() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let ctx = Ctx::new(d, "n1");
        inbox_push(d, &ctx.event("senses.test", "message.in", serde_json::json!({"text":"a"}))).unwrap();
        inbox_push(d, &ctx.event("senses.test", "message.in", serde_json::json!({"text":"b"}))).unwrap();
        let s = fs::read_to_string(d.join("inbox.jsonl")).unwrap();
        let evs: Vec<Event> = s.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[1].body["text"], "b");
    }
}
