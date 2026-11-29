//! Fixture tests: every fixture here is synthetic (fake people, fake chats).
use super::*;
use crate::conn::{self, Spec};

fn cx(t: &tempfile::TempDir) -> Ctx {
    let mut c = Ctx::new(t.path().join("data"), "test");
    c.inbox_root = t.path().join("in");
    c
}

fn run(c: &Ctx, kind: &str, paths: &[PathBuf]) -> Report {
    let s = Spec::new(&format!("{kind}-t"), kind, paths, Some(format!("{kind}-o")));
    run_once(c, conn::build(&s, "test").unwrap().as_ref(), Backoff { tries: 1, ..Default::default() })
}

fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = walkdir::WalkDir::new(dir).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file() && e.path().to_string_lossy().ends_with(ext)).map(|e| e.into_path()).collect();
    v.sort();
    v
}

fn lines(dir: &Path) -> Vec<serde_json::Value> {
    files(dir, ".jsonl").iter().flat_map(|f| fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<_>>()).collect()
}

fn zip_of(path: &Path, members: &[(&str, &[u8])]) {
    let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (n, b) in members {
        z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b).unwrap();
    }
    z.finish().unwrap();
}

fn events(c: &Ctx) -> Vec<entity_proto::Event> {
    fs::read_to_string(c.data.join("inbox.jsonl")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn docs_and_streams_are_idempotent() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let t1 = text::iso("2024-03-01T10:00:00Z");
    {
        let mut p = Pass::new(&c, "x", "o");
        p.put("notes", Layout::Doc, Record::new("n1", "note").at(t1).titled("Plan: A/B").body("hello")).unwrap();
        p.put("visits", Layout::Month, Record::new("v1", "visit").at(t1).titled("one")).unwrap();
        p.put("visits", Layout::Month, Record::new("v2", "visit").titled("undated")).unwrap();
        p.flush().unwrap();
        assert_eq!((p.counts.new, p.counts.changed, p.counts.same), (3, 0, 0));
    }
    let doc = c.selfdir.join("o/notes/2024").read_dir().unwrap().next().unwrap().unwrap().path();
    assert!(doc.file_name().unwrap().to_string_lossy().starts_with("2024-03-01 Plan A B ~"));
    let r = read_doc(&doc).unwrap();
    assert_eq!((r.id.as_str(), r.text.as_str(), r.title.as_str()), ("n1", "hello", "Plan: A/B"));
    assert!(c.selfdir.join("o/visits/2024-03.jsonl").exists() && c.selfdir.join("o/visits/undated.jsonl").exists());
    {
        let mut p = Pass::new(&c, "x", "o");
        p.put("notes", Layout::Doc, Record::new("n1", "note").at(t1).titled("Plan: A/B").body("hello")).unwrap();
        p.put("visits", Layout::Month, Record::new("v1", "visit").at(t1).titled("one")).unwrap();
        p.flush().unwrap();
        assert_eq!((p.counts.new, p.counts.changed, p.counts.same), (0, 0, 2));
        // a retitled doc moves (no duplicate), a changed line replaces the old one
        p.put("notes", Layout::Doc, Record::new("n1", "note").at(t1).titled("Plan B").body("hello again")).unwrap();
        p.put("visits", Layout::Month, Record::new("v1", "visit").at(t1).titled("one, edited")).unwrap();
        p.flush().unwrap();
        assert_eq!(p.counts.changed, 2);
    }
    assert_eq!(files(&c.selfdir.join("o/notes"), ".md").len(), 1);
    assert_eq!(lines(&c.selfdir.join("o/visits")).len(), 2);
}

#[test]
fn chatgpt_keeps_the_current_branch() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let conv = serde_json::json!([{
        "id": "c1", "title": "Trip ideas", "create_time": 1700000000.5, "update_time": 1700000100.0, "current_node": "a2",
        "mapping": {
            "root": {"id": "root", "message": null, "parent": null, "children": ["u1"]},
            "u1": {"id": "u1", "parent": "root", "children": ["a1", "a2"], "message": {"author": {"role": "user"}, "create_time": 1700000001.0, "content": {"content_type": "text", "parts": ["Where should we hike?"]}}},
            "a1": {"id": "a1", "parent": "u1", "children": [], "message": {"author": {"role": "assistant"}, "content": {"content_type": "text", "parts": ["OLD BRANCH"]}}},
            "a2": {"id": "a2", "parent": "u1", "children": [], "message": {"author": {"role": "assistant"}, "metadata": {"model_slug": "gpt-x"}, "content": {"content_type": "text", "parts": ["Try the ridge trail."]}}}
        }
    }]);
    let z = t.path().join("chatgpt-export.zip");
    zip_of(&z, &[("conversations.json", conv.to_string().as_bytes()), ("user.json", b"{}")]);
    assert_eq!(conn::detect(&z), Some("chatgpt"));
    let r = run(&c, "chatgpt", &[z.clone()]);
    assert_eq!((r.health.state.as_str(), r.health.last.new), ("ok", 1));
    let d = read_doc(&files(&c.selfdir.join("chatgpt-o/chatgpt"), ".md")[0]).unwrap();
    assert!(d.text.contains("Where should we hike?") && d.text.contains("Try the ridge trail.") && !d.text.contains("OLD BRANCH"));
    assert_eq!(d.extra["model"], "gpt-x");
    assert_eq!(d.url.as_deref(), Some("https://chatgpt.com/c/c1"));
    let r = run(&c, "chatgpt", &[z]);
    assert_eq!((r.health.last.new, r.health.last.skipped), (0, 1));
    let evs = events(&c);
    assert_eq!(evs.iter().filter(|e| e.kind == "import.done").count(), 1);
    assert_eq!(evs.iter().find(|e| e.kind == "import.done").unwrap().body["count"], 1);
}

