//! iMessage (macOS): polls `~/Library/Messages/chat.db` for new incoming rows.
//!
//! The original database is never opened. Each time it changes, chat.db (and its
//! -wal / -shm files, where the newest rows live) is copied to a temp dir and the
//! copy is read. Reading needs Full Disk Access for the process running
//! `entity-senses` (System Settings > Privacy & Security > Full Disk Access).
//! Attachments that can be read are copied into `<data>/inbox/` by hash.
use crate::{log, Ctx, Sense};
use entity_proto::Event;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::Sender;

pub struct IMessage {
    pub ctx: Ctx,
    pub db: PathBuf,
    pub every: Duration,
}

/// One incoming message row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub rowid: i64,
    pub guid: String,
    pub text: String,
    pub from: String,
    pub chat: String,
    pub chat_name: Option<String>,
    pub service: String,
    pub time: Option<entity_proto::Time>,
    pub attachments: Vec<(String, Option<String>)>, // (file path, mime)
}

impl IMessage {
    pub fn new(ctx: Ctx) -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        Self { ctx, db: Path::new(&home).join("Library/Messages/chat.db"), every: Duration::from_secs(5) }
    }

    /// Copy chat.db (+ -wal, -shm) into a fresh temp dir. The original is only read.
    pub fn snapshot(db: &Path) -> std::io::Result<tempfile::TempDir> {
        let dir = tempfile::Builder::new().prefix("entity-chatdb-").tempdir()?;
        std::fs::copy(db, dir.path().join("chat.db"))?;
        for ext in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{ext}", db.display()));
            if side.exists() {
                std::fs::copy(&side, dir.path().join(format!("chat.db{ext}")))?;
            }
        }
        Ok(dir)
    }

    /// Change marker: the newest mtime of chat.db and its -wal.
    fn stamp(db: &Path) -> std::io::Result<SystemTime> {
        let main = std::fs::metadata(db)?.modified()?;
        let wal = std::fs::metadata(format!("{}-wal", db.display())).and_then(|m| m.modified()).ok();
        Ok(wal.map_or(main, |w| w.max(main)))
    }

    /// Turn rows into events, copying readable attachments into the inbox.
    pub fn to_event(&self, r: &Row) -> Event {
        let media: Vec<Value> = r.attachments.iter().filter_map(|(path, mime)| {
            let p = expand_home(path);
            let bytes = std::fs::read(&p).ok()?;
            let hash = self.ctx.store_media(&bytes, path).ok()?;
            Some(json!({"hash": hash, "size": bytes.len(), "mime": mime,
                "name": p.file_name().map(|n| n.to_string_lossy().to_string())}))
        }).collect();
        let body = json!({
            "kind": "imessage",
            "from": {"id": r.from},
            "chat": {"id": r.chat, "title": r.chat_name},
            "service": r.service,
            "text": r.text,
            "media": media,
            "guid": r.guid,
            "rowid": r.rowid,
            "date": r.time,
        });
        self.ctx.event("senses.imessage", "message.in", body)
    }
}

/// Incoming rows with ROWID > `after`, oldest first. `db` must be a copy.
pub fn read_since(db: &Path, after: i64) -> anyhow::Result<Vec<Row>> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut q = c.prepare(
        "SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.date, COALESCE(h.id, ''), COALESCE(h.service, ''),
                COALESCE(c.chat_identifier, h.id, ''), c.display_name
         FROM message m
         LEFT JOIN handle h ON h.ROWID = m.handle_id
         LEFT JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
         LEFT JOIN chat c ON c.ROWID = cmj.chat_id
         WHERE m.ROWID > ?1 AND m.is_from_me = 0
         ORDER BY m.ROWID")?;
    let mut att = c.prepare(
        "SELECT a.filename, a.mime_type FROM attachment a
         JOIN message_attachment_join j ON j.attachment_id = a.ROWID WHERE j.message_id = ?1")?;
    let mut rows = vec![];
    let mut it = q.query([after])?;
    while let Some(r) = it.next()? {
        let rowid: i64 = r.get(0)?;
        let text: Option<String> = r.get(2)?;
        let blob: Option<Vec<u8>> = r.get(3)?;
        let text = text.filter(|t| !t.is_empty()).or_else(|| blob.as_deref().and_then(attributed_text)).unwrap_or_default();
        let attachments = att.query_map([rowid], |a| Ok((a.get::<_, Option<String>>(0)?, a.get::<_, Option<String>>(1)?)))?
            .filter_map(Result::ok).filter_map(|(f, m)| Some((f?, m))).collect();
        let chat_name: Option<String> = r.get(8)?;
        rows.push(Row {
            rowid,
            guid: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            text: text.replace('\u{fffc}', "").trim().to_string(),
            time: apple_time(r.get::<_, Option<i64>>(4)?.unwrap_or(0)),
            from: r.get(5)?,
            service: r.get(6)?,
            chat: r.get(7)?,
            chat_name: chat_name.filter(|n| !n.is_empty()),
            attachments,
        });
    }
    // A message can sit in several chats; keep the first.
    rows.dedup_by_key(|r| r.rowid);
    Ok(rows)
}

pub fn max_rowid(db: &Path) -> anyhow::Result<i64> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    Ok(c.query_row("SELECT COALESCE(MAX(ROWID), 0) FROM message", [], |r| r.get(0))?)
}

