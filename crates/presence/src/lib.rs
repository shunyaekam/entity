//! Presence: reaching the user. For now, push to the phone through ntfy.
//!
//! Secret `ntfy`: first line is the topic URL (`https://ntfy.sh/<long-random-topic>`
//! or a self-hosted `https://ntfy.backdesk.example/entity`); an optional second line is
//! an access token, sent as `Authorization: Bearer <token>`.
use std::path::Path;
use std::time::Duration;

/// How much a notification should interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Worth knowing; no sound or vibration (ntfy priority 2, "low").
    Info,
    /// Something waits on you (ntfy priority 4, "high").
    NeedsYou,
    /// Act now; breaks through (ntfy priority 5, "max").
    Urgent,
}

impl Level {
    pub fn priority(self) -> u8 {
        match self { Level::Info => 2, Level::NeedsYou => 4, Level::Urgent => 5 }
    }
    pub fn tag(self) -> &'static str {
        match self { Level::Info => "information_source", Level::NeedsYou => "raised_hand", Level::Urgent => "rotating_light" }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().replace(['_', ' '], "-").as_str() {
            "info" => Some(Level::Info),
            "needs-you" | "needs" => Some(Level::NeedsYou),
            "urgent" => Some(Level::Urgent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Note<'a> {
    pub title: Option<&'a str>,
    pub message: &'a str,
    /// Opened when the notification is tapped.
    pub click: Option<&'a str>,
}

pub struct Ntfy {
    pub url: Option<String>,
    pub token: Option<String>,
}

impl Ntfy {
    pub fn from_data(data: &Path) -> Self {
        let s = std::fs::read_to_string(data.join("secrets").join("ntfy")).unwrap_or_default();
        let mut lines = s.lines().map(str::trim).filter(|l| !l.is_empty());
        Self { url: lines.next().map(String::from), token: lines.next().map(String::from) }
    }

    pub fn configured(&self) -> bool { self.url.is_some() }

    /// Push one notification. Returns Ok(false), after logging, when ntfy is not configured.
    pub async fn notify(&self, level: Level, note: &Note<'_>) -> anyhow::Result<bool> {
        let Some(url) = &self.url else {
            eprintln!("presence: ntfy not configured: put the topic URL in <data>/secrets/ntfy");
            return Ok(false);
        };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
        let mut req = http.post(url)
            .header("Priority", level.priority().to_string())
            .header("Tags", level.tag())
            .body(note.message.to_string());
        // Header values must be ASCII-safe; ntfy decodes RFC 2047 "=?UTF-8?B?...?=" titles.
        if let Some(t) = note.title { req = req.header("Title", header_text(t)); }
        if let Some(c) = note.click { req = req.header("Click", c); }
        if let Some(tok) = &self.token { req = req.bearer_auth(tok); }
        let res = req.send().await?;
        anyhow::ensure!(res.status().is_success(), "ntfy: {} {}", res.status(), res.text().await.unwrap_or_default());
        Ok(true)
    }
}

/// Plain ASCII passes through; anything else is RFC 2047 base64-encoded.
fn header_text(s: &str) -> String {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) { return s.into(); }
    format!("=?UTF-8?B?{}?=", base64(s.as_bytes()))
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    type Seen = Arc<Mutex<Vec<(HeaderMap, String)>>>;

    async fn mock() -> (String, Seen) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let app = Router::new().route("/entity-test", post(move |h: HeaderMap, body: String| {
            let s = s.clone();
            async move { s.lock().unwrap().push((h, body)); "{}" }
        }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/entity-test", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (url, seen)
    }

    #[tokio::test]
    async fn posts_with_priority_title_and_token() {
        let (url, seen) = mock().await;
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("secrets")).unwrap();
        std::fs::write(t.path().join("secrets/ntfy"), format!("{url}\ntk_secret\n")).unwrap();
        let n = Ntfy::from_data(t.path());
        let sent = n.notify(Level::NeedsYou, &Note { title: Some("Server"), message: "Pick a plan", click: Some("https://x.test/") }).await.unwrap();
        assert!(sent);
        n.notify(Level::Urgent, &Note { title: Some("Café"), message: "now", click: None }).await.unwrap();
        let got = seen.lock().unwrap();
        assert_eq!(got.len(), 2);
        let (h, body) = &got[0];
        assert_eq!(body, "Pick a plan");
        assert_eq!(h["priority"], "4");
        assert_eq!(h["title"], "Server");
        assert_eq!(h["click"], "https://x.test/");
        assert_eq!(h["authorization"], "Bearer tk_secret");
        assert_eq!(got[1].0["priority"], "5");
        assert_eq!(got[1].0["title"], "=?UTF-8?B?Q2Fmw6k=?=");
    }

    #[tokio::test]
    async fn unconfigured_is_not_an_error() {
        let t = tempfile::tempdir().unwrap();
        let n = Ntfy::from_data(t.path());
        assert!(!n.configured());
        assert!(!n.notify(Level::Info, &Note { message: "x", ..Default::default() }).await.unwrap());
    }

    #[test]
    fn levels() {
        assert_eq!(Level::parse("needs-you"), Some(Level::NeedsYou));
        assert_eq!(Level::parse("Urgent"), Some(Level::Urgent));
        assert_eq!(Level::parse("loud"), None);
        assert_eq!(Level::Info.priority(), 2);
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }
}
