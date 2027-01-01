//! `entity sessions`: the owner's coding-agent sessions (Claude Code, Codex, Gemini, Antigravity,
//! Cursor) on every node, from one place.
//!
//! ```text
//! entity sessions [list] [--all] [--engine e] [--status s] [--on local,backdesk] [--json] [-n N]
//! entity sessions search <words…> [--on host] [--json]
//! entity sessions show <id> [<id>…] [-n N] [--json]      two ids = one merged view, by time
//! entity sessions tail <id>                              follow it live
//! entity sessions continue <id> --engine codex[,agy,…] [--text "…"] [--cwd dir] [--native] [--dry]
//! ```
//!
//! `continue` hands the session to another engine: a handoff pack (every prompt, touched files, the
//! newest steps) is the new run's first context. Same engine on the same node = native resume
//! (Claude forks, so the original file is left as it was). An engine that hits its limit hands on
//! to the next one in the list, with what it did so far. Every run is an entity agent with its
//! own transcript (`agents/<id>.jsonl`), and `session.continued` is logged.
//!
//! `--on host` runs the same command on another node over ssh (its `entity` binary, read-only on
//! its stores); the phone path is the `session.continue` event over the wire (body/sessions.rs).
use entity_engines::{finish, Engine, EngineError, Part, Task};
use entity_kernel::Transcript;
use entity_proto::{Event, LineType, Session, SessionStatus, TranscriptLine};
use entity_sessions::{index, pack, project_name, FtsIndex, Index, Roots};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const USAGE: &str = "usage: entity sessions [list] [--all] [--engine e] [--project p] [--status s] [--on local,host] [--json] [-n N]\n       entity sessions search <words…> [--project p] [--engine e] [--all] [-n N] [--on host] [--json]\n       entity sessions show <id> [<id>…] [-n N] [--json] | pack <id> [--budget N] | tail <id> | index\n       entity sessions continue <id> --engine codex[,agy,claude…] [--text \"…\"] [--cwd dir] [--native] [--dry]";

/// The remote `entity` binary `--on host` runs (ENTITY_REMOTE_BIN, default where deploy puts it).
fn remote_bin() -> String { std::env::var("ENTITY_REMOTE_BIN").unwrap_or_else(|_| "~/entity-dev/bin/entity".into()) }

/// Local home plus any mirrored node homes (`ENTITY_EXTRA_HOMES=node=/path,...` or `<data>/in/mac-home`).
pub fn homes_for(data: &Path, node: &str) -> Vec<(String, PathBuf)> {
    let mut out = vec![(node.to_string(), Roots::home().home)];
    if let Ok(raw) = std::env::var("ENTITY_EXTRA_HOMES") {
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((n, p)) = part.split_once('=') {
                let pb = PathBuf::from(p.trim());
                if pb.is_dir() && !out.iter().any(|(_, x)| x == &pb) {
                    out.push((n.trim().to_string(), pb));
                }
            }
        }
    }
    let mac_home = data.join("in/mac-home");
    if mac_home.is_dir() && !out.iter().any(|(_, x)| x == &mac_home) {
        out.push(("book".into(), mac_home));
    }
    out
}

/// Refresh this node's index (incremental, across local + mirrored homes) and return every session in it.
pub fn local(data: &Path, node: &str) -> anyhow::Result<Vec<Session>> {
    let path = Index::path(data);
    let mut ix = Index::load(&path);
    ix.refresh_homes(&homes_for(data, node), entity_proto::now());
    if let Err(e) = ix.save(&path) { eprintln!("sessions: index not saved: {e}"); }
    Ok(ix.sessions())
}

pub fn find(data: &Path, node: &str, q: &str) -> anyhow::Result<Session> {
    let path = Index::path(data);
    let mut ix = Index::load(&path);
    ix.refresh_homes(&homes_for(data, node), entity_proto::now());
    let _ = ix.save(&path);
    ix.find(q)
}

