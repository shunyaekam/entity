//! Telegram: Bot API long polling (`getUpdates`) into `message.in`.
//!
//! Secrets: `telegram` holds the bot token from @BotFather.
//! `telegram_allow` holds the user ids allowed to talk to entity (whitespace separated).
//! It is required: without it the sense refuses to run, because anyone who finds the bot
//! would reach a system that can run shell commands. `entity setup telegram` writes both.
//! Optional `telegram_api` overrides the Bot API base URL (a local Bot API server, or a mock).
//! Media are downloaded into `<data>/inbox/` and referenced by BLAKE3 hash.
use crate::{log, Ctx, Sense};
use entity_proto::Event;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc::Sender;

pub const API: &str = "https://api.telegram.org";

pub struct Telegram {
    pub ctx: Ctx,
    /// Base URL of the Bot API (a mock in tests).
    pub api: String,
    pub token: Option<String>,
    /// Long poll seconds passed to getUpdates.
    pub wait: u64,
    pub allow: Option<Vec<i64>>,
}

impl Telegram {
    pub fn new(ctx: Ctx) -> Self {
        let token = ctx.secret("telegram");
        let allow = ctx.secret("telegram_allow")
            .map(|s| s.split_whitespace().filter_map(|x| x.parse().ok()).collect::<Vec<i64>>())
            .filter(|v| !v.is_empty());
        let api = ctx.secret("telegram_api").map(|s| s.trim_end_matches('/').to_string()).unwrap_or_else(|| API.into());
        Self { ctx, api, token, wait: 50, allow }
    }

