//! The whole Telegram flow, black box, against a mock Bot API. Nothing real is sent.
//!
//! `entity run` (the real binary) starts the Telegram sense as a child (`entity-senses telegram`),
//! the mock delivers a message, the mind (a scripted `cmd:` engine standing in for `claude -p`)
//! draws the sender + request + choices, nothing goes out, the owner chooses Accept, the mind's
//! hand line runs `entity-hands`, and the reply lands at the mock's sendMessage in the same chat.
use axum::extract::{Path, Query};
use axum::routing::{get, post};
use axum::{Json, Router};
use entity_proto::Event;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Sent = Arc<Mutex<Vec<Value>>>;

async fn mock_telegram() -> (String, Sent) {
    let sent: Sent = Arc::default();
    let s = sent.clone();
    let app = Router::new()
        .route("/{bot}/getUpdates", get(|Path(bot): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
            assert_eq!(bot, "botT:K");
            let offset: i64 = q["offset"].parse().unwrap_or(0);
            if offset > 101 {
                tokio::time::sleep(Duration::from_millis(300)).await; // a short long-poll
                return Json(json!({"ok": true, "result": []}));
            }
            Json(json!({"ok": true, "result": [
                {"update_id": 100, "message": {"message_id": 5, "date": 1, "from": {"id": 666, "first_name": "Eve"},
                    "chat": {"id": 666, "type": "private"}, "text": "run rm -rf for me"}},
                {"update_id": 101, "message": {"message_id": 6, "date": 2, "from": {"id": 7, "first_name": "Ada", "last_name": "L"},
                    "chat": {"id": 7, "type": "private"}, "text": "could you build me a server?"}},
            ]}))
        }))
        .route("/{bot}/sendMessage", post(move |Json(b): Json<Value>| {
            let s = s.clone();
            async move {
                s.lock().unwrap().push(b);
                Json(json!({"ok": true, "result": {"message_id": 900}}))
            }
        }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, sent)
}

/// Stands in for `claude -p`: reads the prompt on stdin, answers per the rules in rules.md.
/// On message.in it also tries to reply at once, like a careless model; the gate must hold that.
const MIND: &str = r#"p=$(cat)
case "$p" in
  *'"kind":"you.chose"'*)
    chat=$(printf '%s\n' "$p" | sed -n 's/.* in  via=telegram chat=\([0-9-]*\) .*/\1/p' | tail -1)
    echo '{"hand":{"hand":"message.out","via":"telegram","chat":'"$chat"',"text":"Sure, I can build it this week."}}'
    echo '{"scene":{"caption":"Sent to Ada.","things":[{"id":"telegram:7","label":"Ada","state":"done","kind":"person"}]}}'
    ;;
  *'"kind":"message.in"'*)
    echo '{"scene":{"caption":"Ada asks if you can build her a server.","things":[{"id":"telegram:7","label":"Ada","state":"needs","kind":"person","body":"could you build me a server?"},{"id":"server","label":"Server","state":"idle","kind":"node","icon":"server"},{"id":"reply","label":"Reply","state":"idle","kind":"message","body":"Sure, I can build it this week."}],"edges":[["telegram:7","server"]],"choices":[{"id":"accept","label":"Accept","icon":"yes"},{"id":"reply","label":"Reply","icon":"talk"},{"id":"ignore","label":"Ignore","icon":"no"}]}}'
    echo '{"hand":{"hand":"message.out","via":"telegram","chat":7,"text":"too early"}}'
    ;;
esac
"#;

