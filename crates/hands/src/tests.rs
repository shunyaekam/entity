use super::*;
use axum::extract::Path;
use axum::routing::post;
use axum::{Json, Router};
use std::sync::{Arc, Mutex};

fn hands(api: &str, osascript: &str) -> Hands {
    Hands::with("n1", vec![
        Box::new(Shell { default_timeout: Duration::from_secs(5) }),
        Box::new(MessageOut { telegram_api: api.into(), telegram_token: Some("T:K".into()), osascript: osascript.into(), data: None }),
        Box::new(Open { program: "true".into() }),
    ])
}

async fn drain(rx: &mut tokio::sync::mpsc::Receiver<Event>) -> Vec<Event> {
    let mut v = vec![];
    while let Ok(e) = rx.try_recv() { v.push(e); }
    v
}

#[tokio::test]
async fn shell_captures_output_and_logs() {
    let h = hands("http://unused", "echo");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let r = h.act(json!({"hand":"shell","cmd":"echo out; echo err >&2; exit 3"}), &tx).await.unwrap();
    assert_eq!(r["code"], 3);
    assert_eq!(r["stdout"], "out\n");
    assert_eq!(r["stderr"], "err\n");
    let evs = drain(&mut rx).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].kind, "hand.done");
    assert_eq!(evs[0].source, "hands.shell");
    assert_eq!(evs[0].body["ok"], true);
}

#[tokio::test]
async fn shell_times_out() {
    let h = hands("http://unused", "echo");
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let t = Instant::now();
    let r = h.act(json!({"hand":"shell","cmd":"sleep 10","timeout_s":0.2}), &tx).await.unwrap();
    assert_eq!(r["timed_out"], true);
    assert!(t.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn telegram_send_is_an_event() {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let s = seen.clone();
    let app = Router::new().route("/{bot}/sendMessage", post(move |Path(bot): Path<String>, Json(b): Json<Value>| {
        let s = s.clone();
        async move {
            s.lock().unwrap().push((bot, b));
            Json(json!({"ok": true, "result": {"message_id": 77}}))
        }
    }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let h = hands(&api, "echo");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let r = h.act(json!({"hand":"message.out","via":"telegram","chat":42,"text":"hello"}), &tx).await.unwrap();
    assert_eq!(r["message_id"], 77);
    let got = seen.lock().unwrap().clone();
    assert_eq!(got, vec![("botT:K".to_string(), json!({"chat_id": 42, "text": "hello"}))]);
    let evs = drain(&mut rx).await;
    assert_eq!(evs.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["message.out", "hand.done"]);
    assert_eq!(evs[0].body["to"], 42);
    assert_eq!(evs[0].body["text"], "hello");
}

#[tokio::test]
async fn telegram_unconfigured_fails_and_is_logged() {
    let h = Hands::with("n1", vec![Box::new(MessageOut { telegram_api: "http://unused".into(), telegram_token: None, osascript: "echo".into(), data: None })]);
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let e = h.act(json!({"hand":"message.out","chat":1,"text":"x"}), &tx).await.unwrap_err();
    assert!(e.to_string().contains("not configured"));
    let evs = drain(&mut rx).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].body["ok"], false);
}

#[tokio::test]
async fn imessage_passes_text_as_an_argument() {
    // `echo` stands in for osascript, so nothing is sent.
    let h = hands("http://unused", "echo");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    h.act(json!({"hand":"message.out","via":"imessage","to":"+15550001111","text":"say \"hi\""}), &tx).await.unwrap();
    let args = imessage_args("+15550001111", "say \"hi\"");
    assert_eq!(&args[args.len() - 2..], ["+15550001111", "say \"hi\""]);
    assert!(!args.iter().take(args.len() - 2).any(|a| a.contains("+1555")));
    assert_eq!(drain(&mut rx).await[0].body["kind"], "imessage");
}

#[tokio::test]
async fn open_and_unknown() {
    let h = hands("http://unused", "echo");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    assert_eq!(h.act(json!({"hand":"open","target":"https://example.com"}), &tx).await.unwrap()["opened"], "https://example.com");
    let failing = Hands::with("n1", vec![Box::new(Open { program: "false".into() })]);
    assert!(failing.act(json!({"hand":"open","target":"x"}), &tx).await.is_err());
    assert!(h.act(json!({"hand":"fly"}), &tx).await.is_err());
    let evs = drain(&mut rx).await;
    assert_eq!(evs.iter().filter(|e| e.kind == "hand.done").count(), 3);
}

#[tokio::test]
async fn whatsapp_is_queued_for_the_sidecar() {
    let t = tempfile::tempdir().unwrap();
    let h = Hands::new(t.path(), "n1");
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let r = h.act(json!({"hand":"message.out","via":"whatsapp","chat":"1555@s.whatsapp.net","text":"hi"}), &tx).await.unwrap();
    assert_eq!(r["queued"], true);
    let line: Value = serde_json::from_str(std::fs::read_to_string(t.path().join("outbox/whatsapp.jsonl")).unwrap().trim()).unwrap();
    assert_eq!(line["chat"], "1555@s.whatsapp.net");
    assert_eq!(line["text"], "hi");
    // Only hand.done now; the sidecar logs message.out once it is really sent.
    assert_eq!(drain(&mut rx).await.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["hand.done"]);
}

#[test]
fn secrets_are_read_from_the_data_dir() {
    let t = tempfile::tempdir().unwrap();
    assert!(MessageOut::new(t.path()).telegram_token.is_none());
    std::fs::create_dir_all(t.path().join("secrets")).unwrap();
    std::fs::write(t.path().join("secrets/telegram"), "abc\n").unwrap();
    assert_eq!(MessageOut::new(t.path()).telegram_token.as_deref(), Some("abc"));
    assert_eq!(MessageOut::new(t.path()).telegram_api, "https://api.telegram.org");
    std::fs::write(t.path().join("secrets/telegram_api"), "http://127.0.0.1:1/\n").unwrap();
    assert_eq!(MessageOut::new(t.path()).telegram_api, "http://127.0.0.1:1");
}
