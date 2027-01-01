//! T3 Code (`~/.t3/userdata/statev2.sqlite`): reads native T3 threads (and imported threads that
//! received new runs inside T3) from `orchestration_v2_projection_threads` +
//! `orchestration_v2_projection_messages`. Pure unmodified `import:*` shells with 0 native runs are
//! skipped because their underlying Codex/Claude stores are already indexed directly.
use crate::{prompt, seen, step, time};
use entity_proto::{LineType, Session, TranscriptLine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn dbs(home: &Path) -> Vec<PathBuf> {
    let p = home.join(".t3/userdata/statev2.sqlite");
    if p.is_file() { vec![p] } else { vec![] }
}

fn msg_text(payload_json: &str, search_text: Option<&str>) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(payload_json) {
        if let Some(t) = v["text"].as_str() {
            if !t.trim().is_empty() { return t.to_string(); }
        }
    }
    search_text.unwrap_or_default().to_string()
}

pub fn sessions(db: &Path, node: &str) -> anyhow::Result<Vec<Session>> {
    let c = crate::cursor::ro_live(db)?;
    let mut msg_counts: HashMap<String, (u64, u64, Option<String>)> = HashMap::new();
    if let Ok(mut mq) = c.prepare(
        "SELECT thread_id, role, payload_json, search_text FROM orchestration_v2_projection_messages ORDER BY created_at ASC, rowid ASC",
    ) {
        if let Ok(rows) = mq.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1).unwrap_or_default(),
                r.get::<_, String>(2).unwrap_or_default(),
                r.get::<_, Option<String>>(3).unwrap_or(None),
            ))
        }) {
            for (tid, role, payload, stext) in rows.flatten() {
                let entry = msg_counts.entry(tid).or_insert((0, 0, None));
                entry.0 += 1;
                if role == "user" {
                    entry.1 += 1;
                    if entry.2.is_none() {
                        let txt = msg_text(&payload, stext.as_deref());
                        if !txt.trim().is_empty() {
                            entry.2 = Some(crate::clip(&txt.trim().replace('\n', " "), 200));
                        }
                    }
                }
            }
        }
    }

    let mut q = c.prepare(
        "SELECT t.thread_id, t.title, p.workspace_root, t.default_provider, t.created_at, t.updated_at, t.archived_at, \
         (SELECT count(*) FROM orchestration_v2_projection_runs r WHERE r.thread_id = t.thread_id) AS run_count \
         FROM orchestration_v2_projection_threads t \
         LEFT JOIN projection_projects p ON t.project_id = p.project_id \
         WHERE t.deleted_at IS NULL",
    )?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1).unwrap_or(None),
            r.get::<_, Option<String>>(2).unwrap_or(None),
            r.get::<_, Option<String>>(3).unwrap_or(None),
            r.get::<_, Option<String>>(4).unwrap_or(None),
            r.get::<_, Option<String>>(5).unwrap_or(None),
            r.get::<_, Option<String>>(6).unwrap_or(None),
            r.get::<_, i64>(7).unwrap_or(0),
        ))
    })?;

    let mut out = vec![];
    for row in rows.flatten() {
        let (id, title, cwd, provider, created_at, updated_at, archived_at, run_count) = row;
        // Skip untouched imported Codex/Claude shells (already read from raw stores).
        if id.starts_with("import:") && run_count == 0 { continue; }
        let (steps, turns, first) = msg_counts.get(&id).cloned().unwrap_or((0, 0, None));
        if steps == 0 { continue; }
        let mut s = Session {
            id: id.clone(),
            engine: "t3".into(),
            node: node.into(),
            path: format!("{}#{id}", db.display()),
            ..Default::default()
        };
        s.title = title.filter(|t| !t.trim().is_empty()).or_else(|| first.clone());
        s.cwd = cwd.filter(|c| !c.trim().is_empty());
        s.model = provider.filter(|p| !p.trim().is_empty());
        s.first = first;
        s.steps = steps;
        s.turns = turns;
        if let Some(ca) = created_at { seen(&mut s, time(&Value::String(ca))); }
        if let Some(ua) = updated_at { seen(&mut s, time(&Value::String(ua))); }
        if archived_at.is_some() { s.origin = Some("exec".into()); } else { s.origin = Some("human".into()); }
        out.push(s);
    }
    Ok(out)
}

pub fn transcript(db: &Path, s: &mut Session) -> anyhow::Result<Vec<TranscriptLine>> {
    let c = crate::cursor::ro_live(db)?;
    let mut q = c.prepare(
        "SELECT role, created_at, payload_json, search_text FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 ORDER BY created_at ASC, rowid ASC",
    )?;
    let rows = q.query_map([&s.id], |r| {
        Ok((
            r.get::<_, String>(0).unwrap_or_default(),
            r.get::<_, Option<String>>(1).unwrap_or(None),
            r.get::<_, String>(2).unwrap_or_default(),
            r.get::<_, Option<String>>(3).unwrap_or(None),
        ))
    })?;

    let mut out = vec![];
    s.turns = 0;
    for row in rows.flatten() {
        let (role, created_at, payload, stext) = row;
        let t = created_at.and_then(|ca| time(&Value::String(ca)));
        seen(s, t);
        let text = msg_text(&payload, stext.as_deref());
        if text.trim().is_empty() { continue; }
        match role.as_str() {
            "user" => {
                prompt(s, &text);
                out.push(step(s, t, LineType::User, json!(text)));
            }
            "assistant" => {
                out.push(step(s, t, LineType::Text, json!(text)));
            }
            _ => {}
        }
    }
    Ok(out)
}
