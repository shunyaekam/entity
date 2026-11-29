//! `entity run` keeps the senses alive and reaches the owner when something needs them.
//!
//! - Each sense whose secrets exist in `<data>/secrets/` runs as its own child process
//!   (`entity-senses <name>`, or the `entity-whatsapp` sidecar) and is restarted when it exits,
//!   with backoff when it keeps dying. Senses without secrets are logged once as not configured.
//! - The WhatsApp sidecar speaks JSONL: its stdout lines `{"kind","body"}` become events in the
//!   inbox; lines that hands queue in `<data>/outbox/whatsapp.jsonl` are fed to its stdin.
//! - When a scene puts a thing in `needs` that was not before, and `<data>/secrets/ntfy` exists,
//!   `entity-notify --level needs-you` pushes it to the phone.
use crate::hand::bin;
use entity_kernel::{inbox_push, Kernel};
use entity_proto::Event;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

fn log(msg: impl std::fmt::Display) { eprintln!("{} entity: {msg}", chrono::Local::now().format("%H:%M:%S")); }

fn has(data: &Path, rel: &str) -> bool {
    let p = data.join("secrets").join(rel);
    p.is_dir() || std::fs::read_to_string(&p).is_ok_and(|s| !s.trim().is_empty())
}

/// One sense to keep running: its name and the command that runs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Child { pub name: String, pub program: PathBuf, pub args: Vec<String>, pub jsonl: bool }

/// Which senses are switched on, from the secrets present. Logs the others with what to do.
pub fn configured(data: &Path) -> Vec<Child> {
    let senses = |name: &str| Child { name: name.into(), program: bin("entity-senses"),
        args: vec!["--data".into(), data.display().to_string(), name.into()], jsonl: false };
    let mut out = vec![];
    match (has(data, "telegram"), has(data, "telegram_allow")) {
        (true, true) => out.push(senses("telegram")),
        (true, false) => log("sense telegram: token found but no secrets/telegram_allow, so it stays off (run `entity setup telegram`)"),
        _ => log("sense telegram: not configured (run `entity setup telegram`)"),
    }
    if has(data, "imessage") { out.push(senses("imessage")) } else { log("sense imessage: not configured (write `on` to secrets/imessage; needs Full Disk Access)") }
    if has(data, "mail") { out.push(senses("mail")) } else { log("sense mail: not configured (secrets/mail: {\"host\",\"user\",\"pass\"})") }
    if data.join("secrets/whatsapp/paired").is_file() {
        let program = std::env::var_os("ENTITY_WHATSAPP").map(PathBuf::from).unwrap_or_else(|| bin("entity-whatsapp"));
        out.push(Child { name: "whatsapp".into(), program, args: vec!["--data".into(), data.display().to_string()], jsonl: true });
    } else {
        log("sense whatsapp: not configured (pair once: `entity setup whatsapp`, see senses/whatsapp/README.md)");
    }
    out
}

/// `entity setup telegram [--token T] [--user ID]` → `entity-senses setup telegram …`;
/// `entity setup whatsapp` → `entity-whatsapp --data <data> pair` (shows the QR code to scan).
pub fn setup(data: &Path, args: &[String]) -> anyhow::Result<()> {
    let mut cmd = match args.first().map(String::as_str) {
        Some("telegram") => {
            let mut c = std::process::Command::new(bin("entity-senses"));
            c.arg("--data").arg(data).arg("setup").args(args);
            c
        }
        Some("whatsapp") => {
            let program = std::env::var_os("ENTITY_WHATSAPP").map(PathBuf::from).unwrap_or_else(|| bin("entity-whatsapp"));
            let mut c = std::process::Command::new(program);
            c.arg("--data").arg(data).arg("pair");
            c
        }
        _ => anyhow::bail!("usage: entity setup telegram [--token <bot token>] [--user <your numeric id>] | setup whatsapp"),
    };
    let status = cmd.status().map_err(|e| anyhow::anyhow!("could not start {:?}: {e} (build it first, see docs/architecture.md)", cmd.get_program()))?;
    anyhow::ensure!(status.success(), "setup did not finish ({status})");
    Ok(())
}

/// Start every configured sense and keep it running. Returns at once.
pub fn start(k: &Arc<Kernel>) {
    for c in configured(&k.data) {
        let k = k.clone();
        tokio::spawn(async move { keep(k, c).await });
    }
}

