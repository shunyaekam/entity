//! The split body (2026-11-29): one node runs everything but the mind (`--no-mind`), another runs
//! the mind and catches up on the first node's events that synced in while it was off.
//! Black box against the real binary; the mind is a scripted `cmd:` engine, the wire child is a
//! stand-in (`true`), and "synced in" = lines appended to `events/backdesk.jsonl`, as the wire does.
use entity_proto::Event;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MIND: &str = r#"p=$(cat)
case "$p" in
  *'while off'*) echo '{"say":"caught up"}' ;;
  *) echo '{"say":"heard"}' ;;
esac
"#;

fn events(d: &Path, node: &str) -> Vec<Event> {
    std::fs::read_to_string(d.join(format!("events/{node}.jsonl"))).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

async fn wait_for(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() { return; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn start(d: &Path, node: &str, extra: &[&str]) -> tokio::process::Child {
    std::fs::write(d.join("mind.sh"), MIND).unwrap();
    tokio::process::Command::new(env!("CARGO_BIN_EXE_entity"))
        .args(["run", "--no-ws", "--no-senses", "--no-depth", "--no-sessions"]).args(extra).arg("--data").arg(d)
        .env("ENTITY_NODE", node)
        .env("ENTITY_MIND_MODEL", format!("cmd:sh {}", d.join("mind.sh").display()))
        .env("ENTITY_WIRE_BIN", "true")
        .env_remove("ENTITY_MIND")
        .kill_on_drop(true).spawn().unwrap()
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("entity-split-{name}-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(d.join("events")).unwrap();
    d
}

#[tokio::test]
async fn no_mind_logs_events_but_never_thinks() {
    let d = tmp("nomind");
    let mut c = start(&d, "backdesk", &["--no-mind"]);
    tokio::time::sleep(Duration::from_millis(300)).await;
    entity_kernel::inbox_push(&d, &Event::new("backdesk", "you", "you.said", json!({"text": "hello"}))).unwrap();
    wait_for("you.said in the log", || events(&d, "backdesk").iter().any(|e| e.kind == "you.said")).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let evs = events(&d, "backdesk");
    assert!(evs.iter().all(|e| e.source != "mind"), "no mind.said, no mind.failed (no login wait): {evs:?}");
    let calls = std::fs::read_to_string(d.join("agents/mind.jsonl")).unwrap_or_default();
    assert!(!calls.contains("\"type\":\"done\""), "the engine was never called: {calls}");
    c.kill().await.unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn the_mind_catches_up_on_events_that_arrived_while_it_was_off() {
    let d = tmp("catchup");
    let line = |e: &Event| serde_json::to_string(e).unwrap() + "\n";
    let log = d.join("events/backdesk.jsonl");
    std::fs::write(&log, line(&Event::new("backdesk", "you", "you.said", json!({"text": "old history"})))).unwrap();
    // 1. The mac runs once (backdesk's history is not replayed), then stops.
    let mut c = start(&d, "mac", &["--wire"]);
    wait_for("the relay cursor", || d.join("wire/relayed.json").exists()).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    c.kill().await.unwrap();
    assert!(events(&d, "mac").iter().all(|e| e.kind != "mind.said"), "history does not wake the mind");
    // 2. While the mac is off, backdesk's event syncs in.
    let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    std::io::Write::write_all(&mut f, line(&Event::new("backdesk", "you", "you.said", json!({"text": "said while off"}))).as_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    // 3. The mac starts again: its mind sees it and answers, once.
    let mut c = start(&d, "mac", &["--wire"]);
    wait_for("the caught-up reply", || events(&d, "mac").iter().any(|e| e.kind == "mind.said" && e.body["text"] == "caught up")).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(events(&d, "mac").iter().filter(|e| e.kind == "mind.said").count(), 1);
    c.kill().await.unwrap();
    let _ = std::fs::remove_dir_all(&d);
}
