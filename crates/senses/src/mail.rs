//! Mail: IMAP IDLE into `message.in` with `kind: "mail"`.
//!
//! Secret `mail` is JSON:
//! `{"host":"imap.fastmail.com","port":993,"user":"me@x.com","pass":"app-password","folder":"INBOX"}`
//! (`port` defaults to 993, `folder` to INBOX, `tls` to true; set `"tls":false` only for a
//! local bridge such as Proton Bridge). Messages are read with BODY.PEEK, so they stay unread.
use crate::{log, Ctx, Sense};
use async_imap::Session;
use entity_proto::Event;
use futures::TryStreamExt;
use mail_parser::MimeHeaders;
use serde::Deserialize;
use serde_json::json;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::Sender;

/// Bigger messages are reported from their headers only.
const MAX_FULL: u32 = 2 * 1024 * 1024;
const MAX_TEXT: usize = 4000;

#[derive(Debug, Clone, Deserialize)]
pub struct MailConfig {
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    pub user: String,
    pub pass: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub tls: Option<bool>,
}

pub struct Mail {
    pub ctx: Ctx,
    pub config: Option<MailConfig>,
    /// How long one IDLE waits before re-issuing it (servers drop idlers after ~30 min).
    pub idle: Duration,
}

impl Mail {
    pub fn new(ctx: Ctx) -> Self {
        let config = ctx.secret("mail").and_then(|s| match serde_json::from_str(&s) {
            Ok(c) => Some(c),
            Err(e) => { log("mail", format!("secrets/mail is not valid JSON ({e})")); None }
        });
        Self { ctx, config, idle: Duration::from_secs(25 * 60) }
    }

    fn folder(&self) -> String {
        self.config.as_ref().and_then(|c| c.folder.clone()).unwrap_or_else(|| "INBOX".into())
    }

    /// Connect, then watch until the connection fails.
    async fn connect_and_watch(&self, c: &MailConfig, out: &Sender<Event>) -> anyhow::Result<()> {
        let port = c.port.unwrap_or(993);
        let tcp = tokio::net::TcpStream::connect((c.host.as_str(), port)).await?;
        if c.tls.unwrap_or(true) {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let cfg = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
            let name = rustls::pki_types::ServerName::try_from(c.host.clone())?;
            let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await?;
            self.watch(tls, c, out).await
        } else {
            self.watch(tcp, c, out).await
        }
    }

    async fn watch<T>(&self, stream: T, c: &MailConfig, out: &Sender<Event>) -> anyhow::Result<()>
    where T: AsyncRead + AsyncWrite + Unpin + Debug + Send {
        let mut client = async_imap::Client::new(stream);
        client.read_response().await?.ok_or_else(|| anyhow::anyhow!("no greeting"))?;
        let mut session = client.login(&c.user, &c.pass).await.map_err(|(e, _)| anyhow::anyhow!("login failed: {e}"))?;
        let folder = self.folder();
        let mb = session.select(&folder).await?;
        let validity = mb.uid_validity.unwrap_or(0);
        let saved = self.ctx.load_state("mail.uid").and_then(|s| {
            let (v, u) = s.split_once(':')?;
            (v.parse::<u32>().ok()? == validity).then(|| u.parse::<u32>().ok()).flatten()
        });
        let mut last = saved.unwrap_or_else(|| mb.uid_next.unwrap_or(1).saturating_sub(1));
        log("mail", format!("watching {folder} on {} from uid {last}", c.host));
        loop {
            for ev in self.fetch_new(&mut session, &folder, &mut last).await? {
                if out.send(ev).await.is_err() { return Ok(()); }
            }
            self.ctx.save_state("mail.uid", &format!("{validity}:{last}"));
            let mut idle = session.idle();
            idle.init().await?;
            let (wait, _stop) = idle.wait_with_timeout(self.idle);
            wait.await?;
            session = idle.done().await?;
        }
    }

    /// Fetch every message with UID > `last`, advancing it.
    async fn fetch_new<T>(&self, s: &mut Session<T>, folder: &str, last: &mut u32) -> anyhow::Result<Vec<Event>>
    where T: AsyncRead + AsyncWrite + Unpin + Debug + Send {
        let mut uids: Vec<u32> = s.uid_search(format!("UID {}:*", *last + 1)).await?.into_iter().filter(|u| *u > *last).collect();
        uids.sort();
        let mut evs = vec![];
        for uid in uids {
            let sizes: Vec<_> = s.uid_fetch(uid.to_string(), "(UID RFC822.SIZE)").await?.try_collect().await?;
            let size = sizes.first().and_then(|f| f.size).unwrap_or(0);
            let query = if size <= MAX_FULL { "(UID BODY.PEEK[])" } else { "(UID BODY.PEEK[HEADER])" };
            let fetched: Vec<_> = s.uid_fetch(uid.to_string(), query).await?.try_collect().await?;
            if let Some(raw) = fetched.first().and_then(|f| f.body().or(f.header())) {
                evs.push(self.to_event(raw, uid, folder, size));
            }
            *last = uid;
        }
        Ok(evs)
    }