/// Run a child forever: restart after 1 s, backing off to 5 min while it dies within 30 s of starting.
pub async fn keep(k: Arc<Kernel>, c: Child) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        log(format!("sense {} starting", c.name));
        match run_once(&k, &c).await {
            Ok(code) => log(format!("sense {} exited ({code}); restarting in {}s", c.name, backoff.as_secs())),
            Err(e) => log(format!("sense {} could not start: {e}; retrying in {}s", c.name, backoff.as_secs())),
        }
        tokio::time::sleep(backoff).await;
        backoff = if started.elapsed() > Duration::from_secs(30) { Duration::from_secs(1) } else { (backoff * 2).min(Duration::from_secs(300)) };
    }
}

async fn run_once(k: &Arc<Kernel>, c: &Child) -> anyhow::Result<String> {
    let mut cmd = Command::new(&c.program);
    // stdin is a pipe that is never closed while we live: when `entity run` dies, the child sees
    // end-of-file and exits too (ENTITY_SUPERVISED=1), so no orphan keeps polling.
    cmd.args(&c.args).env("ENTITY_NODE", &k.node).env("ENTITY_SUPERVISED", "1").stderr(Stdio::inherit()).kill_on_drop(true)
        .stdin(Stdio::piped()).stdout(if c.jsonl { Stdio::piped() } else { Stdio::inherit() });
    let mut child = cmd.spawn()?;
    let _keep_open = if c.jsonl { None } else { child.stdin.take() };
    if c.jsonl {
        let mut stdin = child.stdin.take();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let source = format!("senses.{}", c.name);
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => if let Some(ev) = sidecar_event(&k.node, &source, &l) { let _ = inbox_push(&k.data, &ev); },
                    _ => break,
                },
                _ = tick.tick() => if let Some(pipe) = stdin.as_mut() {
                    for l in take_outbox(&k.data, &c.name) {
                        if pipe.write_all(format!("{l}\n").as_bytes()).await.is_err() { stdin = None; break; }
                    }
                },
            }
        }
    }
    let status = child.wait().await?;
    Ok(status.to_string())
}

/// A sidecar stdout line `{"kind":"message.in","body":{…}}` as an event. Other lines are ignored.
pub fn sidecar_event(node: &str, source: &str, line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let kind = v["kind"].as_str().filter(|k| k.contains('.'))?;
    Some(Event::new(node, source, kind, v.get("body").cloned().unwrap_or(Value::Null)))
}

/// Take the lines queued for a sidecar (the file is renamed first, so nothing is read twice).
pub fn take_outbox(data: &Path, name: &str) -> Vec<String> {
    let path = data.join("outbox").join(format!("{name}.jsonl"));
    let taken = data.join("outbox").join(format!(".{name}.{}.taken", ulid::Ulid::new()));
    if std::fs::rename(&path, &taken).is_err() { return vec![]; }
    let lines = std::fs::read_to_string(&taken).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
    let _ = std::fs::remove_file(taken);
    lines
}

/// Push to the phone when a thing starts needing the owner (only if `secrets/ntfy` exists).
pub fn notify_needs(k: &Arc<Kernel>) {
    let mut rx = k.subscribe();
    let data = k.data.clone();
    tokio::spawn(async move {
        let mut needs: HashSet<String> = HashSet::new();
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            if ev.kind != "scene.set" { continue; }
            for (title, message) in newly_needs(&mut needs, &ev.body) {
                if !has(&data, "ntfy") { continue; }
                let r = Command::new(bin("entity-notify")).arg("--data").arg(&data).args(["--level", "needs-you", "--title", &title, &message])
                    .stdin(Stdio::null()).stdout(Stdio::null()).status().await;
                if let Err(e) = r { log(format!("could not start entity-notify: {e}")); }
            }
        }
    });
}