/// Take `--flag value` out of args.
fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    if i + 1 >= args.len() { args.remove(i); return None; }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn take_bool(args: &mut Vec<String>, flag: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != flag);
    args.len() != n
}

pub async fn main(data: &Path, node: &str, mut args: Vec<String>) -> anyhow::Result<()> {
    let on = take(&mut args, "--on");
    let json_out = take_bool(&mut args, "--json");
    let cmd = if args.first().is_some_and(|a| !a.starts_with('-')) { args.remove(0) } else { "list".into() };
    // Anything but list on another node: run it there.
    if let Some(host) = on.as_deref().filter(|h| *h != "local" && cmd != "list") {
        let mut rest = vec![cmd.clone()];
        rest.extend(args.iter().cloned());
        if json_out { rest.push("--json".into()); }
        return remote_passthrough(host, &rest);
    }
    match cmd.as_str() {
        "list" | "ls" => list(data, node, on.as_deref().unwrap_or("local"), args, json_out),
        "search" | "find" => {
            let n = take(&mut args, "-n").and_then(|s| s.parse().ok()).unwrap_or(25);
            let project = take(&mut args, "--project");
            let engine = take(&mut args, "--engine");
            let all_flag = take_bool(&mut args, "--all");
            let q = args.join(" ");
            anyhow::ensure!(!q.trim().is_empty(), USAGE);
            let all = local(data, node)?;
            let mut fts = FtsIndex::open(&FtsIndex::path(data))?;
            let _ = fts.sync(&all);
            let hits = fts.search(&q, project.as_deref(), engine.as_deref(), all_flag, n)?;
            if json_out { println!("{}", serde_json::to_string(&hits)?); return Ok(()); }
            for h in &hits {
                let sid = h.session_key.split_once(':').map(|(_, rest)| rest).unwrap_or(&h.session_key);
                println!("{:<11} {:<8} {:<22} {:<10}  {}", h.engine, clipc(&h.node, 8), clipc(&h.project, 22), short_id(sid), clipc(&h.snippet, 120));
            }
            eprintln!("{} hits", hits.len());
            Ok(())
        }
        "index" => {
            let all = local(data, node)?;
            let mut fts = FtsIndex::open(&FtsIndex::path(data))?;
            let reindexed = fts.sync(&all)?;
            if json_out {
                println!("{}", json!({"sessions": all.len(), "reindexed": reindexed}));
            } else {
                eprintln!("indexed {} sessions ({reindexed} updated) | {}", all.len(), counts(&all));
            }
            Ok(())
        }
        "pack" => {
            let budget = take(&mut args, "--budget").and_then(|s| s.parse().ok()).unwrap_or(pack::DEFAULT_BUDGET);
            anyhow::ensure!(!args.is_empty(), USAGE);
            let s = find(data, node, &args[0])?;
            let (full, lines) = index::transcript(&s)?;
            println!("{}", pack::pack(&full, &lines, budget));
            Ok(())
        }
        "show" | "cat" => {
            let n = take(&mut args, "-n").and_then(|s| s.parse().ok()).unwrap_or(40usize);
            anyhow::ensure!(!args.is_empty(), USAGE);
            let mut all = vec![];
            for q in &args {
                let s = find(data, node, q)?;
                let (full, lines) = index::transcript(&s)?;
                if !json_out { println!("{}", header(&full)); }
                all.push(lines);
            }
            let lines = entity_sessions::merge(all);
            let skip = lines.len().saturating_sub(n);
            if json_out { println!("{}", serde_json::to_string(&lines[skip..])?); return Ok(()); }
            if skip > 0 { println!("   … {skip} earlier steps (-n to see more)"); }
            let many = args.len() > 1;
            for l in &lines[skip..] { if let Some(s) = show_step(l, many) { println!("{s}"); } }
            Ok(())
        }
        "tail" | "follow" => {
            anyhow::ensure!(!args.is_empty(), USAGE);
            let s = find(data, node, &args[0])?;
            tail(&s).await
        }
        "continue" | "handoff" => {
            let engines = take(&mut args, "--engine").unwrap_or_else(|| "claude,codex,agy".into());
            let text = take(&mut args, "--text");
            let cwd = take(&mut args, "--cwd").map(PathBuf::from);
            let budget = take(&mut args, "--budget").and_then(|s| s.parse().ok()).unwrap_or(pack::DEFAULT_BUDGET);
            let native = take_bool(&mut args, "--native");
            let dry = take_bool(&mut args, "--dry");
            anyhow::ensure!(!args.is_empty(), USAGE);
            let s = find(data, node, &args[0])?;
            let (full, lines) = index::transcript(&s)?;
            let req = Handoff { engines: engines.split(',').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect(), text, cwd, budget, native, ..Default::default() };
            if dry {
                println!("{}", pack::pack(&full, &lines, budget));
                return Ok(());
            }
            let data2 = data.to_path_buf();
            let out = handoff(data, node, &full, &lines, &req, &entity_engines::by_name, &|ev| { let _ = entity_kernel::inbox_push(&data2, &ev); }, &mut |l| {
                if let Some(s) = show_step(l, false) { println!("{s}"); }
            }).await?;
            eprintln!("{} → {} session {} ({} handoff{})", full.key(), out.engine, out.session.as_deref().unwrap_or("?"), out.hops, if out.hops == 1 { "" } else { "s" });
            Ok(())
        }
        _ => { eprintln!("{USAGE}"); std::process::exit(2) }
    }
}