#[test]
fn claude_ai_export() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let conv = serde_json::json!([{"uuid": "u-1", "name": "Bread", "created_at": "2025-01-02T03:04:05Z", "updated_at": "2025-01-02T04:00:00Z",
        "chat_messages": [
            {"sender": "human", "created_at": "2025-01-02T03:04:05Z", "text": "", "content": [{"type": "text", "text": "How long to proof?"}], "attachments": [{"file_name": "recipe.txt"}]},
            {"sender": "assistant", "created_at": "2025-01-02T03:04:09Z", "text": "About an hour.", "content": []}]}]);
    let f = t.path().join("conversations.json");
    fs::write(&f, conv.to_string()).unwrap();
    assert_eq!(conn::detect(&f), Some("claude-ai"));
    let r = run(&c, "claude-ai", &[f]);
    assert_eq!(r.health.last.new, 1);
    let d = read_doc(&files(&c.selfdir, ".md")[0]).unwrap();
    assert!(d.text.contains("**you** · 2025-01-02 03:04") && d.text.contains("[attachment: recipe.txt]") && d.text.contains("About an hour."));
}

#[test]
fn agent_logs_live_and_mirrored() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let proj = t.path().join(".claude/projects/-home-u-app");
    fs::create_dir_all(&proj).unwrap();
    let f = proj.join("s1.jsonl");
    let l1 = r#"{"type":"user","sessionId":"s1","cwd":"/home/u/app","timestamp":"2026-01-01T10:00:00Z","message":{"role":"user","content":"fix the build"}}"#;
    let l2 = r#"{"type":"assistant","timestamp":"2026-01-01T10:00:05Z","message":{"model":"claude-x","role":"assistant","content":[{"type":"text","text":"Running tests."},{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#;
    let l3 = r#"{"type":"user","timestamp":"2026-01-01T10:00:09Z","message":{"role":"user","content":[{"type":"tool_result","content":"ok"}]}}"#;
    fs::write(&f, format!("{l1}\n{l2}\n{l3}\n")).unwrap();
    let s = Spec::new("cc", "claude-code", &[t.path().join(".claude/projects")], Some("mac".into()));
    let cc = conn::build(&s, "test").unwrap();
    let r = run_once(&c, cc.as_ref(), Backoff::default());
    assert_eq!((r.health.state.as_str(), r.health.last.new), ("ok", 1));
    let doc = files(&c.selfdir.join("mac/claude-code"), ".md");
    let d = read_doc(&doc[0]).unwrap();
    assert_eq!(d.title, "fix the build");
    assert!(d.text.contains("→ `Bash` cargo test") && !d.text.contains("\"ok\""));
    assert_eq!(d.extra["model"], "claude-x");
    let mirror = c.inbox_root.join("mac/live/claude-code/projects/-home-u-app/s1.jsonl");
    assert_eq!(fs::read(&mirror).unwrap(), fs::read(&f).unwrap());
    // nothing changed → skipped; the log grows → the same doc is updated, the mirror appended
    assert_eq!(run_once(&c, cc.as_ref(), Backoff::default()).health.last.skipped, 1);
    let mut h = fs::OpenOptions::new().append(true).open(&f).unwrap();
    writeln!(h, r#"{{"type":"user","timestamp":"2026-01-01T11:00:00Z","message":{{"role":"user","content":"thanks"}}}}"#).unwrap();
    drop(h);
    let r = run_once(&c, cc.as_ref(), Backoff::default());
    assert_eq!((r.health.last.new, r.health.last.changed), (0, 1));
    assert_eq!(files(&c.selfdir.join("mac/claude-code"), ".md").len(), 1);
    assert_eq!(fs::read(&mirror).unwrap(), fs::read(&f).unwrap());
}