/// Apple time: seconds (old) or nanoseconds (new) since 2001-01-01 UTC.
fn apple_time(t: i64) -> Option<entity_proto::Time> {
    if t == 0 { return None; }
    let secs = if t.abs() > 10_000_000_000 { t / 1_000_000_000 } else { t };
    chrono::DateTime::from_timestamp(978_307_200 + secs, 0)
}

/// Text from `attributedBody` (an NSAttributedString typedstream), used when `text` is NULL.
/// The string follows the "NSString" class name: a '+' marker, then a length
/// (one byte, or 0x81 + u16 LE, or 0x82 + u32 LE), then UTF-8.
pub fn attributed_text(b: &[u8]) -> Option<String> {
    let at = b.windows(8).position(|w| w == b"NSString")? + 8;
    let rest = &b[at..];
    let plus = rest.iter().position(|&x| x == b'+')?;
    let rest = &rest[plus + 1..];
    let (len, skip) = match *rest.first()? {
        0x81 => (u16::from_le_bytes([*rest.get(1)?, *rest.get(2)?]) as usize, 3),
        0x82 => (u32::from_le_bytes(rest.get(1..5)?.try_into().ok()?) as usize, 5),
        n => (n as usize, 1),
    };
    let s = rest.get(skip..skip + len)?;
    Some(String::from_utf8_lossy(s).into_owned())
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => Path::new(&std::env::var("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(p),
    }
}

#[async_trait::async_trait]
impl Sense for IMessage {
    fn name(&self) -> &'static str { "imessage" }

    async fn run(&self, out: Sender<Event>) {
        if !cfg!(target_os = "macos") {
            log("imessage", "not configured: iMessage needs macOS");
            return;
        }
        // Reading the owner's messages is opt-in: an empty-but-present secret is not enough.
        if self.ctx.secret("imessage").is_none() {
            log("imessage", "not configured: write `on` to <data>/secrets/imessage to switch it on (needs Full Disk Access)");
            return;
        }
        let mut last: Option<i64> = self.ctx.load_state("imessage.rowid").and_then(|s| s.parse().ok());
        let mut seen: Option<SystemTime> = None;
        let mut told = false;
        loop {
            match Self::stamp(&self.db) {
                Err(e) if e.kind() == ErrorKind::NotFound && !told => {
                    log("imessage", format!("not configured: no Messages database at {}", self.db.display()));
                    return;
                }
                Ok(s) if seen == Some(s) => {}
                _ => match self.check(&mut last) {
                    Ok(rows) => {
                        told = false;
                        seen = Self::stamp(&self.db).ok();
                        for r in rows {
                            if out.send(self.to_event(&r)).await.is_err() { return; }
                        }
                    }
                    Err(e) if is_denied(&e) => {
                        if !told {
                            log("imessage", "needs Full Disk Access: System Settings > Privacy & Security > Full Disk Access, add the app running entity-senses (e.g. Terminal), then restart it");
                            told = true;
                        }
                    }
                    Err(e) => log("imessage", e),
                },
            }
            if out.is_closed() { return; }
            tokio::time::sleep(self.every).await;
        }
    }
}

impl IMessage {
    /// Snapshot, read rows past `last`, advance and save the cursor.
    /// On the first run the cursor starts at the newest row, so history is not replayed.
    pub fn check(&self, last: &mut Option<i64>) -> anyhow::Result<Vec<Row>> {
        let snap = Self::snapshot(&self.db)?;
        let copy = snap.path().join("chat.db");
        let Some(after) = *last else {
            let max = max_rowid(&copy)?;
            *last = Some(max);
            self.ctx.save_state("imessage.rowid", &max.to_string());
            log("imessage", format!("watching from row {max}"));
            return Ok(vec![]);
        };
        let rows = read_since(&copy, after)?;
        if let Some(r) = rows.last() {
            *last = Some(r.rowid);
            self.ctx.save_state("imessage.rowid", &r.rowid.to_string());
        }
        Ok(rows)
    }
}

fn is_denied(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
        || e.to_string().contains("authorization denied")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny synthetic chat.db with the columns we read. Never the real one.
    fn fake_db(dir: &Path) -> PathBuf {
        let p = dir.join("chat.db");
        let c = Connection::open(&p).unwrap();
        c.execute_batch("
            PRAGMA journal_mode=WAL;
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT, service TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, chat_identifier TEXT, display_name TEXT, service_name TEXT);
            CREATE TABLE message (ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB, handle_id INTEGER,
                date INTEGER, is_from_me INTEGER, cache_has_attachments INTEGER);
            CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER);
            CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, filename TEXT, mime_type TEXT, transfer_name TEXT);
            CREATE TABLE message_attachment_join (message_id INTEGER, attachment_id INTEGER);
            INSERT INTO handle VALUES (1, '+15550001111', 'iMessage');
            INSERT INTO chat VALUES (1, '+15550001111', '', 'iMessage');
            INSERT INTO chat VALUES (2, 'chat42', 'Climbing', 'iMessage');
            INSERT INTO message VALUES (1, 'G1', 'old message', NULL, 1, 700000000000000000, 0, 0);
        ").unwrap();
        p
    }

    fn add(db: &Path, rowid: i64, text: Option<&str>, body: Option<Vec<u8>>, from_me: i64, chat: i64) {
        let c = Connection::open(db).unwrap();
        c.execute("INSERT INTO message VALUES (?1, ?2, ?3, ?4, 1, 750000000000000000, ?5, 0)",
            rusqlite::params![rowid, format!("G{rowid}"), text, body, from_me]).unwrap();
        c.execute("INSERT INTO chat_message_join VALUES (?1, ?2)", [chat, rowid]).unwrap();
    }

    fn typedstream(s: &str) -> Vec<u8> {
        let mut b = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+".to_vec();
        if s.len() < 0x80 { b.push(s.len() as u8); } else { b.push(0x81); b.extend((s.len() as u16).to_le_bytes()); }
        b.extend(s.as_bytes());
        b.extend(b"\x86\x84\x02iI\x01");
        b
    }

    #[test]
    fn decodes_attributed_body() {
        assert_eq!(attributed_text(&typedstream("hi there")).as_deref(), Some("hi there"));
        let long = "x".repeat(300);
        assert_eq!(attributed_text(&typedstream(&long)), Some(long));
        assert_eq!(attributed_text(b"nothing here"), None);
    }

    #[test]
    fn reads_new_rows_from_a_copy() {
        let t = tempfile::tempdir().unwrap();
        let db = fake_db(t.path());
        let ctx = Ctx::new(t.path().join("data"), "mac");
        let att = t.path().join("pic.png");
        std::fs::write(&att, b"PNGDATA").unwrap();
        let im = IMessage { ctx: ctx.clone(), db: db.clone(), every: Duration::from_millis(10) };

        let mut last = None;
        assert!(im.check(&mut last).unwrap().is_empty(), "first run starts at the newest row");
        assert_eq!(last, Some(1));

        add(&db, 2, Some("are you coming tonight?"), None, 0, 1);
        add(&db, 3, None, Some(typedstream("from attributedBody")), 0, 2);
        add(&db, 4, Some("my own reply"), None, 1, 1);
        {
            let c = Connection::open(&db).unwrap();
            c.execute("INSERT INTO attachment VALUES (1, ?1, 'image/png', 'pic.png')", [att.to_str().unwrap()]).unwrap();
            c.execute("INSERT INTO message_attachment_join VALUES (3, 1)", []).unwrap();
        }
        let before = std::fs::read(&db).unwrap();
        let rows = im.check(&mut last).unwrap();
        assert_eq!(std::fs::read(&db).unwrap(), before, "the original is never written");
        assert_eq!(rows.len(), 2, "messages from me are skipped");
        assert_eq!(rows[0].text, "are you coming tonight?");
        assert_eq!(rows[0].from, "+15550001111");
        assert_eq!(rows[1].text, "from attributedBody");
        assert_eq!(rows[1].chat_name.as_deref(), Some("Climbing"));
        assert_eq!(last, Some(3));
        assert_eq!(ctx.load_state("imessage.rowid").as_deref(), Some("3"));

        let ev = im.to_event(&rows[1]);
        assert_eq!(ev.kind, "message.in");
        assert_eq!(ev.body["kind"], "imessage");
        assert_eq!(ev.body["chat"]["id"], "chat42");
        assert_eq!(ev.body["media"][0]["hash"], entity_proto::hash_bytes(b"PNGDATA").as_str());
        assert!(rows[0].time.unwrap().to_rfc3339().starts_with("2024-"));
        assert!(im.check(&mut last).unwrap().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn run_streams_new_rows() {
        let t = tempfile::tempdir().unwrap();
        let db = fake_db(t.path());
        let ctx = Ctx::new(t.path().join("data"), "mac");
        ctx.save_state("imessage.rowid", "1");
        std::fs::create_dir_all(t.path().join("data/secrets")).unwrap();
        std::fs::write(t.path().join("data/secrets/imessage"), "on").unwrap();
        let im = IMessage { ctx, db: db.clone(), every: Duration::from_millis(20) };
        add(&db, 2, Some("ping"), None, 0, 1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let task = tokio::spawn(async move { im.run(tx).await });
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert_eq!(ev.body["text"], "ping");
        drop(rx);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn missing_db_is_not_configured() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("secrets")).unwrap();
        std::fs::write(t.path().join("secrets/imessage"), "on").unwrap();
        let im = IMessage { ctx: Ctx::new(t.path(), "mac"), db: t.path().join("nope.db"), every: Duration::from_millis(10) };
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        tokio::time::timeout(Duration::from_secs(1), im.run(tx)).await.unwrap();
    }
}
