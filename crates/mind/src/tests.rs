use super::*;
use entity_engines::Fake;
use entity_proto::ThingState;
use std::time::Duration;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("entity-mind-{name}-{}", ulid::Ulid::new()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn parses_actions() {
    let text = "```\n{\"say\":\"hi\"}\n{\"scene\":{\"caption\":\"c\",\"things\":[{\"id\":\"s\",\"label\":\"S\",\"state\":\"working\",\"kind\":\"node\"}]}}\n\
                {\"spawn\":{\"brief\":\"b\"}}\n{\"write\":{\"path\":\"a.md\",\"content\":\"x\"}}\n{\"now\":\"n\"}\n{\"bogus\":1}\n```";
    let a = parse_actions(text);
    assert_eq!(a.len(), 5);
    assert_eq!(a[0], Action::Say("hi".into()));
    assert!(matches!(&a[1], Action::Scene(s) if s.things[0].id == "s"));
    assert_eq!(a[2], Action::Spawn { brief: "b".into(), model: None, node: None });
    assert_eq!(a[4], Action::Now("n".into()));
    assert_eq!(parse_actions("<invoke name=\"spawn\">{\"brief\":\"b\",\"node\":\"n\"}</invoke>"),
               vec![Action::Spawn { brief: "b".into(), model: None, node: Some("n".into()) }]);
    assert_eq!(parse_actions("just words"), vec![Action::Say("just words".into())]);
    assert!(parse_actions("  ").is_empty());
}

#[test]
fn filters_noise() {
    let ev = |src: &str, kind: &str, body: Value| Event::new("n", src, kind, body);
    assert!(wakes(&ev("you", "you.said", json!({"text":"hi"}))));
    assert!(wakes(&ev("agent.a1", "agent.done", json!({}))));
    assert!(!wakes(&ev("mind", "mind.said", json!({"text":"hi"}))));
    assert!(!wakes(&ev("you", "you.said", json!({"text":" "}))));
    assert!(!wakes(&ev("kernel", "clock.tick", json!({}))));
}

#[test]
fn paths_stay_inside() {
    let root = Path::new("/d");
    assert!(inside(root, "notes/a.md").is_some());
    assert!(inside(root, "../x").is_none());
    assert!(inside(root, "/etc/passwd").is_none());
}

async fn wait_for(k: &Kernel, pred: impl Fn(&[Event]) -> bool) -> Vec<Event> {
    for _ in 0..200 {
        let evs = k.events();
        if pred(&evs) { return evs; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out; log: {:#?}", k.events().iter().map(|e| (&e.kind, &e.body)).collect::<Vec<_>>());
}

fn said(evs: &[Event], text: &str) -> bool { evs.iter().any(|e| e.kind == "mind.said" && e.body["text"] == text) }

#[tokio::test]
async fn say_spawn_done_loop() {
    let d = tmp("loop");
    let k = Kernel::open(&d, "n1").unwrap();
    let think = Fake::new(|t: &Task| {
        let ctx: String = t.context.iter().map(|p| p.text.clone()).collect();
        assert_eq!(t.context[0].name, "rules"); // stable first
        Ok(if ctx.contains("\"kind\":\"agent.done\"") { r#"{"say":"done"}"#.into() }
           else { "{\"say\":\"on it\"}\n{\"spawn\":{\"brief\":\"write hello.txt\"}}\n{\"now\":\"waiting on worker\"}".into() })
    });
    let worker = Fake::new(|t: &Task| { assert!(!t.tools.is_empty()); Ok("wrote hello.txt".into()) });
    let pick: Picker = Arc::new(move |_m: &str| worker.clone() as Arc<dyn Engine>);
    let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();
    tokio::spawn(mind.clone().run());
    tokio::time::sleep(Duration::from_millis(20)).await;
    k.emit(k.event("you", "you.said", json!({"text":"spawn a worker that writes hello.txt"}))).unwrap();

    let evs = wait_for(&k, |e| said(e, "done")).await;
    assert!(said(&evs, "on it"));
    let done = evs.iter().find(|e| e.kind == "agent.done").unwrap();
    let id = done.body["id"].as_str().unwrap();
    assert_eq!(done.body["result"], "wrote hello.txt");
    let lines: Vec<TranscriptLine> = entity_kernel::read_jsonl(&entity_kernel::transcript_path(&d, id));
    assert_eq!(lines.first().unwrap().r#type, LineType::Spawn);
    assert_eq!(lines.last().unwrap().r#type, LineType::Done);
    assert_eq!(lines[0].parent.as_deref(), Some("mind"));
    assert!(entity_kernel::transcript_path(&d, "mind").exists());
    assert_eq!(std::fs::read_to_string(d.join("now.md")).unwrap(), "waiting on worker");
    assert_eq!(k.agent(id).unwrap().state, AgentState::Done);
}

#[tokio::test]
async fn agents_spawn_agents_and_failures_are_events() {
    let d = tmp("nested");
    let k = Kernel::open(&d, "n1").unwrap();
    let think = Fake::new(|_: &Task| Ok(String::new()));
    let worker = Fake::new(|t: &Task| match t.brief.as_str() {
        "parent job" => Ok("{\"spawn\":{\"brief\":\"child job\"}}".into()),
        "child job" => Ok("child ok".into()),
        _ => Err(EngineError::Limited { engine: "fake".into(), message: "usage limit".into(), resets_at: None }),
    });
    let pick: Picker = Arc::new(move |_m: &str| worker.clone() as Arc<dyn Engine>);
    let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();
    let parent = mind.spawn("parent job", None, "mind");
    mind.spawn("limited job", None, "mind");
    let evs = wait_for(&k, |e| e.iter().filter(|e| e.kind == "agent.done").count() == 3).await;
    let child = evs.iter().find(|e| e.kind == "agent.done" && e.body["result"] == "child ok").unwrap();
    assert_eq!(child.body["parent"], parent.as_str());
    assert!(evs.iter().any(|e| e.kind == "agent.done" && e.body["limited"] == true));
    assert_eq!(k.children(&parent).len(), 1);
}

#[tokio::test]
async fn write_action_stays_in_data() {
    let d = tmp("write");
    let k = Kernel::open(&d, "n1").unwrap();
    let f = Fake::new(|_: &Task| Ok(String::new()));
    let mind = Mind::new(k.clone(), f.clone(), Arc::new(move |_: &str| f.clone() as Arc<dyn Engine>), "fake").unwrap();
    mind.act(Action::Write { path: "notes/a.md".into(), content: "x".into() }, "mind");
    mind.act(Action::Write { path: "../escape.md".into(), content: "x".into() }, "mind");
    assert_eq!(std::fs::read_to_string(d.join("notes/a.md")).unwrap(), "x");
    assert!(!d.parent().unwrap().join("escape.md").exists());
    assert!(k.events().iter().any(|e| e.kind == "mind.failed"));
}

fn scenes(evs: &[Event]) -> Vec<Scene> {
    evs.iter().filter(|e| e.kind == "scene.set").filter_map(|e| serde_json::from_value(e.body.clone()).ok()).collect()
}

fn idle_mind(k: &Arc<Kernel>) -> Arc<Mind> {
    let f = Fake::new(|_: &Task| Ok(String::new()));
    Mind::new(k.clone(), f.clone(), Arc::new(move |_: &str| f.clone() as Arc<dyn Engine>), "fake").unwrap()
}

#[tokio::test]
async fn spawn_on_node_marks_working_then_done() {
    let d = tmp("node");
    let k = Kernel::open(&d, "n1").unwrap();
    let think = Fake::new(|_: &Task| Ok(String::new()));
    let worker = Fake::new(|t: &Task| if t.brief == "fail" { Err(EngineError::Failed { engine: "f".into(), message: "x".into() }) } else { Ok("ok".into()) });
    let pick: Picker = Arc::new(move |_m: &str| worker.clone() as Arc<dyn Engine>);
    let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();
    let scene: Scene = serde_json::from_value(json!({"caption":"I'll build it.","things":[
        {"id":"server","label":"Server","state":"idle","kind":"node","icon":"server"},
        {"id":"mail","label":"Mail","state":"idle","kind":"node"}],"edges":[["server","mail"]]})).unwrap();
    mind.act(Action::Scene(scene), "mind");
    assert_eq!(mind.scene().status, None); // nothing active, no status
    mind.act(Action::Spawn { brief: "build".into(), model: None, node: Some("server".into()) }, "mind");
    mind.act(Action::Spawn { brief: "fail".into(), model: None, node: Some("mail".into()) }, "mind");
    let evs = wait_for(&k, |e| e.iter().filter(|e| e.kind == "agent.done").count() == 2).await;
    let ss = scenes(&evs);
    assert!(ss.iter().any(|s| s.things[0].state == ThingState::Working && s.status.as_deref().is_some_and(|x| x.contains("working"))));
    let last = mind.scene();
    assert_eq!(last.things[0].state, ThingState::Done);
    assert_eq!(last.things[1].state, ThingState::Needs);
    assert_eq!(last.things[0].icon.as_deref(), Some("server"));
    assert_eq!(last.status.as_deref(), Some("1 thing needs you"));
    assert_eq!(scenes(&k.events()).last(), Some(&last));
}

#[tokio::test]
async fn bridge_maps_shell_messages() {
    let d = tmp("bridge");
    let k = Kernel::open(&d, "n1").unwrap();
    let mind = idle_mind(&k);
    mind.act(Action::Scene(serde_json::from_value(json!({"choices":[{"id":"ok","label":"Build it"}]})).unwrap()), "mind");
    let ev = bridge::inbound(&mind, &json!({"said":"hi"})).unwrap();
    assert_eq!((ev.kind.as_str(), &ev.body["text"]), ("you.said", &json!("hi")));
    assert!(wakes(&ev));
    let ev = bridge::inbound(&mind, &json!({"choice":{"id":"ok"}})).unwrap();
    assert_eq!((ev.kind.as_str(), &ev.body["label"]), ("you.chose", &json!("Build it")));
    assert!(wakes(&ev));
    assert_eq!(bridge::inbound(&mind, &json!({"touch":{"thing":"point"}})).unwrap().kind, "you.touched");
    assert!(bridge::inbound(&mind, &json!({"said":"  "})).is_none());
    assert!(bridge::inbound(&mind, &json!({"other":1})).is_none());
    // `working` without an agent behind it is not shown
    mind.act(Action::Scene(serde_json::from_value(json!({"things":[{"id":"x","label":"X","state":"working","kind":"node"}]})).unwrap()), "mind");
    assert_eq!((mind.scene().things[0].state, mind.scene().status), (ThingState::Idle, None));
    mind.act(Action::Scene(serde_json::from_value(json!({"choices":[{"id":"ok","label":"Build it"}]})).unwrap()), "mind");
    // a restarted mind picks up the last scene
    assert_eq!(idle_mind(&k).scene().choices[0].label, "Build it");
}

#[test]
fn gestures_reach_the_mind_with_their_hand_patch() {
    let d = tempfile::tempdir().unwrap();
    let k = Kernel::open(d.path(), "n1").unwrap();
    let mind = idle_mind(&k);
    mind.act(Action::Scene(serde_json::from_value(json!({"caption":"Two things.","things":[{"id":"ravi","label":"Ravi","kind":"person","state":"needs"},{"id":"bill","label":"Bill","kind":"mail"}]})).unwrap()), "mind");
    // a tap: logged with its patch, wakes the mind, and the mind's scene takes the patch
    let tap = bridge::inbound(&mind, &json!({"touch":{"thing":"ravi","gesture":"tap","patch":{"things":[{"id":"ravi","open":true,"state":"done","label":"X"}],"caption":"hijack"}}})).unwrap();
    assert_eq!(tap.body["gesture"], "tap");
    assert_eq!(tap.body["patch"], json!({"things":[{"id":"ravi","open":true}]}), "only hand fields survive");
    assert!(wakes(&tap));
    mind.hand(&tap);
    k.emit(tap).unwrap();
    assert_eq!(mind.scene().things[0].open, Some(true));
    assert_eq!(mind.scene().things[0].state, ThingState::Needs, "a gesture never changes what a thing is");
    // a drag is quiet: shown and logged, no model call
    let drag = bridge::inbound(&mind, &json!({"touch":{"thing":"bill","gesture":"drag","quiet":true,"patch":{"things":[{"id":"bill","at":[0.2,0.8]}]}}})).unwrap();
    assert!(!wakes(&drag));
    mind.hand(&drag);
    k.emit(drag).unwrap();
    // the mind's next scene leaves the hand fields out: they stay (mind wins only where it sets them)
    mind.act(Action::Scene(serde_json::from_value(json!({"caption":"Building it.","things":[{"id":"ravi","label":"Ravi","kind":"person","open":false},{"id":"bill","label":"Bill","kind":"mail"}]})).unwrap()), "mind");
    let s = mind.scene();
    assert_eq!((s.things[0].open, s.things[1].at.clone()), (None, Some(vec![0.2, 0.8])));
    // a restarted mind replays the hand patches after the last scene
    let drag2 = bridge::inbound(&mind, &json!({"touch":{"thing":"bill","gesture":"throw","quiet":true,"patch":{"things":[{"id":"bill","z":-3.0}]}}})).unwrap();
    k.emit(drag2).unwrap();
    assert_eq!(idle_mind(&k).scene().things[1].z, Some(-3.0));
}

#[tokio::test]
async fn view_patch_updates_scene_and_survives_restart() {
    let d = tmp("view");
    let k = Kernel::open(&d, "n1").unwrap();
    let mind = idle_mind(&k);
    // the model writes the view inline, one JSON line; then patches its body
    let text = r#"{"scene":{"caption":"Here's your week.","things":[{"id":"sleep","label":"Sleep","kind":"view","size":[360,200],"body":"<svg><rect width=\"10\" height=\"20\"/></svg>"}]}}
{"patch":{"things":[{"id":"sleep","body":"<svg><rect width=\"10\" height=\"40\"/></svg>"}]}}"#;
    let acts = parse_actions(text);
    assert!(matches!(&acts[1], Action::Patch(p) if p.things[0].id == "sleep"));
    for a in acts { mind.act(a, "mind"); }
    let s = mind.scene();
    assert_eq!(s.things[0].kind, "view");
    assert!(s.things[0].body.as_deref().unwrap().contains("40"));
    assert_eq!(s.caption.as_deref(), Some("Here's your week."));
    let p = k.events().into_iter().find(|e| e.kind == "scene.patch").unwrap();
    assert!(!wakes(&p));
    assert!(p.body.get("caption").is_none()); // only what changed is logged
    // a restarted mind replays the patch onto the last scene
    assert_eq!(idle_mind(&k).scene(), s);
}

/// An engine that is not ready for its first `n` checks.
struct NotYet { left: std::sync::atomic::AtomicUsize, checks: std::sync::atomic::AtomicUsize }
impl Engine for NotYet {
    fn name(&self) -> String { "notyet".into() }
    fn run(&self, task: entity_engines::Task) -> entity_engines::Run { Fake::new(|_| Ok(String::new())).run(task) }
    fn ready(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering::SeqCst;
        self.checks.fetch_add(1, SeqCst);
        if self.left.load(SeqCst) == 0 { return Ok(()); }
        self.left.fetch_sub(1, SeqCst);
        Err("claude is not logged in".into())
    }
}

#[tokio::test]
async fn waits_for_login_without_crashing() {
    use std::sync::atomic::Ordering::SeqCst;
    let k = Kernel::open(tmp("ready"), "n").unwrap();
    let e = Arc::new(NotYet { left: 3.into(), checks: 0.into() });
    let ms = Duration::from_millis;
    tokio::time::timeout(Duration::from_secs(5), wait_ready(&k, e.clone(), &[ms(1), ms(5)])).await.expect("gave up waiting");
    assert_eq!(e.checks.load(SeqCst), 4);
    let failed: Vec<_> = k.events().into_iter().filter(|e| e.kind == "mind.failed").collect();
    assert_eq!(failed.len(), 1, "the wait is logged once, not every check");
    assert!(failed[0].body["error"].as_str().unwrap().contains("not logged in"));
    // ready from the start: no event at all
    let k2 = Kernel::open(tmp("ready2"), "n").unwrap();
    wait_ready(&k2, Fake::new(|_| Ok(String::new())), &[ms(1)]).await;
    assert!(k2.events().is_empty());
}

#[test]
fn connector_health_wakes_only_when_the_owner_must_act() {
    let h = |state: &str| Event::new("n", "connectors", "connector.health", serde_json::json!({"connector": "takeout", "state": state}));
    assert!(!crate::wakes(&h("ok")) && !crate::wakes(&h("failing")));
    assert!(crate::wakes(&h("auth_needed")) && crate::wakes(&h("broken")));
    // Routine background import.done syncs must stay silent and never waste a mind turn.
    assert!(!crate::wakes(&Event::new("n", "connectors", "import.done", serde_json::json!({"count": 3}))));
}

#[test]
fn bridge_handles_remote_node_continue_and_voice_metadata() {
    let d = tempfile::tempdir().unwrap();
    let k = Kernel::open(d.path(), "backdesk").unwrap();
    let mind = idle_mind(&k);
    // continue → session.continue (quiet for mind, handled by sessions body part)
    let ev = bridge::inbound_for(&mind, &json!({"continue": {"session": "claude:abc", "engine": "codex,agy", "text": "keep going", "node": "backdesk", "native": true}}), Some("ipad-pro")).unwrap();
    assert_eq!(ev.kind, "session.continue");
    assert_eq!(ev.source, "node.ipad-pro");
    assert_eq!(ev.body["session"], "claude:abc");
    assert_eq!(ev.body["engine"], "codex,agy");
    assert_eq!(ev.body["native"], true);
    assert!(!wakes(&ev));
    // rich voice said with barge-in + heard
    let ev = bridge::inbound_for(&mind, &json!({"said": {"text": "stop that", "audio_ms": 640, "latency_ms": 190, "barge_in": true, "heard": "Building the server."}}), Some("iphone")).unwrap();
    assert_eq!(ev.kind, "you.said");
    assert_eq!(ev.source, "node.iphone");
    assert_eq!(ev.body["barge_in"], true);
    assert_eq!(ev.body["heard"], "Building the server.");
    assert!(wakes(&ev));
    // hush → face.hush
    let ev = bridge::inbound_for(&mind, &json!({"hush": true}), Some("iphone")).unwrap();
    assert_eq!(ev.kind, "face.hush");
    // bad node name falls back to "shell"
    let ev = bridge::inbound_for(&mind, &json!({"said": "hi"}), Some("../bad")).unwrap();
    assert_eq!(ev.source, "shell");
}

#[tokio::test]
async fn malformed_action_lines_emit_mind_failed() {
    let d = tmp("malformed");
    let k = Kernel::open(&d, "n1").unwrap();
    let think = Fake::new(|_: &Task| {
        Ok("{\"say\":\"still works\"}\n{\"scene\":{\"things\":[{\"id\":\"broken\"}]}}\n{\"bogus\":1}\n<invoke name=\"spawn\">not-json</invoke>".into())
    });
    let pick: Picker = Arc::new(|_: &str| Fake::new(|_: &Task| Ok(String::new())));
    let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();
    let ev = k.event("you", "you.said", json!({"text": "hi"}));
    mind.handle(&ev).await;
    let evs = k.events();
    assert!(said(&evs, "still works"), "valid sibling action still runs");
    let failed: Vec<_> = evs.iter().filter(|e| e.kind == "mind.failed").collect();
    assert_eq!(failed.len(), 3, "every malformed action/invoke line emits mind.failed");
    assert!(failed[0].body["error"].as_str().unwrap().contains("dropped malformed action line"));
    assert!(failed[2].body["error"].as_str().unwrap().contains("dropped malformed invoke line"));

    // A reply containing ONLY malformed JSON should not be spoken verbatim as Say.
    let (acts, dropped) = parse_actions_checked("{\"scene\":\"bad\"}");
    assert!(acts.is_empty());
    assert_eq!(dropped.len(), 1);
}

#[tokio::test]
async fn bridge_bearer_token_rejects_unauth_and_accepts_valid() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let d = tmp("bridge-auth");
    let k = Kernel::open(&d, "backdesk").unwrap();
    let mind = idle_mind(&k);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(bridge::serve_on(mind, listener, Some("s3cr3t-tok".into())));

    // 1. Missing token -> rejected (401)
    let err = tokio_tungstenite::connect_async(format!("ws://{addr}")).await.unwrap_err();
    assert!(err.to_string().contains("401"), "expected 401 without token, got {err}");

    // 2. Wrong token -> rejected (401)
    let mut bad = format!("ws://{addr}").into_client_request().unwrap();
    bad.headers_mut().insert("Authorization", "Bearer wrong".parse().unwrap());
    let err = tokio_tungstenite::connect_async(bad).await.unwrap_err();
    assert!(err.to_string().contains("401"), "expected 401 with bad token, got {err}");

    // 3. Valid Bearer header -> accepted
    let mut ok = format!("ws://{addr}").into_client_request().unwrap();
    ok.headers_mut().insert("Authorization", "Bearer s3cr3t-tok".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(ok).await.expect("valid bearer should connect");
    let _ = ws.close(None).await;

    // 4. Valid query token -> accepted
    let (mut ws2, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/?token=s3cr3t-tok"))
        .await.expect("valid query token should connect");
    let _ = ws2.close(None).await;

    // 5. Content-addressed /blob/{hash}: 401 without auth, 200 with valid Bearer, 404 on miss
    let sample = d.join("sample_note.md");
    std::fs::write(&sample, b"# Yang-Mills\nMass gap bound.").unwrap();
    let ix = entity_store::Index::open(&d.join("index.sqlite")).unwrap();
    ix.put(&entity_store::db::Record {
        node: "backdesk".into(),
        path: sample.display().to_string(),
        size: 28,
        mtime: 100,
        hash: "b3:deadbeef01".into(),
        kind: "note".into(),
        arrived: 100,
        time: Some(100),
        source: "icloud".into(),
        made: true,
        text: Some("Yang-Mills mass gap bound".into()),
        ..Default::default()
    }).unwrap();

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn raw_get(addr: std::net::SocketAddr, path: &str, auth: Option<&str>) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        if let Some(a) = auth { req.push_str(&format!("Authorization: Bearer {a}\r\n")); }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    let r_unauth = raw_get(addr, "/blob/b3:deadbeef01", None).await;
    assert!(r_unauth.starts_with("HTTP/1.1 401"), "expected 401, got {r_unauth}");

    let r_ok = raw_get(addr, "/blob/hash:b3:deadbeef01", Some("s3cr3t-tok")).await;
    assert!(r_ok.starts_with("HTTP/1.1 200"), "expected 200, got {r_ok}");
    assert!(r_ok.contains("text/markdown") && r_ok.contains("Mass gap bound."));

    let r_miss = raw_get(addr, "/blob/b3:nope", Some("s3cr3t-tok")).await;
    assert!(r_miss.starts_with("HTTP/1.1 404"), "expected 404, got {r_miss}");
}

#[tokio::test]
async fn context_injects_sessions_memory_and_emits_thinking_lifecycle() {
    let d = tmp("memory-ctx");
    // Seed a mirrored Mac session file + an FTS5 store index entry.
    let mac_dir = d.join("in/mac-live/self/codex/2026");
    std::fs::create_dir_all(&mac_dir).unwrap();
    std::fs::write(
        mac_dir.join("2026-11-30 Lattice gauge simulation ~abc123.md"),
        "# Lattice Gauge\nWorking on SU(3) Wilson loop mass gap test.\n",
    ).unwrap();
    let ix = entity_store::Index::open(&d.join("index.sqlite")).unwrap();
    ix.put(&entity_store::db::Record {
        node: "backdesk".into(),
        path: "self/icloud/notes/2026/redshift.md".into(),
        size: 64,
        mtime: 100,
        hash: "h1".into(),
        kind: "note".into(),
        arrived: 100,
        time: Some(100),
        source: "icloud".into(),
        made: true,
        text: Some("Redshift curvature derivation notes for cosmology.".into()),
        ..Default::default()
    }).unwrap();

    let k = Kernel::open(&d, "backdesk").unwrap();
    let seen_parts = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let sp2 = seen_parts.clone();
    let think = Fake::new(move |t: &Task| {
        *sp2.lock().unwrap() = t.context.iter().map(|p| (p.name.clone(), p.text.clone())).collect();
        Ok(r#"{"say":"Got it."}"#.into())
    });
    let pick: Picker = Arc::new(|_: &str| Fake::new(|_: &Task| Ok(String::new())));
    let mind = Mind::new(k.clone(), think, pick, "fake").unwrap();

    let ev = k.event("you", "you.said", json!({"text": "Check my redshift and lattice notes"}));
    mind.handle(&ev).await;

    let parts = seen_parts.lock().unwrap().clone();
    let sess = parts.iter().find(|(n, _)| n == "sessions").expect("<sessions> injected");
    assert!(sess.1.contains("Lattice gauge simulation"));
    let mem = parts.iter().find(|(n, _)| n == "memory").expect("<memory> injected");
    assert!(mem.1.contains("redshift.md") && mem.1.contains("Lattice gauge simulation"));

    let evs = k.events();
    let ev_id = ev.id.to_string();
    assert!(evs.iter().any(|e| e.kind == "mind.thinking" && e.body["for"] == ev_id));
    assert!(evs.iter().any(|e| e.kind == "mind.done" && e.body["for"] == ev_id && e.body["ok"] == true));
    // mind.thinking and mind.done must never wake the mind
    assert!(!wakes(evs.iter().find(|e| e.kind == "mind.thinking").unwrap()));
    assert!(!wakes(evs.iter().find(|e| e.kind == "mind.done").unwrap()));
    // face.hush must never wake the mind
    assert!(!wakes(&k.event("node.ipad", "face.hush", json!({}))));

    // Photo recall injects real photo hashes directly into <memory> without needing a worker
    ix.put(&entity_store::db::Record {
        node: "backdesk".into(),
        path: "/home/u/Media/2026/IMG_0001.jpg".into(),
        size: 1024,
        mtime: 200,
        hash: "q:photo123".into(),
        kind: "photo".into(),
        arrived: 200,
        time: Some(200),
        source: "iphone".into(),
        made: true,
        text: None,
        ..Default::default()
    }).unwrap();
    let mem_photo = memory::recall(&d, "show me a random image from my phone").expect("photo recall");
    assert!(mem_photo.contains("[photo hash:q:photo123]"));

    // Year + doc recall pulls matching 2024 doc directly without spawning a worker
    ix.put(&entity_store::db::Record {
        node: "backdesk".into(),
        path: "/home/u/Documents/Notes/2024-course.txt".into(),
        size: 120,
        mtime: 1715904000,
        hash: "q:doc2024".into(),
        kind: "note".into(),
        arrived: 1715904000,
        time: Some(1715904000), // 2024-05-17
        source: "icloud".into(),
        made: true,
        text: Some("2024 course outline".into()),
        ..Default::default()
    }).unwrap();
    let mem_2024 = memory::recall(&d, "pull up any random document from 2024").expect("2024 doc recall");
    assert!(mem_2024.contains("[note hash:q:doc2024]"));

    // Regression: keyword query with NO kind filter (`kinds.is_empty()`) must never panic
    let _ = memory::recall(&d, "make a 3D model of something");

    // Action::Cancel parses cleanly
    assert_eq!(parse_actions(r#"{"cancel":"all"}"#), vec![Action::Cancel(Some("all".into()))]);
}