#[test]
fn codex_plain_and_zstd() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let d = t.path().join("sessions/2026/08/18");
    fs::create_dir_all(&d).unwrap();
    let body = [
        r#"{"timestamp":"2026-08-18T22:46:58Z","type":"session_meta","payload":{"id":"sess-1","cwd":"/w","originator":"codex_cli"}}"#,
        r#"{"timestamp":"2026-08-18T22:47:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}"#,
        r#"{"timestamp":"2026-08-18T22:47:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"rename the module"}]}}"#,
        r#"{"timestamp":"2026-08-18T22:47:05Z","type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"git\",\"mv\",\"a\",\"b\"]}"}}"#,
        r#"{"timestamp":"2026-08-18T22:47:09Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Renamed."}]}}"#,
    ].join("\n");
    fs::write(d.join("rollout-2026-08-18T22-46-58-sess-1.jsonl"), &body).unwrap();
    let z = ruzstd::encoding::compress_to_vec(body.replace("sess-1", "sess-2").as_bytes(), ruzstd::encoding::CompressionLevel::Fastest);
    fs::write(d.join("rollout-2026-08-18T22-46-58-sess-2.jsonl.zst"), z).unwrap();
    assert_eq!(conn::detect(&t.path().join("sessions")), Some("codex"));
    let r = run(&c, "codex", &[t.path().join("sessions")]);
    assert_eq!(r.health.last.new, 2, "{:?}", r.health);
    let docs = files(&c.selfdir.join("codex-o/codex"), ".md");
    let d = read_doc(&docs[0]).unwrap();
    assert_eq!(d.title, "rename the module");
    assert!(d.text.contains("→ `shell` git mv a b") && d.text.contains("Renamed.") && !d.text.contains("environment_context"));
}

#[test]
fn gemini_cli_and_cursor() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let g = t.path().join("gemini/tmp/abc/chats");
    fs::create_dir_all(&g).unwrap();
    fs::write(g.join("session-1.json"), serde_json::json!({"sessionId": "g1", "projectHash": "abc", "startTime": "2026-02-01T00:00:00Z",
        "messages": [{"type": "user", "timestamp": "2026-02-01T00:00:00Z", "content": "list files"}, {"type": "gemini", "timestamp": "2026-02-01T00:00:02Z", "content": "Here they are.", "toolCalls": [{"name": "ls", "args": {"path": "."}}]}]}).to_string()).unwrap();
    assert_eq!(run(&c, "gemini-cli", &[t.path().join("gemini/tmp")]).health.last.new, 1);
    let db = t.path().join("state.vscdb");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);").unwrap();
    let ins = |k: &str, v: serde_json::Value| { conn.execute("INSERT INTO cursorDiskKV VALUES (?1, ?2)", (k, v.to_string())).unwrap(); };
    ins("composerData:k1", serde_json::json!({"composerId": "k1", "name": "Refactor", "createdAt": 1767225600000i64, "fullConversationHeadersOnly": [{"bubbleId": "b1", "type": 1}, {"bubbleId": "b2", "type": 2}]}));
    ins("bubbleId:k1:b1", serde_json::json!({"type": 1, "text": "split this file"}));
    ins("bubbleId:k1:b2", serde_json::json!({"type": 2, "text": "Done, two files now."}));
    drop(conn);
    let r = run(&c, "cursor", &[db]);
    assert_eq!(r.health.last.new, 1, "{:?}", r.health);
    let d = read_doc(&files(&c.selfdir.join("cursor-o"), ".md")[0]).unwrap();
    assert_eq!(d.title, "Refactor");
    assert!(d.text.contains("split this file") && d.text.contains("two files now"));
}