fn list(data: &Path, node: &str, on: &str, mut args: Vec<String>, json_out: bool) -> anyhow::Result<()> {
    let all_flag = take_bool(&mut args, "--all");
    let engine = take(&mut args, "--engine");
    let project = take(&mut args, "--project");
    let status = take(&mut args, "--status");
    let n = take(&mut args, "-n").and_then(|s| s.parse().ok()).unwrap_or(if all_flag { usize::MAX } else { 30 });
    let mut sessions = vec![];
    for host in on.split(',').map(str::trim).filter(|h| !h.is_empty()) {
        if host == "local" { sessions.extend(local(data, node)?); continue; }
        match remote_list(host) {
            Ok(v) => sessions.extend(v),
            Err(e) => eprintln!("sessions: {host}: {e}"),
        }
    }
    sessions.sort_by(|a, b| b.last.cmp(&a.last));
    let shown: Vec<&Session> = sessions.iter()
        .filter(|s| all_flag || (s.parent.is_none() && !s.headless()))
        .filter(|s| engine.as_deref().is_none_or(|e| s.engine == e))
        .filter(|s| project.as_deref().is_none_or(|p| {
            let pl = p.to_lowercase();
            project_name(s.cwd.as_deref(), &s.engine).to_lowercase().contains(&pl)
                || s.cwd.as_deref().unwrap_or("").to_lowercase().contains(&pl)
        }))
        .filter(|s| status.as_deref().is_none_or(|st| format!("{:?}", s.status).eq_ignore_ascii_case(st)))
        .take(n).collect();
    if json_out {
        println!("{}", serde_json::to_string(&shown)?);
        return Ok(());
    }
    let now = entity_proto::now();
    for s in &shown {
        println!("{} {:<11} {:<9} {:>4}  {:<28} {}  {}",
            glyph(s.status), s.engine, clipc(&s.node, 9), age(s.last.map(|l| now - l)), clipc(&tilde(s.cwd.as_deref().unwrap_or("")), 28),
            clipc(s.title.as_deref().or(s.first.as_deref()).unwrap_or("·"), 60), short_id(&s.id));
    }
    eprintln!("{}", counts(&sessions));
    Ok(())
}

