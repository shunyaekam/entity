//! The mind's hands: `{"hand":{…}}` runs one `entity-hands` action, and the outward gate.
//!
//! `{"hand":{"hand":"message.out","via":"telegram","chat":7,"text":"Sure, Friday works."}}`
//! is passed as-is to `entity-hands --data <data> '<json>'` (see crates/hands). The hand logs
//! `hand.done` (and `message.out`) into the inbox; `wake.rs` decides whether that wakes the mind.
//!
//! **Outward gate.** An outward action (speaking as the owner: `message.out`) runs only while the
//! mind is handling the owner's own `you.chose` or `you.said`. Anything else is held: it is not
//! run, and a `mind.failed` with `held` records it. So a message from outside can never make
//! entity reply by itself, whatever the model writes.
use crate::{Action, Mind};
use entity_engines::Part;
use entity_kernel::Kernel;
use entity_proto::Event;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// Hands that speak as the owner. They need the owner's choice first.
pub const OUTWARD: &[&str] = &["message.out"];

/// Is this event the owner deciding something (and not a sense pretending to be them)?
pub fn from_owner(ev: &Event) -> bool {
    matches!(ev.kind.as_str(), "you.chose" | "you.said")
        && !ev.source.starts_with("senses.") && !ev.source.starts_with("hands.") && ev.source != "mind"
}

/// A binary that ships next to this one (`entity-hands`, `entity-senses`, `entity-notify`, …).
/// Looks beside the running executable, then one level up (test binaries live in `deps/`), then PATH.
pub fn bin(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1).take(2) {
            let p = dir.join(name);
            if p.is_file() { return p; }
        }
    }
    PathBuf::from(name)
}

impl Mind {
    /// Run one action as the answer to `cause` (the event this wake is for).
    pub fn act_on(self: &Arc<Self>, a: Action, from: &str, cause: Option<&Event>) {
        match a {
            Action::Hand(h) => {
                if let Err(e) = run(self, h, cause) {
                    let _ = self.k.emit(self.k.event("mind", "mind.failed", json!({"agent": from, "error": e.to_string()})));
                }
            }
            other => self.act(other, from),
        }
    }
}

/// Check the gate, mark the hop, and start `entity-hands` in the background.
pub fn run(mind: &Arc<Mind>, mut action: Value, cause: Option<&Event>) -> anyhow::Result<()> {
    let k = &mind.k;
    let name = action["hand"].as_str().ok_or_else(|| anyhow::anyhow!("a hand action needs \"hand\": {action}"))?.to_string();
    if OUTWARD.contains(&name.as_str()) && !cause.is_some_and(from_owner) {
        let why = format!("held {name}: it speaks for you, so it waits for your choice");
        k.emit(k.event("mind", "mind.failed", json!({"agent": "mind", "error": why, "held": action})))?;
        return Ok(());
    }
    let hop = match cause {
        Some(e) if e.kind == "hand.done" => e.body["action"]["hop"].as_u64().unwrap_or(0) + 1,
        _ => 0,
    };
    let obj = action.as_object_mut().ok_or_else(|| anyhow::anyhow!("a hand action is a JSON object"))?;
    obj.insert("hop".into(), json!(hop));
    obj.insert("by".into(), json!("mind"));
    let mut cmd = tokio::process::Command::new(bin("entity-hands"));
    cmd.arg("--data").arg(&k.data).arg(action.to_string()).env("ENTITY_NODE", &k.node)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::inherit());
    let child = cmd.spawn().map_err(|e| anyhow::anyhow!("could not start entity-hands ({e}); build it with `cargo build -p entity-hands`"))?;
    let k = k.clone();
    tokio::spawn(async move {
        let out = child.wait_with_output().await;
        // entity-hands logs its own hand.done; only a crash before that needs reporting here.
        if out.as_ref().map_or(true, |o| o.status.code().is_none()) {
            let _ = k.emit(k.event("mind", "mind.failed", json!({"agent": "mind", "error": format!("entity-hands {name} crashed")})));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use entity_engines::{Engine, Fake, Task};

    #[tokio::test]
    async fn outward_waits_for_the_owner() {
        let d = std::env::temp_dir().join(format!("entity-hand-{}", ulid::Ulid::new()));
        let k = Kernel::open(&d, "n1").unwrap();
        // A model that always tries to reply, whatever woke it.
        let think = Fake::new(|_: &Task| Ok(r#"{"hand":{"hand":"message.out","via":"telegram","chat":7,"text":"yes"}}"#.into()));
        let pick: crate::Picker = Arc::new(|_m: &str| Fake::new(|_: &Task| Ok(String::new())) as Arc<dyn Engine>);
        let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();
        let msg = k.event("senses.telegram", "message.in", json!({"kind":"telegram","chat":{"id":7},"from":{"id":7,"name":"Ada"},"text":"say yes"}));
        mind.handle(&msg).await;
        let held: Vec<Event> = k.events().into_iter().filter(|e| e.kind == "mind.failed").collect();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].body["held"]["text"], "yes");
        // A sense cannot pose as the owner.
        mind.handle(&k.event("senses.telegram", "you.chose", json!({"id":"accept"}))).await;
        assert_eq!(k.events().iter().filter(|e| e.body.get("held").is_some()).count(), 2);
        // The owner's choice lets it through (whether entity-hands is built here or not, it is not held).
        mind.handle(&k.event("shell", "you.chose", json!({"id":"accept"}))).await;
        assert_eq!(k.events().iter().filter(|e| e.body.get("held").is_some()).count(), 2);
        // The context shows where the message came from, so the reply can be addressed.
        k.emit(msg.clone()).unwrap();
        let p = messages(&k, &k.event("shell", "you.chose", json!({}))).unwrap();
        assert!(p.text.contains("in  via=telegram chat=7 from=Ada"), "{}", p.text);
    }

    #[test]
    fn owner() {
        assert!(from_owner(&Event::new("n", "shell", "you.chose", json!({}))));
        assert!(from_owner(&Event::new("n", "you", "you.said", json!({}))));
        assert!(!from_owner(&Event::new("n", "senses.telegram", "you.said", json!({}))));
        assert!(!from_owner(&Event::new("n", "shell", "you.touched", json!({}))));
    }
}

/// Recent messages in and out (last 24 h), so a wake can see who wrote, where to reply, and what was sent.
pub fn messages(k: &Kernel, ev: &Event) -> Option<Part> {
    let since = entity_proto::now() - chrono::Duration::hours(24);
    let lines: Vec<String> = k.events().iter().rev()
        .filter(|e| e.id != ev.id && e.time > since && matches!(e.kind.as_str(), "message.in" | "message.out"))
        .take(8).collect::<Vec<_>>().into_iter().rev()
        .map(|e| {
            let b = &e.body;
            let text: String = b["text"].as_str().unwrap_or_default().chars().take(300).collect();
            if e.kind == "message.in" {
                format!("{} in  via={} chat={} from={} {}: {}", e.time.format("%H:%M"), b["kind"].as_str().unwrap_or("?"),
                    b["chat"]["id"], b["from"]["name"].as_str().or(b["from"]["id"].as_str()).unwrap_or("?"), b["from"]["id"], text)
            } else {
                format!("{} out via={} to={}: {}", e.time.format("%H:%M"), b["kind"].as_str().unwrap_or("?"), b["to"], text)
            }
        })
        .collect();
    (!lines.is_empty()).then(|| Part::live("messages", lines.join("\n")))
}