/// Things in `needs` now that were not before: (title, message) for each. Updates `seen`.
pub fn newly_needs(seen: &mut HashSet<String>, scene: &Value) -> Vec<(String, String)> {
    let now: Vec<&Value> = scene["things"].as_array().into_iter().flatten().filter(|t| t["state"] == "needs").collect();
    let ids: HashSet<String> = now.iter().filter_map(|t| t["id"].as_str().map(String::from)).collect();
    let caption = scene["caption"].as_str().unwrap_or_default();
    let fresh = now.iter().filter(|t| t["id"].as_str().is_some_and(|id| !seen.contains(id)))
        .map(|t| (t["label"].as_str().unwrap_or("entity").to_string(), if caption.is_empty() { "Needs you.".to_string() } else { caption.to_string() }))
        .collect();
    *seen = ids;
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("entity-supervise-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(d.join("secrets")).unwrap();
        d
    }

    #[test]
    fn senses_start_only_with_their_secrets() {
        let d = tmp();
        assert!(configured(&d).is_empty());
        std::fs::write(d.join("secrets/telegram"), "1:T").unwrap();
        assert!(configured(&d).is_empty(), "no allow list, no telegram");
        std::fs::write(d.join("secrets/telegram_allow"), "7").unwrap();
        std::fs::write(d.join("secrets/imessage"), "").unwrap();
        let c = configured(&d);
        assert_eq!(c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["telegram"], "an empty opt-in file is not on");
        assert_eq!(c[0].args.last().unwrap(), "telegram");
        std::fs::create_dir_all(d.join("secrets/whatsapp")).unwrap();
        std::fs::write(d.join("secrets/whatsapp/paired"), "x").unwrap();
        assert!(configured(&d).iter().any(|c| c.name == "whatsapp" && c.jsonl));
    }

    #[test]
    fn sidecar_lines_and_outbox() {
        let ev = sidecar_event("n", "senses.whatsapp", r#"{"kind":"message.in","body":{"text":"hi"}}"#).unwrap();
        assert_eq!((ev.kind.as_str(), ev.source.as_str(), &ev.body["text"]), ("message.in", "senses.whatsapp", &json!("hi")));
        assert!(sidecar_event("n", "s", "QR code ███").is_none());
        assert!(sidecar_event("n", "s", r#"{"kind":"nodot"}"#).is_none());
        let d = tmp();
        assert!(take_outbox(&d, "whatsapp").is_empty());
        std::fs::create_dir_all(d.join("outbox")).unwrap();
        std::fs::write(d.join("outbox/whatsapp.jsonl"), "{\"a\":1}\n\n{\"a\":2}\n").unwrap();
        assert_eq!(take_outbox(&d, "whatsapp"), ["{\"a\":1}", "{\"a\":2}"]);
        assert!(take_outbox(&d, "whatsapp").is_empty());
    }

    #[test]
    fn pushes_only_when_a_thing_starts_needing() {
        let mut seen = HashSet::new();
        let s = json!({"caption":"Ada asks for a server.","things":[{"id":"ada","label":"Ada","state":"needs"},{"id":"x","label":"X","state":"idle"}]});
        assert_eq!(newly_needs(&mut seen, &s), vec![("Ada".to_string(), "Ada asks for a server.".to_string())]);
        assert!(newly_needs(&mut seen, &s).is_empty(), "same scene again: no second push");
        assert!(newly_needs(&mut seen, &json!({})).is_empty());
        assert_eq!(newly_needs(&mut seen, &s).len(), 1, "needs again after it was cleared");
    }

    #[tokio::test]
    async fn a_crashing_sense_is_restarted() {
        let d = tmp();
        let k = Kernel::open(&d, "n1").unwrap();
        let marker = d.join("runs");
        let c = Child { name: "crashy".into(), program: "sh".into(),
            args: vec!["-c".into(), format!("echo x >> {}; exit 1", marker.display())], jsonl: false };
        let task = tokio::spawn(keep(k, c));
        for _ in 0..100 {
            if std::fs::read_to_string(&marker).unwrap_or_default().lines().count() >= 2 { task.abort(); return; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("not restarted");
    }

    /// A stand-in for entity-whatsapp: says one message.in, then echoes each send as message.out.
    #[tokio::test]
    async fn sidecar_lines_flow_both_ways() {
        let d = tmp();
        let k = Kernel::open(&d, "n1").unwrap();
        let script = r#"echo '{"kind":"message.in","body":{"kind":"whatsapp","chat":{"id":"1@s.whatsapp.net"},"text":"hi"}}'
while read -r l; do printf '{"kind":"message.out","body":%s}\n' "$l"; done"#;
        let c = Child { name: "whatsapp".into(), program: "sh".into(), args: vec!["-c".into(), script.into()], jsonl: true };
        let task = tokio::spawn(keep(k.clone(), c));
        std::fs::create_dir_all(d.join("outbox")).unwrap();
        std::fs::write(d.join("outbox/whatsapp.jsonl"), "{\"chat\":\"1@s.whatsapp.net\",\"text\":\"yo\"}\n").unwrap();
        for _ in 0..100 {
            let got: Vec<Event> = entity_kernel::read_jsonl(&d.join("inbox.jsonl"));
            if got.len() == 2 {
                assert_eq!((got[0].kind.as_str(), got[0].source.as_str()), ("message.in", "senses.whatsapp"));
                assert_eq!(got[1].kind, "message.out");
                assert_eq!(got[1].body["text"], "yo");
                task.abort();
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("sidecar lines did not flow");
    }
}