/// "812 sessions · claude 728 · codex 84 | ▶ 2 ◆ 5 ■ 1 · 804 | mac 812"
pub fn counts(sessions: &[Session]) -> String {
    use std::collections::BTreeMap;
    let mut by: [BTreeMap<String, usize>; 3] = Default::default();
    let quiet = sessions.iter().filter(|s| s.parent.is_some() || s.headless()).count();
    for s in sessions {
        *by[0].entry(s.engine.clone()).or_default() += 1;
        *by[1].entry(format!("{} {:?}", glyph(s.status), s.status).to_lowercase()).or_default() += 1;
        *by[2].entry(s.node.clone()).or_default() += 1;
    }
    let j = |m: &BTreeMap<String, usize>| m.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(" · ");
    format!("{} sessions ({quiet} subagent/headless, --all shows them) | {} | {} | {}", sessions.len(), j(&by[0]), j(&by[1]), j(&by[2]))
}

fn remote_list(host: &str) -> anyhow::Result<Vec<Session>> {
    let out = std::process::Command::new("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", host, &format!("{} sessions list --json", remote_bin())])
        .stdin(std::process::Stdio::null()).output()?;
    anyhow::ensure!(out.status.success(), "ssh {host}: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn remote_passthrough(host: &str, args: &[String]) -> anyhow::Result<()> {
    let quoted: Vec<String> = args.iter().map(|a| format!("'{}'", a.replace('\'', "'\\''"))).collect();
    let st = std::process::Command::new("ssh").args(["-o", "BatchMode=yes", host, &format!("{} sessions {}", remote_bin(), quoted.join(" "))]).status()?;
    std::process::exit(st.code().unwrap_or(1));
}

fn glyph(s: SessionStatus) -> &'static str {
    match s { SessionStatus::Running => "▶", SessionStatus::Waiting => "◆", SessionStatus::Limited => "■", SessionStatus::Done => "·" }
}

fn short_id(id: &str) -> String { id.chars().take(8).collect() }

fn clipc(s: &str, n: usize) -> String {
    if s.chars().count() <= n { return s.replace('\n', " "); }
    format!("{}…", s.chars().take(n - 1).collect::<String>().replace('\n', " "))
}

fn tilde(p: &str) -> String {
    match std::env::var("HOME") { Ok(h) if !h.is_empty() && p.starts_with(&h) => format!("~{}", &p[h.len()..]), _ => p.into() }
}

fn age(d: Option<chrono::Duration>) -> String {
    let Some(d) = d else { return "?".into() };
    let m = d.num_minutes().max(0);
    if m < 60 { format!("{m}m") } else if m < 48 * 60 { format!("{}h", m / 60) } else { format!("{}d", m / 1440) }
}

fn header(s: &Session) -> String {
    format!("{} {} {} on {} · {} · {} turns · {} tokens{}\n  {}",
        glyph(s.status), s.engine, s.id, s.node, tilde(s.cwd.as_deref().unwrap_or("?")), s.turns, s.usage.total(),
        s.limit.as_ref().map(|l| format!(" · limit {l}")).unwrap_or_default(),
        s.title.as_deref().or(s.first.as_deref()).unwrap_or(""))
}

pub fn show_step(l: &TranscriptLine, tag: bool) -> Option<String> {
    let t = l.time.with_timezone(&chrono::Local).format("%H:%M");
    let who = if tag { format!("{} ", l.agent.split(':').next().unwrap_or("")) } else { String::new() };
    let body = entity_sessions::text_of(l).replace('\n', " ");
    let line = match l.r#type {
        LineType::User => format!("you    › {}", clipc(&body, 300)),
        LineType::Text => format!("agent  › {}", clipc(&body, 300)),
        LineType::ToolCall => format!("  tool · {}", clipc(&body, 140)),
        LineType::ToolResult => format!("       ← {}", clipc(&body, 100)),
        LineType::Done => format!("  done ✓ {}", clipc(l.content["text"].as_str().unwrap_or(""), 200)),
        LineType::Spawn => format!("  from ⇢ {}", clipc(&l.content.to_string(), 200)),
    };
    Some(format!("{t} {who}{line}"))
}