#[test]
fn chrome_profile_incremental() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let prof = t.path().join("Chrome/Default");
    fs::create_dir_all(&prof).unwrap();
    let h = rusqlite::Connection::open(prof.join("History")).unwrap();
    h.execute_batch("CREATE TABLE urls(id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER);
        CREATE TABLE visits(id INTEGER PRIMARY KEY, url INTEGER, visit_time INTEGER, transition INTEGER, visit_duration INTEGER);
        INSERT INTO urls VALUES (1, 'https://example.com/a', 'A page', 2);
        INSERT INTO visits VALUES (1, 1, 13350000000000000, 805306368, 5000000), (2, 1, 13350000100000000, 1, 0);").unwrap();
    fs::write(prof.join("Bookmarks"), serde_json::json!({"roots": {"bookmark_bar": {"type": "folder", "name": "Bar", "children": [
        {"type": "folder", "name": "Read", "children": [{"type": "url", "guid": "g1", "name": "Docs", "url": "https://example.org/docs", "date_added": "13350000000000000"}]}]}}}).to_string()).unwrap();
    let r = run(&c, "chrome", &[t.path().join("Chrome")]);
    assert_eq!((r.health.state.as_str(), r.health.last.new), ("ok", 3), "{:?}", r.health);
    let ls = lines(&c.selfdir.join("chrome-o/chrome-bookmarks"));
    assert_eq!(ls[0]["extra"]["folder"], "bookmark_bar/Read");
    h.execute_batch("INSERT INTO visits VALUES (3, 1, 13350000200000000, 1, 0);").unwrap();
    let r = run(&c, "chrome", &[t.path().join("Chrome")]);
    assert_eq!((r.health.last.new, r.health.last.same), (1, 0));
    assert_eq!(lines(&c.selfdir.join("chrome-o/chrome-visits")).len(), 3);
}

#[test]
fn whatsapp_ios_and_android() {
    let ios = "\u{200e}[14/03/2024, 09:15:02] Sam: Morning!\n[14/03/2024, 09:16:10] Lee: hi\nsecond line\n[02/04/2024, 21:00:00] Sam: \u{200e}<attached: 00000012-PHOTO.jpg>\n";
    let m = conn::whatsapp::parse(ios);
    assert_eq!(m.len(), 3);
    assert_eq!(m[1].text, "hi\nsecond line");
    assert_eq!(m[0].who.as_deref(), Some("Sam"));
    let android = "3/14/24, 9:15 PM - Messages and calls are end-to-end encrypted.\n3/14/24, 9:16 PM - Sam: ok - see you\n";
    let m = conn::whatsapp::parse(android);
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].who, None);
    assert_eq!(m[1].text, "ok - see you");
    let local = m[1].time.unwrap().with_timezone(&chrono::Local);
    assert_eq!(local.format("%m-%d %H:%M").to_string(), "03-14 21:16");
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let z = t.path().join("WhatsApp Chat - Hiking Club.zip");
    zip_of(&z, &[("_chat.txt", ios.as_bytes())]);
    assert_eq!(conn::detect(&z), Some("whatsapp"));
    let r = run(&c, "whatsapp", &[z]);
    assert_eq!(r.health.last.new, 2);
    let docs = files(&c.selfdir, ".md");
    let d = read_doc(&docs[0]).unwrap();
    assert_eq!((d.title.as_str(), d.people.clone()), ("Hiking Club 2024-03", vec!["Lee".to_string(), "Sam".to_string()]));
}

