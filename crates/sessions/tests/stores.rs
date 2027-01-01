//! Every engine's store read from synthetic fixtures (no real sessions in git).
//! `tests/fixtures/home` keeps the dot-dirs as `dot-*` (the repo ignores `.claude/`); each test
//! copies it into a temp home with the real names.
use entity_proto::{LineType, SessionStatus};
use entity_sessions::{index, merge, pack, search, Index, Kind, Roots};
use std::io::Write;
use std::path::{Path, PathBuf};

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().replacen("dot-", ".", 1);
        let dst = to.join(name);
        if e.file_type().unwrap().is_dir() { copy(&e.path(), &dst) } else { std::fs::copy(e.path(), dst).unwrap(); }
    }
}

fn home() -> (tempfile::TempDir, Roots) {
    let d = tempfile::tempdir().unwrap();
    // Read CARGO_MANIFEST_DIR at runtime so test binaries cached in a shared target-dir
    // across git worktrees never point at a deleted worktree's fixtures.
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    copy(&Path::new(&manifest).join("tests/fixtures/home"), d.path());
    let roots = Roots { home: d.path().to_path_buf() };
    (d, roots)
}

fn at(s: &str) -> entity_proto::Time { chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc) }

const CLAUDE: &str = "11111111-1111-4111-8111-111111111111";
const CODEX: &str = "22222222-2222-4222-8222-222222222222";

fn claude_file(r: &Roots) -> PathBuf { r.home.join(format!(".claude/projects/-tmp-demo/{CLAUDE}.jsonl")) }

#[test]
fn discovers_every_store() {
    let (_d, r) = home();
    let kinds: Vec<Kind> = r.discover().into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds.iter().filter(|k| **k == Kind::Claude).count(), 2, "session + subagent");
    assert_eq!(kinds.iter().filter(|k| **k == Kind::Codex).count(), 1);
    assert_eq!(kinds.iter().filter(|k| **k == Kind::Gemini).count(), 2, "legacy json + jsonl");
}

#[test]
fn claude_facts_limit_and_usage() {
    let (_d, r) = home();
    let mut ix = Index::default();
    let changed = ix.refresh(&r, "mac", at("2026-11-29T10:01:00Z"));
    assert_eq!(changed.len(), 5);
    let s = ix.find(CLAUDE).unwrap();
    assert_eq!(s.engine, "claude");
    assert_eq!(s.node, "mac");
    assert_eq!(s.cwd.as_deref(), Some("/tmp/demo"));
    assert_eq!(s.title.as_deref(), Some("Greet function in hello.py"));
    assert_eq!(s.turns, 1, "the /clear echo is not a prompt");
    assert_eq!(s.first.as_deref(), Some("Add a greet function to hello.py"));
    assert_eq!((s.usage.input, s.usage.output, s.usage.cache_read, s.usage.cache_write), (10, 5, 100, 20), "one message id counted once");
    assert_eq!(s.limit.as_deref(), Some("five_hour"));
    assert_eq!(s.status, SessionStatus::Limited);
    assert_eq!(s.model.as_deref(), Some("claude-sonnet-4-6"));
    let sub = ix.find("agent-abc").unwrap();
    assert_eq!(sub.parent.as_deref(), Some(CLAUDE));
    assert_eq!(s.thing().kind, "session");
    assert_eq!(s.thing().hash, format!("session:claude:{CLAUDE}"));
}