async fn tail(s: &Session) -> anyhow::Result<()> {
    let (full, lines) = index::transcript(s)?;
    println!("{}", header(&full));
    for l in lines.iter().rev().take(10).collect::<Vec<_>>().into_iter().rev() { if let Some(x) = show_step(l, false) { println!("{x}"); } }
    let kind = entity_sessions::Kind::parse(&s.engine).unwrap_or(entity_sessions::Kind::Claude);
    let mut seen = lines.len();
    let path = PathBuf::from(&s.path);
    let mut offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let mut scratch = full.clone();
    let mut r = entity_sessions::reader(kind, "");
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if kind.incremental() {
            let mut new = vec![];
            offset = entity_sessions::follow::each_line(&path, offset, |raw| new.extend(r.line(raw, &mut scratch)))?;
            for l in new { if let Some(x) = show_step(&l, false) { println!("{x}"); } }
        } else if let Ok((_, all)) = index::transcript(s) {
            for l in all.iter().skip(seen) { if let Some(x) = show_step(l, false) { println!("{x}"); } }
            seen = seen.max(all.len());
        }
    }
}

/// What to continue with.
#[derive(Debug, Clone, Default)]
pub struct Handoff {
    /// Engines to try in order (`by_name` names); the next one takes over when one is limited or missing.
    pub engines: Vec<String>,
    /// The owner's next message; default: carry on.
    pub text: Option<String>,
    pub cwd: Option<PathBuf>,
    pub budget: usize,
    /// Allow a native resume that appends to the original session (Codex/Gemini/agy); Claude always forks.
    pub native: bool,
    /// Resume natively even while the original session is running.
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome { pub engine: String, pub session: Option<String>, pub text: String, pub agent: String, pub hops: usize }

/// The engine family of an engine or session name: claude, codex, gemini, agy.
pub fn family(name: &str) -> &str {
    let head = name.split(':').next().unwrap_or(name);
    match head {
        "codex" => "codex",
        "gemini" => "gemini",
        "agy" | "antigravity" => "agy",
        "cmd" | "fake" => head,
        _ => "claude",
    }
}

pub type MakeEngine = dyn Fn(&str) -> Arc<dyn Engine> + Send + Sync;

/// Continue `s` (steps `lines`) in the first engine of `req.engines` that gets through.
/// Steps go to `on_line` and to the agent's transcript; `emit` gets `session.handoff` / `session.continued`.
#[allow(clippy::too_many_arguments)]
pub async fn handoff(data: &Path, node: &str, s: &Session, lines: &[TranscriptLine], req: &Handoff, make: &MakeEngine, emit: &(dyn Fn(Event) + Send + Sync), on_line: &mut (dyn FnMut(&TranscriptLine) + Send)) -> anyhow::Result<Outcome> {
    anyhow::ensure!(!req.engines.is_empty(), "no engine to continue with");
    let agent = format!("handoff-{}", ulid::Ulid::new().to_string().to_lowercase());
    let mut tr = Transcript::open(data, &agent)?;
    let budget = if req.budget == 0 { pack::DEFAULT_BUDGET } else { req.budget };
    let base = pack::pack(s, lines, budget);
    let cwd = req.cwd.clone().or_else(|| s.cwd.clone().map(PathBuf::from).filter(|p| p.is_dir()));
    let mut so_far: Vec<String> = vec![];
    let mut last_err = None;
    for (hop, name) in req.engines.iter().enumerate() {
        let engine = make(name);
        let ename = engine.name();
        let same = family(&ename) == family(&s.engine) && s.node == node;
        let claude = family(&ename) == "claude";
        let native = same && (claude || req.native) && (req.force || s.status != SessionStatus::Running || claude);
        let mut task = Task {
            agent: agent.clone(),
            parent: Some(s.key()),
            brief: req.text.clone().unwrap_or_else(|| "Continue the work.".into()),
            tools: crate::WORKER_TOOLS.iter().map(|t| t.to_string()).collect(),
            cwd: cwd.clone(),
            ..Default::default()
        };
        if native && hop == 0 {
            task.resume = Some(s.id.clone());
            task.fork = claude;
        } else {
            let mut p = base.clone();
            if !so_far.is_empty() {
                p += &format!("\n## Then {} engine(s) tried and stopped on a limit; their steps:\n{}\n", so_far.len(), so_far.join("\n"));
            }
            task.context = vec![Part::stable("handoff", p)];
        }
        let first = TranscriptLine { time: entity_proto::now(), agent: agent.clone(), parent: Some(s.key()), model: ename.clone(), r#type: LineType::Spawn,
            content: json!({"from": s.key(), "node": s.node, "engine": ename, "native": task.resume.is_some(), "hop": hop}), fork_at: None };
        tr.write(&first)?;
        on_line(&first);
        emit(Event::new(node, "sessions", "session.handoff", json!({"from": s.key(), "engine": ename, "agent": agent, "hop": hop, "native": task.resume.is_some()})));
        let mut seen: Vec<String> = vec![];
        let result = finish(engine.run(task), |l| {
            let _ = tr.write(l);
            if let Some(x) = show_step(l, false) { seen.push(x); }
            on_line(l);
        }).await;
        match result {
            Ok((text, session)) => {
                emit(Event::new(node, "sessions", "session.continued", json!({"from": s.key(), "engine": ename, "session": session, "agent": agent, "ok": true, "hops": hop, "text": entity_sessions::clip(&text, 400)})));
                return Ok(Outcome { engine: ename, session, text, agent, hops: hop });
            }
            Err(e @ (EngineError::Limited { .. } | EngineError::Missing { .. })) => {
                eprintln!("sessions: {e}; handing on");
                let tail = seen.len().saturating_sub(20);
                so_far.push(format!("### {ename} ({e})\n{}", seen[tail..].join("\n")));
                last_err = Some(e);
            }
            Err(e) => {
                emit(Event::new(node, "sessions", "session.continued", json!({"from": s.key(), "engine": ename, "agent": agent, "ok": false, "error": e.to_string()})));
                return Err(e.into());
            }
        }
    }
    let e = last_err.map(|e| e.to_string()).unwrap_or_default();
    emit(Event::new(node, "sessions", "session.continued", json!({"from": s.key(), "agent": agent, "ok": false, "limited": true, "error": e})));
    anyhow::bail!("every engine was limited or missing: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use entity_engines::Fake;
    use std::sync::Mutex;

    fn session() -> (Session, Vec<TranscriptLine>) {
        let s = Session { id: "abc".into(), engine: "claude".into(), node: "mac".into(), path: "/x".into(), cwd: Some("/nonexistent".into()), limit: Some("five_hour".into()), ..Default::default() };
        let l = TranscriptLine { time: entity_proto::now(), agent: s.key(), parent: None, model: "claude".into(), r#type: LineType::User, content: json!("make the thing"), fork_at: None };
        (s, vec![l])
    }

    #[tokio::test]
    async fn limited_engine_hands_on_to_the_next() {
        let d = tempfile::tempdir().unwrap();
        let (s, lines) = session();
        let seen_ctx = Arc::new(Mutex::new(String::new()));
        let seen2 = seen_ctx.clone();
        let make = move |n: &str| -> Arc<dyn Engine> {
            let seen = seen2.clone();
            if n == "codex" {
                Fake::new(|_| Err(EngineError::Limited { engine: "codex".into(), message: "usage limit".into(), resets_at: None }))
            } else {
                Fake::new(move |t: &Task| { *seen.lock().unwrap() = t.flat_prompt(); Ok("done it".into()) })
            }
        };
        let events = Arc::new(Mutex::new(vec![]));
        let ev2 = events.clone();
        let mut steps = 0;
        let req = Handoff { engines: vec!["codex".into(), "agy".into()], ..Default::default() };
        let out = handoff(d.path(), "mac", &s, &lines, &req, &make, &move |e| ev2.lock().unwrap().push(e), &mut |_| steps += 1).await.unwrap();
        assert_eq!(out.hops, 1);
        assert_eq!(out.text, "done it");
        let ctx = seen_ctx.lock().unwrap().clone();
        assert!(ctx.contains("make the thing") && ctx.contains("five_hour limit"), "the pack went in");
        assert!(ctx.contains("tried and stopped on a limit"), "the limited try is reported");
        let kinds: Vec<String> = events.lock().unwrap().iter().map(|e| e.kind.clone()).collect();
        assert_eq!(kinds, ["session.handoff", "session.handoff", "session.continued"]);
        let tr = entity_kernel::read_jsonl::<TranscriptLine>(&entity_kernel::transcript_path(d.path(), &out.agent));
        assert_eq!(tr.first().unwrap().r#type, LineType::Spawn);
        assert_eq!(tr.last().unwrap().r#type, LineType::Done);
        assert!(steps >= 4);
    }

    #[tokio::test]
    async fn same_engine_resumes_natively_and_claude_forks() {
        let d = tempfile::tempdir().unwrap();
        let (s, lines) = session();
        let got = Arc::new(Mutex::new(None));
        let g2 = got.clone();
        let make = move |_: &str| -> Arc<dyn Engine> {
            let g = g2.clone();
            Arc::new(Named("claude", Fake::new(move |t: &Task| { *g.lock().unwrap() = Some((t.resume.clone(), t.fork, t.context.len())); Ok("ok".into()) })))
        };
        let req = Handoff { engines: vec!["claude".into()], ..Default::default() };
        handoff(d.path(), "mac", &s, &lines, &req, &make, &|_| {}, &mut |_| {}).await.unwrap();
        assert_eq!(*got.lock().unwrap(), Some((Some("abc".into()), true, 0)));
        // another node: no native resume, the pack goes in
        let req = Handoff { engines: vec!["claude".into()], ..Default::default() };
        handoff(d.path(), "backdesk", &s, &lines, &req, &make, &|_| {}, &mut |_| {}).await.unwrap();
        assert_eq!(*got.lock().unwrap(), Some((None, false, 1)));
    }

    #[tokio::test]
    async fn all_limited_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let (s, lines) = session();
        let make = |_: &str| -> Arc<dyn Engine> { Fake::new(|_| Err(EngineError::Limited { engine: "x".into(), message: "quota".into(), resets_at: None })) };
        let req = Handoff { engines: vec!["codex".into(), "agy".into()], ..Default::default() };
        assert!(handoff(d.path(), "mac", &s, &lines, &req, &make, &|_| {}, &mut |_| {}).await.is_err());
    }

    /// A fake engine that reports a given name (so the family logic is exercised).
    struct Named(&'static str, Arc<Fake>);
    impl Engine for Named {
        fn name(&self) -> String { self.0.into() }
        fn run(&self, t: Task) -> entity_engines::Run { self.1.run(t) }
    }

    #[test]
    fn families() {
        assert_eq!(family("claude:haiku"), "claude");
        assert_eq!(family("sonnet"), "claude");
        assert_eq!(family("codex:gpt-5"), "codex");
        assert_eq!(family("antigravity"), "agy");
        assert_eq!(family("agy"), "agy");
    }

    #[test]
    fn counts_line() {
        let s = |e: &str, n: &str| Session { engine: e.into(), node: n.into(), ..Default::default() };
        let c = counts(&[s("claude", "mac"), s("codex", "mac"), s("claude", "backdesk")]);
        assert!(c.starts_with("3 sessions (0 subagent/headless, --all shows them) | claude 2 · codex 1"));
        assert!(c.ends_with("backdesk 1 · mac 2"));
    }
}