    fn url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.api, self.token.as_deref().unwrap_or_default())
    }

    /// One getUpdates round. Advances `offset` past every update seen.
    pub async fn poll(&self, http: &reqwest::Client, offset: &mut i64) -> anyhow::Result<Vec<Event>> {
        let res: Value = http.get(self.url("getUpdates"))
            .query(&[("offset", offset.to_string()), ("timeout", self.wait.to_string()), ("allowed_updates", r#"["message"]"#.into())])
            .send().await?.json().await?;
        anyhow::ensure!(res["ok"] == true, "getUpdates: {}", res["description"].as_str().unwrap_or("not ok"));
        let mut out = vec![];
        for u in res["result"].as_array().into_iter().flatten() {
            if let Some(id) = u["update_id"].as_i64() {
                *offset = (*offset).max(id + 1);
            }
            let Some(m) = u.get("message") else { continue };
            let from_id = m["from"]["id"].as_i64().unwrap_or_default();
            if let Some(allow) = &self.allow {
                if !allow.contains(&from_id) {
                    log("telegram", format!("ignored a message from {from_id} (not in secrets/telegram_allow)"));
                    continue;
                }
            }
            out.push(self.to_event(http, m).await);
        }
        Ok(out)
    }

    async fn to_event(&self, http: &reqwest::Client, m: &Value) -> Event {
        let f = &m["from"];
        let name = [f["first_name"].as_str(), f["last_name"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let mut media = vec![];
        for (kind, file) in media_of(m) {
            match self.download(http, &file).await {
                Ok((hash, size, name)) => media.push(json!({"kind": kind, "hash": hash, "size": size, "name": name,
                    "mime": file["mime_type"].as_str()})),
                Err(e) => log("telegram", format!("could not fetch {kind}: {e}")),
            }
        }
        let body = json!({
            "kind": "telegram",
            "from": {"id": f["id"], "name": name, "username": f["username"]},
            "chat": {"id": m["chat"]["id"], "type": m["chat"]["type"], "title": m["chat"]["title"]},
            "text": m["text"].as_str().or(m["caption"].as_str()).unwrap_or_default(),
            "media": media,
            "message_id": m["message_id"],
            "date": m["date"],
        });
        self.ctx.event("senses.telegram", "message.in", body)
    }

    /// getFile, then download it into the inbox. Returns (hash, size, file name).
    async fn download(&self, http: &reqwest::Client, file: &Value) -> anyhow::Result<(String, usize, String)> {
        let id = file["file_id"].as_str().ok_or_else(|| anyhow::anyhow!("no file_id"))?;
        let res: Value = http.get(self.url("getFile")).query(&[("file_id", id)]).send().await?.json().await?;
        let path = res["result"]["file_path"].as_str().ok_or_else(|| anyhow::anyhow!("getFile: {}", res["description"]))?;
        let url = format!("{}/file/bot{}/{path}", self.api, self.token.as_deref().unwrap_or_default());
        let resp = http.get(url).send().await?.error_for_status()?;
        let bytes = resp.bytes().await?;
        let name = file["file_name"].as_str().unwrap_or(path).to_string();
        Ok((self.ctx.store_media(&bytes, &name)?, bytes.len(), name))
    }
}

/// The files attached to a message: (kind, file object). For photos, the largest size.
fn media_of(m: &Value) -> Vec<(&'static str, Value)> {
    let mut v = vec![];
    if let Some(p) = m["photo"].as_array().and_then(|a| a.last()) {
        v.push(("photo", p.clone()));
    }
    for k in ["document", "voice", "audio", "video", "video_note", "animation"] {
        if m[k].is_object() {
            v.push((k, m[k].clone()));
        }
    }
    v
}

#[async_trait::async_trait]
impl Sense for Telegram {
    fn name(&self) -> &'static str { "telegram" }

    async fn run(&self, out: Sender<Event>) {
        if self.token.is_none() {
            log("telegram", "not configured: put the bot token in <data>/secrets/telegram");
            return;
        }
        if self.allow.is_none() {
            log("telegram", "refusing to run without <data>/secrets/telegram_allow (your numeric user id): \
                anyone who finds the bot could reach entity. Run `entity setup telegram`.");
            return;
        }
        let http = crate::http(Duration::from_secs(self.wait + 20));
        let mut offset: i64 = self.ctx.load_state("telegram.offset").and_then(|s| s.parse().ok()).unwrap_or(0);
        let mut backoff = 1;
        log("telegram", "polling");
        loop {
            match self.poll(&http, &mut offset).await {
                Ok(evs) => {
                    backoff = 1;
                    self.ctx.save_state("telegram.offset", &offset.to_string());
                    for e in evs {
                        if out.send(e).await.is_err() { return; }
                    }
                }
                Err(e) => {
                    log("telegram", format!("{e}; retrying in {backoff}s"));
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    backoff = (backoff * 2).min(60);
                }
            }
            if out.is_closed() { return; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, Query};
    use axum::routing::get;
    use axum::{Json, Router};
    use std::collections::HashMap;

    async fn mock() -> String {
        let app = Router::new()
            .route("/{bot}/getUpdates", get(|Path(bot): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(bot, "botTEST:TOKEN");
                let offset: i64 = q["offset"].parse().unwrap();
                let updates = if offset <= 10 {
                    json!([
                        {"update_id": 10, "message": {"message_id": 1, "date": 1, "from": {"id": 7, "first_name": "Ada", "last_name": "L"},
                            "chat": {"id": 7, "type": "private"}, "text": "hello entity"}},
                        {"update_id": 11, "message": {"message_id": 2, "date": 2, "from": {"id": 7, "first_name": "Ada"},
                            "chat": {"id": 7, "type": "private"}, "caption": "look",
                            "photo": [{"file_id": "small"}, {"file_id": "big"}]}},
                        {"update_id": 12, "message": {"message_id": 3, "date": 3, "from": {"id": 666, "first_name": "Eve"},
                            "chat": {"id": 666, "type": "private"}, "text": "let me in"}},
                    ])
                } else { json!([]) };
                Json(json!({"ok": true, "result": updates}))
            }))
            .route("/{bot}/getFile", get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["file_id"], "big");
                Json(json!({"ok": true, "result": {"file_id": "big", "file_path": "photos/file_9.jpg"}}))
            }))
            .route("/file/{bot}/photos/file_9.jpg", get(|| async { b"JPEGBYTES".to_vec() }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn polls_messages_and_media() {
        let t = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(t.path(), "n1");
        let tg = Telegram { ctx, api: mock().await, token: Some("TEST:TOKEN".into()), wait: 0, allow: Some(vec![7]) };
        let http = crate::http(Duration::from_secs(5));
        let mut offset = 0;
        let evs = tg.poll(&http, &mut offset).await.unwrap();
        assert_eq!(offset, 13);
        assert_eq!(evs.len(), 2, "the sender not in the allow list is dropped");
        assert_eq!(evs[0].kind, "message.in");
        assert_eq!(evs[0].source, "senses.telegram");
        assert_eq!(evs[0].body["text"], "hello entity");
        assert_eq!(evs[0].body["from"]["name"], "Ada L");
        assert_eq!(evs[0].body["chat"]["id"], 7);
        assert_eq!(evs[1].body["text"], "look");
        let hash = entity_proto::hash_bytes(b"JPEGBYTES");
        assert_eq!(evs[1].body["media"][0]["hash"], hash.as_str());
        assert_eq!(evs[1].body["media"][0]["kind"], "photo");
        let saved = t.path().join("inbox").join(format!("{}.jpg", &hash[3..]));
        assert_eq!(std::fs::read(saved).unwrap(), b"JPEGBYTES");
        assert!(tg.poll(&http, &mut offset).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn run_sends_events_and_saves_offset() {
        let t = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(t.path(), "n1");
        let tg = Telegram { ctx: ctx.clone(), api: mock().await, token: Some("TEST:TOKEN".into()), wait: 0, allow: Some(vec![7, 666]) };
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let task = tokio::spawn(async move { tg.run(tx).await });
        let mut got = vec![];
        for _ in 0..3 { got.push(rx.recv().await.unwrap()); }
        assert_eq!(got[2].body["from"]["id"], 666);
        drop(rx);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        assert_eq!(ctx.load_state("telegram.offset").as_deref(), Some("13"));
    }

    #[tokio::test]
    async fn unconfigured_returns() {
        let t = tempfile::tempdir().unwrap();
        let tg = Telegram::new(Ctx::new(t.path(), "n1"));
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        tokio::time::timeout(Duration::from_secs(1), tg.run(tx)).await.unwrap();
    }

    #[tokio::test]
    async fn refuses_without_allow_list() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("secrets")).unwrap();
        std::fs::write(t.path().join("secrets/telegram"), "TEST:TOKEN").unwrap();
        // The API points nowhere: if the sense polled, it would retry forever and time out.
        std::fs::write(t.path().join("secrets/telegram_api"), "http://127.0.0.1:9/").unwrap();
        let tg = Telegram::new(Ctx::new(t.path(), "n1"));
        assert_eq!(tg.api, "http://127.0.0.1:9");
        assert!(tg.allow.is_none());
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        tokio::time::timeout(Duration::from_secs(1), tg.run(tx)).await.unwrap();
    }
}
