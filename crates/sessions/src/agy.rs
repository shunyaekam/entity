//! Antigravity CLI (`agy`): `~/.gemini/antigravity-cli/conversations/<id>.db`, one SQLite file per
//! conversation. Its steps are opaque blobs, so v1 lists conversations (id, cwd, times, step count)
//! and reads nothing else; `agy --conversation <id>` (or ACP) is the way into the content.
//! `cache/last_conversations.json` maps a cwd to its latest conversation id.
use entity_proto::Session;
use std::path::Path;

pub fn read(s: &mut Session, path: &Path) -> anyhow::Result<()> {
    let meta = std::fs::metadata(path)?;
    crate::seen(s, meta.created().ok().map(chrono::DateTime::<chrono::Utc>::from));
    crate::seen(s, meta.modified().ok().map(chrono::DateTime::<chrono::Utc>::from));
    if let Some(cache) = path.parent().and_then(Path::parent).map(|d| d.join("cache/last_conversations.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(cache).unwrap_or_default()) {
            s.cwd = v.as_object().and_then(|m| m.iter().find(|(_, id)| id.as_str() == Some(&s.id)).map(|(cwd, _)| cwd.clone()));
        }
    }
    s.steps = crate::cursor::ro(path).and_then(|c| Ok(c.query_row("select count(*) from steps", [], |r| r.get::<_, i64>(0))?)).unwrap_or(0) as u64;
    s.title.get_or_insert_with(|| "antigravity conversation".into());
    Ok(())
}