fn takeout_fixture(root: &Path) {
    let w = |rel: &str, s: &str| { let p = root.join(rel); fs::create_dir_all(p.parent().unwrap()).unwrap(); fs::write(p, s).unwrap(); };
    w("Takeout/Mail/All mail Including Spam and Trash.mbox", "From 1@xxx Mon Jan 01 00:00:00 2024\nX-GM-THRID: 77\nX-Gmail-Labels: Inbox,Important\nMessage-ID: <m1@example.com>\nDate: Mon, 01 Jan 2024 10:00:00 +0000\nFrom: Pat Lee <pat@example.com>\nTo: me@example.com\nSubject: =?UTF-8?B?SGVsbG8gdGhlcmU=?=\n\nSee you Friday.\n>From the start\n\nFrom 2@xxx Tue Jan 02 00:00:00 2024\nMessage-ID: <m2@example.com>\nDate: Tue, 02 Feb 2024 10:00:00 +0000\nFrom: me@example.com\nTo: Pat Lee <pat@example.com>\nSubject: Re: Hello\nContent-Type: text/html\n\n<p>Sure &amp; thanks</p>\n");
    w("Takeout/Calendar/main.ics", "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:ev1\nDTSTART:20240105T150000Z\nSUMMARY:Climbing\nEND:VEVENT\nEND:VCALENDAR\n");
    w("Takeout/Contacts/All Contacts/All Contacts.vcf", "BEGIN:VCARD\nVERSION:3.0\nFN:Pat Lee\nEMAIL:pat@example.com\nEND:VCARD\n");
    w("Takeout/Contacts/My Contacts/My Contacts.vcf", "BEGIN:VCARD\nVERSION:3.0\nFN:Pat Lee\nEMAIL:pat@example.com\nEND:VCARD\n");
    w("Takeout/Chrome/History.json", r#"{"Browser History":[{"title":"Docs","url":"https://example.org/","time_usec":1704100000000000,"page_transition":"LINK"}]}"#);
    w("Takeout/Chrome/Bookmarks.html", "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<DL><p>\n<DT><H3 ADD_DATE=\"1\">Bookmarks bar</H3>\n<DL><p>\n<DT><H3>Work</H3>\n<DL><p>\n<DT><A HREF=\"https://example.com/x?a=1&amp;b=2\" ADD_DATE=\"1704100000\">X &amp; Y</A>\n</DL><p>\n</DL><p>\n</DL><p>\n");
    w("Takeout/Keep/Groceries.json", r#"{"title":"Groceries","textContent":"","listContent":[{"text":"eggs","isChecked":true},{"text":"rice","isChecked":false}],"createdTimestampUsec":1704100000000000,"userEditedTimestampUsec":1704200000000000,"isTrashed":false,"labels":[{"name":"home"}]}"#);
    w("Takeout/Keep/Groceries.html", "<html>same note</html>");
    w("Takeout/Keep/Broken.json", "{not json");
    let cell = |product: &str, body: &str| format!("<div class=\"outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp\"><div class=\"mdl-grid\"><div class=\"header-cell mdl-cell mdl-cell--12-col\"><p class=\"mdl-typography--title\">{product}<br></p></div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1\">{body}</div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right\"></div><div class=\"content-cell mdl-cell mdl-cell--12-col mdl-typography--caption\"><b>Products:</b><br>&emsp;{product}<br></div></div></div>");
    w("Takeout/My Activity/Search/My Activity.html", &format!("<html><body><div class=\"mdl-grid\">{}{}</div></body></html>",
        cell("Search", "Searched for\u{a0}<a href=\"https://www.google.com/search?q=rust+zip\">rust zip</a><br>27 Sept 2025, 23:18:29 GMT-04:00<br>"),
        cell("Search", "Visited\u{a0}<a href=\"https://example.com/\">Example</a><br>Mar 12, 2026, 2:35:58\u{202f}PM EDT<br>")));
    w("Takeout/My Activity/Gemini Apps/MyActivity.html", &format!("<html>{}{}</html>",
        cell("Gemini Apps", "Prompted\u{a0}what is a neutron star<br>Mar 12, 2026, 2:35:58\u{202f}PM EDT<br><p>A <strong>dense</strong> stellar remnant.</p>\n<br>"),
        cell("Gemini Apps", "Prompted\u{a0}how dense<br>Mar 12, 2026, 2:40:00\u{202f}PM EDT<br><p>Very.</p><br>")));
    w("Takeout/YouTube and YouTube Music/history/watch-history.html", &format!("<html>{}</html>",
        cell("YouTube", "Watched\u{a0}<a href=\"https://www.youtube.com/watch?v=abc\">Knots 101</a><br><a href=\"https://www.youtube.com/channel/UC1\">Rope Channel</a><br>Nov 5, 2024, 6:41:28\u{202f}PM EDT<br>")));
    w("Takeout/YouTube and YouTube Music/subscriptions/subscriptions.csv", "Channel Id,Channel Url,Channel Title\nUC1,http://www.youtube.com/channel/UC1,Rope Channel\n");
    w("Takeout/Saved/Want to go.csv", "Title,Note,URL,Comment\nCafe Z,,https://maps.google.com/?cid=1,\n");
    w("Takeout/Google Photos/Photos from 2019/IMG_1.jpg.supplemental-metadata.json", r#"{"title":"IMG_1.jpg","photoTakenTime":{"timestamp":"1562198400"},"geoData":{"latitude":43.6,"longitude":-79.4},"people":[{"name":"Pat Lee"}]}"#);
    w("Takeout/Google Photos/Photos from 2019/metadata.json", r#"{"title":"Photos from 2019"}"#);
    w("Takeout/Timeline/Timeline.json", r#"{"semanticSegments":[{"startTime":"2024-06-01T09:00:00.000-04:00","endTime":"2024-06-01T10:00:00.000-04:00","visit":{"topCandidate":{"placeId":"P1","semanticType":"HOME","placeLocation":{"latLng":"43.6532°, -79.3832°"}}}},{"startTime":"2024-06-01T10:00:00.000-04:00","endTime":"2024-06-01T10:30:00.000-04:00","activity":{"distanceMeters":2000.0,"topCandidate":{"type":"WALKING"},"start":{"latLng":"43.6°, -79.3°"},"end":{"latLng":"43.7°, -79.4°"}}}]}"#);
    w("Takeout/Timeline/Settings.json", "{}");
    w("Takeout/Google Chat/Groups/DM abc/messages.json", r#"{"messages":[{"creator":{"name":"Pat Lee","email":"pat@example.com"},"created_date":"Tuesday, May 14, 2019 at 3:10:58 PM UTC","text":"lunch?"}]}"#);
    w("Takeout/Google Chat/Groups/DM abc/group_info.json", r#"{"members":[{"name":"Pat Lee"},{"name":"Me"}]}"#);
    w("Takeout/Drive/report.docx", "binary");
    w("Takeout/Profile/Profile.json", "{}");
}

#[test]
fn takeout_every_product() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let root = t.path().join("acct");
    takeout_fixture(&root);
    assert_eq!(conn::detect(&root), Some("takeout"));
    let r = run(&c, "takeout", &[root.clone()]);
    assert_eq!(r.health.state, "ok", "{:?}", r.health);
    let s = &r.health.last.streams;
    let want = [("mail", 2), ("calendar", 1), ("contacts", 2), ("chrome-visits", 1), ("chrome-bookmarks", 1), ("keep", 1), ("activity-search", 2),
        ("gemini", 1), ("youtube-watch", 1), ("youtube-subscriptions", 1), ("saved-want-to-go", 1), ("photos", 1), ("places", 2), ("google-chat", 1)];
    for (k, n) in want { assert_eq!(s.get(k).copied(), Some(n), "stream {k}: {s:?}"); }
    assert_eq!(s.get("(not parsed) Profile").copied(), Some(1));
    assert!(s.keys().any(|k| k.starts_with("(format changed) Keep note")), "a broken file is counted, the pass still succeeds: {s:?}");
    let out = c.selfdir.join("takeout-o");
    let mail = lines(&out.join("mail"));
    assert_eq!(mail.len(), 2);
    assert_eq!(mail[0]["title"], "Hello there");
    assert_eq!(mail[0]["extra"]["labels"][1], "Important");
    assert!(mail[0]["text"].as_str().unwrap().starts_with("See you Friday."));
    assert!(mail[0]["source"].as_str().unwrap().ends_with(".mbox#0"));
    assert_eq!(mail[1]["text"], "Sure & thanks");
    assert_eq!(lines(&out.join("contacts")).len(), 1, "same contact in two vcfs is one record");
    let bm = lines(&out.join("chrome-bookmarks"));
    assert_eq!((bm[0]["title"].as_str(), bm[0]["url"].as_str(), bm[0]["extra"]["folder"].as_str()), (Some("X & Y"), Some("https://example.com/x?a=1&b=2"), Some("Bookmarks bar/Work")));
    let search = lines(&out.join("activity-search"));
    assert_eq!(search[0]["title"], "Searched for rust zip");
    assert_eq!(search[0]["time"], "2025-09-28T03:18:29Z");
    let watch = lines(&out.join("youtube-watch"));
    assert_eq!((watch[0]["title"].as_str(), watch[0]["text"].as_str()), (Some("Watched Knots 101"), Some("Rope Channel")));
    let gem = read_doc(&files(&out.join("gemini"), ".md")[0]).unwrap();
    assert!(gem.text.contains("what is a neutron star") && gem.text.contains("A dense stellar remnant.") && gem.text.contains("how dense"));
    let keep = read_doc(&files(&out.join("keep"), ".md")[0]).unwrap();
    assert!(keep.text.contains("- [x] eggs") && keep.text.contains("- [ ] rice"));
    let places = lines(&out.join("places"));
    assert_eq!((places[0]["kind"].as_str(), places[0]["extra"]["lat"].as_f64()), (Some("visit"), Some(43.6532)));
    let photos = lines(&out.join("photos"));
    assert_eq!(photos[0]["people"][0], "Pat Lee");
    // second pass: everything unchanged is skipped, nothing rewritten
    let r = run(&c, "takeout", &[root.clone()]);
    // (the broken file is retried each pass: its checkpoint never advanced)
    assert_eq!((r.health.last.new, r.health.last.changed, r.health.last.inputs), (0, 0, 1));
    // the same Takeout as a zip reads the same
    let t2 = tempfile::tempdir().unwrap();
    let c2 = cx(&t2);
    let z = t.path().join("takeout-001.zip");
    let mut zw = zip::ZipWriter::new(fs::File::create(&z).unwrap());
    for f in files(&root, "") {
        zw.start_file(f.strip_prefix(&root).unwrap().to_string_lossy(), zip::write::SimpleFileOptions::default()).unwrap();
        zw.write_all(&fs::read(&f).unwrap()).unwrap();
    }
    zw.finish().unwrap();
    assert_eq!(conn::detect(&z), Some("takeout"));
    let rz = run(&c2, "takeout", &[z]);
    assert_eq!(rz.health.last.streams, run(&cx(&tempfile::tempdir().unwrap()), "takeout", &[root]).health.last.streams);
}

#[test]
fn apple_export() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let root = t.path().join("iCloud Notes");
    let w = |rel: &str, b: &[u8]| { let p = root.join(rel); fs::create_dir_all(p.parent().unwrap()).unwrap(); fs::write(p, b).unwrap(); };
    w("Notes Details.csv", b"Title, Created On, Modified On, Pinned, Deleted, Drawing/Handwriting, ContentHash at Import\nIdeas,10-03-2022 09:34:59,10-05-2023 17:05:37,Yes,No,No,\n");
    w("Notes/Ideas/Ideas.txt", "Ideas\nA lamp that listens.".as_bytes());
    w("Notes/Ideas/sketch.jpg", b"jpg");
    w("Recently Deleted/Old/Old.txt", b"Old\ngone");
    let inner = t.path().join("inner.zip");
    zip_of(&inner, &[("iCloud Contacts/card.vcf", b"BEGIN:VCARD\nFN:Ana Jo\nTEL:+1 555 0101\nEND:VCARD\n")]);
    w("Contacts/iCloud Contacts.zip", &fs::read(&inner).unwrap());
    w("Photos/Photo Details.csv", b"imgName,fileChecksum,favorite,hidden,deleted,originalCreationDate,viewCount,importDate\nIMG_0001.HEIC,AbC123,yes,no,no,\"Saturday June 15,2019 6:12 PM GMT\",3,\n");
    w("apple_health_export/export.xml", br#"<?xml version="1.0"?><HealthData><Record type="HKQuantityTypeIdentifierStepCount" sourceName="Phone" unit="count" startDate="2024-01-01 08:00:00 -0500" endDate="2024-01-01 08:10:00 -0500" value="420"/><Workout workoutActivityType="HKWorkoutActivityTypeRunning" duration="30" startDate="2024-01-02 07:00:00 -0500" endDate="2024-01-02 07:30:00 -0500"/></HealthData>"#);
    assert_eq!(conn::detect(&root), Some("apple"));
    let r = run(&c, "apple", &[root.clone()]);
    assert_eq!(r.health.state, "ok", "{:?}", r.health);
    let s = &r.health.last.streams;
    for (k, n) in [("notes", 2), ("contacts", 1), ("photos", 1), ("health", 2)] { assert_eq!(s.get(k).copied(), Some(n), "{k}: {s:?}"); }
    let notes = files(&c.selfdir.join("apple-o/notes"), ".md");
    let n = notes.iter().map(|f| read_doc(f).unwrap()).find(|d| d.title == "Ideas").unwrap();
    assert_eq!(n.time.unwrap().to_rfc3339(), "2022-10-03T09:34:59+00:00");
    assert_eq!((n.extra["pinned"].as_bool(), n.extra["attachments"][0].as_str()), (Some(true), Some("sketch.jpg")));
    let ph = lines(&c.selfdir.join("apple-o/photos"));
    assert_eq!(ph[0]["time"], "2019-06-15T18:12:00Z");
    let he = lines(&c.selfdir.join("apple-o/health"));
    assert_eq!((he[0]["title"].as_str(), he[0]["time"].as_str()), (Some("StepCount"), Some("2024-01-01T13:00:00Z")));
}

#[test]
fn health_states_and_events() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let missing = t.path().join("nope.zip");
    let r = run(&c, "chatgpt", &[missing.clone()]);
    assert_eq!(r.health.state, "failing");
    assert_eq!(read_health(&c, "chatgpt-t").failures, 1);
    let evs = events(&c);
    assert_eq!(evs.last().unwrap().kind, "connector.health");
    assert_eq!(evs.last().unwrap().body["state"], "failing");
    for _ in 0..4 { run(&c, "chatgpt", &[missing.clone()]); }
    assert_eq!(read_health(&c, "chatgpt-t").state, "broken");
    // only transitions are announced: never→failing, failing→broken
    assert_eq!(events(&c).iter().filter(|e| e.kind == "connector.health").count(), 2);
}

#[test]
fn exec_wraps_a_tool() {
    let t = tempfile::tempdir().unwrap();
    let c = cx(&t);
    let mut s = Spec::new("fetcher", "exec", &[], Some("cloud".into()));
    s.cmd = vec!["sh".into(), "-c".into(), "mkdir -p \"$OUT/2024\" && echo photo > \"$OUT/2024/a.jpg\"".into()];
    let e = conn::build(&s, "test").unwrap();
    let r = run_once(&c, e.as_ref(), Backoff::default());
    assert_eq!((r.health.state.as_str(), r.health.last.new), ("ok", 1), "{:?}", r.health);
    assert!(c.inbox_root.join("cloud/live/fetcher/2024/a.jpg").exists());
    assert_eq!(run_once(&c, e.as_ref(), Backoff::default()).health.last.new, 0);
    s.cmd = vec!["sh".into(), "-c".into(), "echo 'Error: login required (2FA)' >&2; exit 3".into()];
    let r = run_once(&c, conn::build(&s, "test").unwrap().as_ref(), Backoff { tries: 1, ..Default::default() });
    assert_eq!(r.health.state, "auth_needed");
    s.cmd = vec!["sleep".into(), "5".into()];
    s.timeout = Some(0);
    let r = run_once(&c, conn::build(&s, "test").unwrap().as_ref(), Backoff { tries: 1, ..Default::default() });
    assert!(r.health.error.contains("timed out"), "{}", r.health.error);
}

#[test]
fn backoff_retries_transient_only() {
    let b = Backoff { base: Duration::from_millis(1), cap: Duration::from_millis(5), tries: 3 };
    let mut n = 0;
    let r = b.retry(|| { n += 1; if n < 3 { Err(ConnError::Transient("x".into())) } else { Ok(n) } }, |_| {});
    assert_eq!(r.unwrap(), 3);
    let mut m = 0;
    let r: Result<(), _> = b.retry(|| { m += 1; Err(ConnError::AuthNeeded("x".into())) }, |_| {});
    assert!(matches!(r, Err(ConnError::AuthNeeded(_))) && m == 1);
    for i in 0..30 { assert!(b.delay(i) <= Duration::from_millis(5)); }
}