#[test]
fn claude_is_read_incrementally_and_a_reply_clears_the_limit() {
    let (_d, r) = home();
    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T10:01:00Z"));
    assert!(ix.refresh(&r, "mac", at("2026-11-29T10:01:00Z")).is_empty(), "nothing changed");
    let mut f = std::fs::OpenOptions::new().append(true).open(claude_file(&r)).unwrap();
    // a half-written line is not read yet
    write!(f, r#"{{"type":"user","message":{{"role":"user","content":"go on"}},"timestamp":"2026-11-29T10:05:00.000Z","sessionId":"{CLAUDE}"}}"#).unwrap();
    ix.refresh(&r, "mac", at("2026-11-29T10:05:01Z"));
    assert_eq!(ix.find(CLAUDE).unwrap().turns, 1);
    writeln!(f).unwrap();
    writeln!(f, r#"{{"type":"assistant","message":{{"id":"msg_3","model":"claude-sonnet-4-6","stop_reason":"end_turn","content":[{{"type":"text","text":"Done."}}],"usage":{{"input_tokens":1,"output_tokens":2}}}},"timestamp":"2026-11-29T10:05:02.000Z","sessionId":"{CLAUDE}"}}"#).unwrap();
    let changed = ix.refresh(&r, "mac", at("2026-11-29T10:05:03Z"));
    let s = ix.find(CLAUDE).unwrap();
    assert_eq!(s.turns, 2);
    assert_eq!(s.usage.output, 7);
    assert!(s.limit.is_none());
    assert_eq!(s.status, SessionStatus::Waiting);
    assert!(changed.iter().any(|c| c.id == CLAUDE), "status changed Limited → Waiting");
    // the index survives a save/load
    let p = index::Index::path(&r.home.join(".entity"));
    ix.save(&p).unwrap();
    assert_eq!(Index::load(&p).sessions().len(), 5);
}

#[test]
fn running_while_mid_turn() {
    let (_d, r) = home();
    let mut f = std::fs::OpenOptions::new().append(true).open(claude_file(&r)).unwrap();
    writeln!(f, r#"{{"type":"user","message":{{"role":"user","content":"next step"}},"timestamp":"2026-11-29T16:00:00.000Z","sessionId":"{CLAUDE}"}}"#).unwrap();
    writeln!(f, r#"{{"type":"assistant","message":{{"id":"msg_9","model":"claude-sonnet-4-6","content":[{{"type":"tool_use","id":"t9","name":"Bash","input":{{"command":"ls"}}}}],"usage":{{}}}},"timestamp":"2026-11-29T16:00:01.000Z","sessionId":"{CLAUDE}"}}"#).unwrap();
    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T16:02:00Z"));
    assert_eq!(ix.find(CLAUDE).unwrap().status, SessionStatus::Running);
    ix.refresh(&r, "mac", at("2026-11-29T17:00:00Z"));
    assert_eq!(ix.find(CLAUDE).unwrap().status, SessionStatus::Waiting, "stalled mid-turn = needs the owner");
    ix.refresh(&r, "mac", at("2026-12-05T00:00:00Z"));
    assert_eq!(ix.find(CLAUDE).unwrap().status, SessionStatus::Done);
}

#[test]
fn codex_facts_and_titles() {
    let (_d, r) = home();
    let mut ix = Index::default();
    ix.refresh(&r, "box", at("2026-11-29T11:05:00Z"));
    let s = ix.find(CODEX).unwrap();
    assert_eq!(s.engine, "codex");
    assert_eq!(s.title.as_deref(), Some("Greet tests"));
    assert_eq!(s.cwd.as_deref(), Some("/tmp/demo"));
    assert_eq!(s.model.as_deref(), Some("gpt-5.5-codex"));
    assert_eq!(s.first.as_deref(), Some("Write tests for the greet function"));
    assert_eq!((s.usage.input, s.usage.cache_read, s.usage.output, s.usage.reasoning), (400, 600, 200, 100));
    assert!(!s.open && s.limit.is_none());
    assert_eq!(s.status, SessionStatus::Waiting);
    let (_, lines) = index::transcript(&s).unwrap();
    let types: Vec<LineType> = lines.iter().map(|l| l.r#type).collect();
    assert_eq!(types, [LineType::User, LineType::ToolCall, LineType::ToolResult, LineType::ToolCall, LineType::ToolResult, LineType::Text]);
    assert_eq!(lines[3].content["input"]["command"][0], "pytest", "json arguments are parsed");
}

#[test]
fn codex_limit_from_rate_window() {
    let (_d, r) = home();
    let p = r.home.join(format!(".codex/sessions/2026/11/29/rollout-2026-11-29T11-00-00-{CODEX}.jsonl"));
    let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
    writeln!(f, r#"{{"timestamp":"2026-11-29T11:10:00.000Z","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"primary":{{"used_percent":100.0,"resets_at":4102444800}},"rate_limit_reached_type":"rate_limit_reached"}}}}}}"#).unwrap();
    let mut ix = Index::default();
    ix.refresh(&r, "box", at("2026-11-29T11:11:00Z"));
    let s = ix.find(CODEX).unwrap();
    assert_eq!(s.status, SessionStatus::Limited);
    assert!(s.limited_until.is_some());
}

#[test]
fn gemini_both_formats_and_cwds() {
    let (_d, r) = home();
    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T13:01:00Z"));
    let legacy = ix.find("33333333").unwrap();
    assert_eq!(legacy.cwd.as_deref(), Some("/tmp/demo"), "sha256 folder resolved from a known cwd");
    assert_eq!(legacy.usage.output, 10);
    let (_, l) = index::transcript(&legacy).unwrap();
    assert_eq!(l.iter().map(|x| x.r#type).collect::<Vec<_>>(), [LineType::User, LineType::Text, LineType::ToolCall, LineType::ToolResult]);
    let new = ix.find("44444444").unwrap();
    assert_eq!(new.cwd.as_deref(), Some("/tmp/demo2"), "slug folder via projects.json");
    assert_eq!(new.title.as_deref(), Some("Rename greet"));
    assert_eq!(new.turns, 1, "the rewound prompt is gone");
    let (_, l) = index::transcript(&new).unwrap();
    assert_eq!(l.len(), 2);
    assert_eq!(l[1].content, "Renamed greet to hello.", "same id: last write wins");
}

#[test]
fn search_finds_words_titles_and_tools() {
    let (_d, r) = home();
    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T13:01:00Z"));
    let all = ix.sessions();
    let hits = search::search(&all, "pytest", 10);
    assert!(hits.iter().any(|h| h.session.id == CODEX && h.step.r#type == LineType::ToolCall));
    let hits = search::search(&all, "GREET tests", 10);
    assert!(hits.iter().any(|h| h.session.id == CODEX), "title match, case-insensitive");
    assert!(search::search(&all, "nothing-like-this", 10).is_empty());
}

#[test]
fn pack_carries_prompts_files_limit_and_tail() {
    let (_d, r) = home();
    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T10:01:00Z"));
    let (s, lines) = index::transcript(&ix.find(CLAUDE).unwrap()).unwrap();
    let p = pack::pack(&s, &lines, 4000);
    assert!(p.contains("Add a greet function to hello.py"));
    assert!(p.contains("- /tmp/demo/hello.py"));
    assert!(p.contains("five_hour limit"));
    assert!(p.contains("Working directory: /tmp/demo"));
    assert!(p.len() <= 4200);
    let small = pack::pack(&s, &lines, 600);
    assert!(small.contains("Add a greet function"), "prompts survive a tight budget");
    let (c, cl) = index::transcript(&ix.find(CODEX).unwrap()).unwrap();
    assert_eq!(pack::files(&cl), ["test_hello.py"], "apply_patch headers");
    let merged = merge(vec![lines.clone(), cl.clone()]);
    assert_eq!(merged.len(), lines.len() + cl.len());
    assert!(merged.windows(2).all(|w| w[0].time <= w[1].time));
    assert!(merged.iter().any(|l| l.agent == c.key()) && merged.iter().any(|l| l.agent == s.key()));
}

#[test]
fn cursor_and_antigravity_databases() {
    let (_d, r) = home();
    let dir = r.home.join("Library/Application Support/Cursor/User/globalStorage");
    std::fs::create_dir_all(&dir).unwrap();
    let c = rusqlite::Connection::open(dir.join("state.vscdb")).unwrap();
    c.execute_batch("create table cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);").unwrap();
    let put = |k: &str, v: serde_json::Value| { c.execute("insert into cursorDiskKV values (?1, ?2)", [k, &v.to_string()]).unwrap(); };
    put("composerData:c1", serde_json::json!({"composerId":"c1","name":"Fix layout","createdAt":1764410400000i64,"lastUpdatedAt":1764410460000i64,"status":"completed",
        "fullConversationHeadersOnly":[{"bubbleId":"b1","type":1},{"bubbleId":"b2","type":2}]}));
    put("composerData:c2", serde_json::json!({"composerId":"c2","fullConversationHeadersOnly":[]}));
    put("bubbleId:c1:b1", serde_json::json!({"type":1,"text":"center the header"}));
    put("bubbleId:c1:b2", serde_json::json!({"type":2,"text":"Centered it with flexbox."}));
    drop(c);
    let conv = r.home.join(".gemini/antigravity-cli/conversations");
    std::fs::create_dir_all(&conv).unwrap();
    let a = rusqlite::Connection::open(conv.join("55555555-5555-4555-8555-555555555555.db")).unwrap();
    a.execute_batch("create table steps (idx integer); insert into steps values (1),(2),(3);").unwrap();
    drop(a);
    std::fs::create_dir_all(r.home.join(".gemini/antigravity-cli/cache")).unwrap();
    std::fs::write(r.home.join(".gemini/antigravity-cli/cache/last_conversations.json"), r#"{"/tmp/demo":"55555555-5555-4555-8555-555555555555"}"#).unwrap();

    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-11-29T13:01:00Z"));
    let cur = ix.find("cursor:c1").unwrap();
    assert_eq!(cur.title.as_deref(), Some("Fix layout"));
    assert_eq!(cur.steps, 2);
    assert!(ix.find("cursor:c2").is_err(), "empty chats are skipped");
    let (_, l) = index::transcript(&cur).unwrap();
    assert_eq!(l.iter().map(|x| x.r#type).collect::<Vec<_>>(), [LineType::User, LineType::Text]);
    let agy = ix.find("antigravity:5555").unwrap();
    assert_eq!(agy.cwd.as_deref(), Some("/tmp/demo"));
    assert_eq!(agy.steps, 3);
}

#[test]
fn antigravity_full_transcript_hermes_t3_and_fts5() {
    let (_d, r) = home();

    // 1. Antigravity main app with conversation_summaries.db + brain transcript_full.jsonl + subagent
    let agy_root = r.home.join(".gemini/antigravity");
    std::fs::create_dir_all(agy_root.join("conversations")).unwrap();
    let sdb = rusqlite::Connection::open(agy_root.join("conversation_summaries.db")).unwrap();
    sdb.execute_batch(
        "CREATE TABLE conversation_summaries (conversation_id text, title text, workspace_uris text, step_count integer, last_modified_time text, parent_conversation_id text);
         INSERT INTO conversation_summaries VALUES ('aaaa1111-1111-4111-8111-111111111111', 'Review Code X Project Findings', '[\"file:///Users/me/Documents/Redshift%20Curvature%20Theory\"]', 10, '2026-12-08 00:30:00+00:00', '');
         INSERT INTO conversation_summaries VALUES ('bbbb2222-2222-4222-8222-222222222222', '', '[\"file:///Users/me/Documents/Redshift%20Curvature%20Theory\"]', 4, '2026-12-07 03:00:00+00:00', 'aaaa1111-1111-4111-8111-111111111111');",
    ).unwrap();
    drop(sdb);
    std::fs::write(agy_root.join("conversations/aaaa1111-1111-4111-8111-111111111111.db"), b"").unwrap();
    std::fs::write(agy_root.join("conversations/bbbb2222-2222-4222-8222-222222222222.db"), b"").unwrap();
    let logs = agy_root.join("brain/aaaa1111-1111-4111-8111-111111111111/.system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("transcript_full.jsonl"),
        concat!(
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-08T00:00:00Z","content":"<USER_REQUEST>\nCheck the Kretschmann redshift gate\n</USER_REQUEST>"}"#, "\n",
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-08T00:01:00Z","model":"gemini-4-neon","input_tokens":50,"output_tokens":20,"content":"Verified the Kretschmann scalar gate in Vaidya spacetime."}"#, "\n"
        ),
    ).unwrap();

    // 2. Hermes state.db
    std::fs::create_dir_all(r.home.join(".hermes")).unwrap();
    let hdb = rusqlite::Connection::open(r.home.join(".hermes/state.db")).unwrap();
    hdb.execute_batch(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT NOT NULL, model TEXT, parent_session_id TEXT, started_at REAL, ended_at REAL, last_activity_at REAL, message_count INTEGER, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_write_tokens INTEGER, reasoning_tokens INTEGER, cwd TEXT, title TEXT, hidden INTEGER DEFAULT 0);
         CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, content TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL);
         INSERT INTO sessions VALUES ('h1', 'webui', 'claude-sonnet', NULL, 1791700000.0, NULL, 1791700100.0, 2, 100, 40, 0, 0, 0, '/home/user01/workspace', 'Shopify MCP setup', 0);
         INSERT INTO sessions VALUES ('h_cron', 'cron', 'claude-sonnet', NULL, 1791700000.0, NULL, 1791700050.0, 1, 10, 5, 0, 0, 0, NULL, 'nightly tick', 0);
         INSERT INTO messages (session_id, role, content, timestamp) VALUES ('h1', 'user', 'Hey set Shopify MCP on backdesk', 1791700000.0);
         INSERT INTO messages (session_id, role, content, timestamp) VALUES ('h1', 'assistant', 'Configured Shopify MCP cleanly.', 1791700060.0);
         INSERT INTO messages (session_id, role, content, timestamp) VALUES ('h_cron', 'assistant', 'cron ok', 1791700050.0);",
    ).unwrap();
    drop(hdb);

    // 3. T3 Code statev2.sqlite (1 native thread + 1 untouched import skipped)
    std::fs::create_dir_all(r.home.join(".t3/userdata")).unwrap();
    let tdb = rusqlite::Connection::open(r.home.join(".t3/userdata/statev2.sqlite")).unwrap();
    tdb.execute_batch(
        "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT, workspace_root TEXT);
         CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT, default_provider TEXT, created_at TEXT, updated_at TEXT, archived_at TEXT, deleted_at TEXT);
         CREATE TABLE orchestration_v2_projection_runs (run_id TEXT PRIMARY KEY, thread_id TEXT);
         CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY, thread_id TEXT, role TEXT, created_at TEXT, payload_json TEXT, search_text TEXT);
         INSERT INTO projection_projects VALUES ('p1', 'Entity', '/Users/me/Documents/entity');
         INSERT INTO orchestration_v2_projection_threads VALUES ('t3-native-1', 'p1', 'Unified OS chat', 'antigravity', '2026-12-12T20:00:00Z', '2026-12-12T20:05:00Z', NULL, NULL);
         INSERT INTO orchestration_v2_projection_threads VALUES ('import:codex:old', 'p1', 'Old import', 'codex', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', NULL, NULL);
         INSERT INTO orchestration_v2_projection_runs VALUES ('r1', 't3-native-1');
         INSERT INTO orchestration_v2_projection_messages VALUES ('m1', 't3-native-1', 'user', '2026-12-12T20:00:00Z', '{\"text\":\"Build bitter-lesson recall\"}', NULL);
         INSERT INTO orchestration_v2_projection_messages VALUES ('m2', 't3-native-1', 'assistant', '2026-12-12T20:01:00Z', '{\"text\":\"Shipping FTS5 recall now.\"}', NULL);
         INSERT INTO orchestration_v2_projection_messages VALUES ('m3', 'import:codex:old', 'user', '2026-12-01T00:00:00Z', '{\"text\":\"skip me\"}', NULL);",
    ).unwrap();
    drop(tdb);

    let mut ix = Index::default();
    ix.refresh(&r, "mac", at("2026-12-12T20:10:00Z"));

    let agy = ix.find("antigravity:aaaa1111").unwrap();
    assert_eq!(agy.title.as_deref(), Some("Review Code X Project Findings"));
    assert_eq!(agy.cwd.as_deref(), Some("/Users/me/Documents/Redshift Curvature Theory"));
    assert!(agy.parent.is_none());
    let (_, alines) = index::transcript(&agy).unwrap();
    assert_eq!(alines.len(), 2);
    assert_eq!(alines[0].content, "Check the Kretschmann redshift gate");

    let sub = ix.find("antigravity:bbbb2222").unwrap();
    assert_eq!(sub.parent.as_deref(), Some("aaaa1111-1111-4111-8111-111111111111"));

    let h = ix.find("hermes:h1").unwrap();
    assert_eq!(h.title.as_deref(), Some("Shopify MCP setup"));
    assert!(!h.headless());
    let (_, hlines) = index::transcript(&h).unwrap();
    assert_eq!(hlines.len(), 2);
    assert!(ix.find("hermes:h_cron").unwrap().headless());

    let t3s = ix.find("t3:t3-native-1").unwrap();
    assert_eq!(t3s.cwd.as_deref(), Some("/Users/me/Documents/entity"));
    assert!(ix.find("t3:import:codex:old").is_err(), "untouched import shell skipped");
    let (_, tlines) = index::transcript(&t3s).unwrap();
    assert_eq!(tlines.len(), 2);

    // 4. FTS5 search across all engines
    let mut fts = entity_sessions::FtsIndex::open(&r.home.join(".entity/sessions/search.sqlite")).unwrap();
    let indexed = fts.sync(&ix.sessions()).unwrap();
    assert!(indexed >= 8);
    assert_eq!(fts.sync(&ix.sessions()).unwrap(), 0, "incremental no-op on second sync");

    let hits = fts.search("Kretschmann", Some("Redshift"), Some("antigravity"), false, 10).unwrap();
    assert_eq!(hits.len(), 2, "both user and assistant steps match Kretschmann");
    assert_eq!(hits[0].project, "Redshift Curvature Theory");

    let h_hits = fts.search("Shopify", None, Some("hermes"), false, 10).unwrap();
    assert!(!h_hits.is_empty());
    assert_eq!(h_hits[0].session_key, "hermes:h1");

    let t_hits = fts.search("FTS5 recall", Some("Entity"), Some("t3"), false, 10).unwrap();
    assert_eq!(t_hits.len(), 1);
    assert_eq!(t_hits[0].session_key, "t3:t3-native-1");
}