    pub fn to_event(&self, raw: &[u8], uid: u32, folder: &str, size: u32) -> Event {
        let m = mail_parser::MessageParser::default().parse(raw);
        let addr = |a: Option<&mail_parser::Address>| -> Vec<serde_json::Value> {
            a.into_iter().flat_map(|a| a.iter()).map(|x| json!({"name": x.name(), "address": x.address()})).collect()
        };
        let body = match &m {
            Some(m) => {
                let text: String = m.body_text(0).map(|t| t.chars().take(MAX_TEXT).collect()).unwrap_or_default();
                let from = addr(m.from());
                json!({
                    "kind": "mail",
                    "from": from.first().cloned().unwrap_or_default(),
                    "to": addr(m.to()),
                    "chat": {"id": folder},
                    "subject": m.subject(),
                    "text": text,
                    "date": m.date().map(|d| d.to_rfc3339()),
                    "message_id": m.message_id(),
                    "attachments": m.attachments().filter_map(|a| a.attachment_name()).collect::<Vec<_>>(),
                    "uid": uid,
                    "size": size,
                })
            }
            None => json!({"kind": "mail", "uid": uid, "chat": {"id": folder}, "text": "", "size": size}),
        };
        self.ctx.event("senses.mail", "message.in", body)
    }
}

#[async_trait::async_trait]
impl Sense for Mail {
    fn name(&self) -> &'static str { "mail" }

    async fn run(&self, out: Sender<Event>) {
        let Some(c) = self.config.clone() else {
            log("mail", "not configured: put {\"host\",\"user\",\"pass\"} JSON in <data>/secrets/mail");
            return;
        };
        let mut backoff = 5;
        loop {
            match self.connect_and_watch(&c, &out).await {
                Ok(()) => return, // the channel closed
                Err(e) => log("mail", format!("{e}; reconnecting in {backoff}s")),
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(300);
            if out.is_closed() { return; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    const MSG: &str = "From: Ada Lovelace <ada@example.com>\r\nTo: me@example.com\r\nSubject: =?UTF-8?Q?Caf=C3=A9_plans?=\r\nDate: Thu, 26 Nov 2026 10:00:00 +0000\r\nMessage-ID: <m1@example.com>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nShall we meet at 6?\r\n";

    #[test]
    fn parses_a_message() {
        let t = tempfile::tempdir().unwrap();
        let m = Mail { ctx: Ctx::new(t.path(), "n1"), config: None, idle: Duration::from_secs(1) };
        let ev = m.to_event(MSG.as_bytes(), 9, "INBOX", 200);
        assert_eq!(ev.kind, "message.in");
        assert_eq!(ev.body["kind"], "mail");
        assert_eq!(ev.body["from"]["address"], "ada@example.com");
        assert_eq!(ev.body["subject"], "Café plans");
        assert_eq!(ev.body["text"].as_str().unwrap().trim(), "Shall we meet at 6?");
        assert_eq!(ev.body["uid"], 9);
    }

    #[test]
    fn config_from_secret() {
        let t = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(t.path(), "n1");
        assert!(Mail::new(ctx.clone()).config.is_none());
        std::fs::create_dir_all(t.path().join("secrets")).unwrap();
        std::fs::write(t.path().join("secrets/mail"), r#"{"host":"imap.example.com","user":"u","pass":"p"}"#).unwrap();
        let c = Mail::new(ctx).config.unwrap();
        assert_eq!((c.host.as_str(), c.port, c.tls), ("imap.example.com", None, None));
    }

    /// A scripted IMAP server: one mailbox, one new message (uid 2), then IDLE forever.
    async fn fake_imap() -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            w.write_all(b"* OK fake ready\r\n").await.unwrap();
            let mut line = String::new();
            while r.read_line(&mut line).await.unwrap() > 0 {
                let (tag, cmd) = line.trim_end().split_once(' ').unwrap_or(("", ""));
                let up = cmd.to_uppercase();
                let reply = if up.starts_with("LOGIN") {
                    format!("{tag} OK logged in\r\n")
                } else if up.starts_with("SELECT") {
                    format!("* 2 EXISTS\r\n* OK [UIDVALIDITY 5] v\r\n* OK [UIDNEXT 3] n\r\n{tag} OK [READ-WRITE] selected\r\n")
                } else if up.starts_with("UID SEARCH") {
                    assert_eq!(up, "UID SEARCH UID 2:*");
                    format!("* SEARCH 2\r\n{tag} OK done\r\n")
                } else if up.contains("RFC822.SIZE") {
                    format!("* 2 FETCH (UID 2 RFC822.SIZE {})\r\n{tag} OK done\r\n", MSG.len())
                } else if up.contains("BODY.PEEK[]") {
                    format!("* 2 FETCH (UID 2 BODY[] {{{}}}\r\n{MSG})\r\n{tag} OK done\r\n", MSG.len())
                } else if up.starts_with("IDLE") {
                    "+ idling\r\n".into()
                } else {
                    format!("{tag} OK\r\n")
                };
                w.write_all(reply.as_bytes()).await.unwrap();
                line.clear();
            }
        });
        port
    }

    #[tokio::test]
    async fn watches_a_mailbox() {
        let t = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(t.path(), "n1");
        ctx.save_state("mail.uid", "5:1");
        let config = MailConfig { host: "127.0.0.1".into(), port: Some(fake_imap().await), user: "u".into(), pass: "p".into(), folder: None, tls: Some(false) };
        let m = Mail { ctx: ctx.clone(), config: Some(config), idle: Duration::from_secs(60) };
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let task = tokio::spawn(async move { m.run(tx).await });
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ev.body["subject"], "Café plans");
        assert_eq!(ev.body["uid"], 2);
        for _ in 0..50 {
            if ctx.load_state("mail.uid").as_deref() == Some("5:2") { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(ctx.load_state("mail.uid").as_deref(), Some("5:2"));
        task.abort();
    }
}