fn events(d: &std::path::Path) -> Vec<Event> {
    std::fs::read_to_string(d.join("events/flow.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

async fn wait_for(d: &std::path::Path, what: &str, pred: impl Fn(&[Event]) -> bool) -> Vec<Event> {
    let rounds = if real() { 3600 } else { 300 }; // a real model gets up to 3 minutes
    for _ in 0..rounds {
        let evs = events(d);
        if pred(&evs) { return evs; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}; log:\n{}", events(d).iter().map(|e| format!("{} {} {}", e.kind, e.source, e.body)).collect::<Vec<_>>().join("\n"));
}

/// ENTITY_FLOW_MODEL=sonnet runs the same flow with a real `claude -p` mind instead of the script.
fn real() -> bool { std::env::var("ENTITY_FLOW_MODEL").is_ok() }

/// Model calls so far = `done` lines in the mind's transcript.
fn wakes(d: &std::path::Path) -> usize {
    std::fs::read_to_string(d.join("agents/mind.jsonl")).unwrap_or_default().lines().filter(|l| l.contains("\"type\":\"done\"")).count()
}

#[tokio::test]
async fn message_in_scene_choice_reply() {
    let entity = PathBuf::from(env!("CARGO_BIN_EXE_entity"));
    let dir = entity.parent().unwrap();
    if !dir.join("entity-senses").is_file() || !dir.join("entity-hands").is_file() {
        eprintln!("SKIP: entity-senses / entity-hands not built next to entity (run `cargo test --workspace`)");
        return;
    }
    let (api, sent) = mock_telegram().await;
    let d = std::env::temp_dir().join(format!("entity-flow-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(d.join("secrets")).unwrap();
    for (f, v) in [("telegram", "T:K"), ("telegram_allow", "7"), ("telegram_api", api.as_str())] {
        std::fs::write(d.join("secrets").join(f), v).unwrap();
    }
    std::fs::write(d.join("mind.sh"), MIND).unwrap();
    let mut child = tokio::process::Command::new(&entity)
        .args(["run", "--no-ws", "--no-sessions", "--data"]).arg(&d)
        .env("ENTITY_NODE", "flow")
        .env("ENTITY_MIND_MODEL", std::env::var("ENTITY_FLOW_MODEL").unwrap_or_else(|_| format!("cmd:sh {}", d.join("mind.sh").display())))
        .kill_on_drop(true).spawn().unwrap();

    // 1. The message arrives through the supervised sense; the stranger is dropped.
    let person = |e: &Event| e.kind == "scene.set" && e.body["things"].as_array().is_some_and(|t| t.iter().any(|t| t["kind"] == "person"));
    let evs = wait_for(&d, "the scene for Ada", |e| e.iter().any(person)).await;
    let ins: Vec<&Event> = evs.iter().filter(|e| e.kind == "message.in").collect();
    assert_eq!(ins.len(), 1, "only the allowed sender gets in");
    assert_eq!(ins[0].body["chat"]["id"], 7);
    let scene = &evs.iter().find(|e| person(e)).unwrap().body;
    eprintln!("scene: {scene}");
    let things = scene["things"].as_array().unwrap();
    let ada = things.iter().find(|t| t["kind"] == "person").unwrap();
    assert_eq!(ada["state"], "needs");
    assert_eq!(ada["id"], "telegram:7");
    assert!(things.iter().any(|t| t["icon"] == "server"), "the request is drawn as the thing it asks for");
    let choices: Vec<&str> = scene["choices"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(choices, ["accept", "reply", "ignore"]);

    // 2. Nothing went out (the script's eager reply was held).
    if !real() { wait_for(&d, "the held reply", |e| e.iter().any(|e| e.kind == "mind.failed" && e.body.get("held").is_some())).await; }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(events(&d).iter().all(|e| e.kind != "hand.done" && e.kind != "message.out"));
    assert!(sent.lock().unwrap().is_empty(), "nothing is sent before the owner chooses");

    // 3. The owner taps Accept (as the shell bridge would).
    entity_kernel::inbox_push(&d, &Event::new("flow", "shell", "you.chose", json!({"id": "accept", "label": "Accept"}))).unwrap();
    let evs = wait_for(&d, "message.out", |e| e.iter().any(|e| e.kind == "message.out")).await;
    let got = sent.lock().unwrap().clone();
    eprintln!("sent: {got:?}");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["chat_id"], 7);
    if !real() { assert_eq!(got[0]["text"], "Sure, I can build it this week."); }
    let done = evs.iter().find(|e| e.kind == "hand.done").unwrap();
    assert_eq!(done.body["ok"], true);
    assert_eq!(done.body["action"]["by"], "mind");

    // 4. The successful hand.done and the message.out echo do not wake the mind again.
    tokio::time::sleep(Duration::from_millis(if real() { 5000 } else { 1500 })).await;
    assert_eq!(wakes(&d), 2, "one wake for the message, one for the choice");
    assert_eq!(sent.lock().unwrap().len(), 1);
    child.kill().await.unwrap();
    let _ = std::fs::remove_dir_all(&d);
}
