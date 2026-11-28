use super::*;
use entity_engines::Fake;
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
    assert_eq!(a[2], Action::Spawn { brief: "b".into(), model: None });
    assert_eq!(a[4], Action::Now("n".into()));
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
