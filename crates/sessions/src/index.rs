//! What has been read so far, so a refresh only reads what changed: per file its size, mtime, the
//! byte offset reached and the session's facts. Kept at `<entity data>/sessions/index.json`; it is a
//! cache and can be deleted at any time (the next refresh reads everything again).
use crate::{blank, codex, cursor, follow, gemini, reader, Kind, Roots};
use entity_proto::{Session, SessionStatus, Time};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry { kind: Kind, size: u64, mtime: i64, offset: u64, #[serde(default)] mark: String, sessions: Vec<Session> }

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Index {
    /// store file → what was read from it
    entries: BTreeMap<String, Entry>,
}

fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok().map(|t| chrono::DateTime::<chrono::Utc>::from(t).timestamp_millis()).unwrap_or(0);
    Some((m.len(), t))
}

impl Index {
    pub fn path(data: &Path) -> PathBuf { data.join("sessions/index.json") }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// Write atomically (temp file + rename), so a reader never sees half a file.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// Read what changed in the stores under `roots`. Returns the sessions that are new or whose
    /// status or title changed (at `now`), for `session.seen` events.
    pub fn refresh(&mut self, roots: &Roots, node: &str, now: Time) -> Vec<Session> {
        let before: HashMap<String, (SessionStatus, Option<String>)> = self.all().map(|s| (s.key(), (s.status, s.title.clone()))).collect();
        let found = roots.discover();
        let alive: std::collections::HashSet<String> = found.iter().map(|(_, p)| p.display().to_string()).collect();
        self.entries.retain(|k, _| alive.contains(k));
        for (kind, p) in found {
            let key = p.display().to_string();
            let Some((size, mtime)) = stat(&p) else { continue };
            let old = self.entries.get(&key);
            if old.is_some_and(|e| e.size == size && e.mtime == mtime) { continue; }
            let entry = match kind {
                Kind::Claude | Kind::Codex => {
                    // appended: carry on from the offset; shrunk or new: from the start
                    let (mut s, from, mark) = match old {
                        Some(e) if size >= e.offset && e.offset > 0 => (e.sessions[0].clone(), e.offset, e.mark.clone()),
                        _ => (blank(kind, node, &p), 0, String::new()),
                    };
                    let mut r = reader(kind, &mark);
                    let Ok(offset) = follow::each_line(&p, from, |raw| { r.line(raw, &mut s); }) else { continue };
                    if kind == Kind::Claude { crate::claude::finish(&mut s, &p); }
                    Entry { kind, size, mtime, offset, mark: r.mark(), sessions: vec![s] }
                }
                Kind::Gemini => {
                    let mut s = blank(kind, node, &p);
                    if gemini::read(&mut s, &p).is_err() { continue; }
                    Entry { kind, size, mtime, offset: size, mark: String::new(), sessions: vec![s] }
                }
                Kind::Antigravity => {
                    let mut s = blank(kind, node, &p);
                    if crate::agy::read(&mut s, &p).is_err() { continue; }
                    Entry { kind, size, mtime, offset: size, mark: String::new(), sessions: vec![s] }
                }
                Kind::Cursor => match cursor::sessions(&p, node) {
                    Ok(v) => Entry { kind, size, mtime, offset: size, mark: String::new(), sessions: v },
                    Err(e) => { eprintln!("sessions: cursor {}: {e}", p.display()); continue }
                },
            };
            self.entries.insert(key, entry);
        }
        self.fill(roots, node, now);
        self.all().filter(|s| before.get(&s.key()) != Some(&(s.status, s.title.clone()))).cloned().collect()
    }

    /// Facts that come from outside each file: Codex titles, Gemini cwds, the node name, status at `now`.
    fn fill(&mut self, roots: &Roots, node: &str, now: Time) {
        let titles = codex::titles(&roots.home);
        let mut hashes: HashMap<String, String> = HashMap::new();
        for s in self.all() { if let Some(c) = &s.cwd { hashes.insert(gemini::project_hash(c), c.clone()); } }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(roots.home.join(".gemini/projects.json")).unwrap_or_default()) {
            for p in v["projects"].as_object().into_iter().flatten().map(|(p, _)| p) { hashes.insert(gemini::project_hash(p), p.clone()); }
        }
        for e in self.entries.values_mut() {
            for s in e.sessions.iter_mut() {
                s.node = node.into();
                if e.kind == Kind::Codex { if let Some(t) = titles.get(&s.id) { s.title = Some(t.clone()); } }
                if e.kind == Kind::Gemini && s.cwd.is_none() {
                    s.cwd = gemini::hash_folder(&s.path).and_then(|h| hashes.get(&h).cloned());
                }
                s.status = s.status_at(now);
            }
        }
    }

    fn all(&self) -> impl Iterator<Item = &Session> { self.entries.values().flat_map(|e| e.sessions.iter()) }

    /// Every session, newest activity first.
    pub fn sessions(&self) -> Vec<Session> {
        let mut v: Vec<Session> = self.all().cloned().collect();
        v.sort_by(|a, b| b.last.cmp(&a.last));
        v
    }

    /// A session by id prefix, `engine:id` prefix, or exact title. Ambiguity is an error naming the candidates.
    pub fn find(&self, q: &str) -> anyhow::Result<Session> {
        let hits: Vec<&Session> = self.all().filter(|s| s.id.starts_with(q) || s.key().starts_with(q) || s.title.as_deref() == Some(q)).collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => anyhow::bail!("no session matches {q:?}"),
            many => anyhow::bail!("{q:?} matches {} sessions: {}", many.len(), many.iter().take(5).map(|s| s.key()).collect::<Vec<_>>().join(", ")),
        }
    }
}

/// Read one session in full (facts + steps), whatever its engine.
pub fn transcript(s: &Session) -> anyhow::Result<(Session, Vec<entity_proto::TranscriptLine>)> {
    let kind = Kind::parse(&s.engine).ok_or_else(|| anyhow::anyhow!("unknown engine {}", s.engine))?;
    if kind == Kind::Cursor {
        let db = s.path.rsplit_once('#').map(|(d, _)| d).unwrap_or(&s.path);
        let mut t = s.clone();
        t.turns = 0;
        let lines = cursor::transcript(Path::new(db), &mut t)?;
        return Ok((t, lines));
    }
    let (mut full, lines) = crate::read(kind, &s.node, Path::new(&s.path))?;
    // keep facts the index filled from outside the file
    full.title = full.title.or(s.title.clone());
    full.cwd = full.cwd.or(s.cwd.clone());
    full.status = s.status;
    Ok((full, lines))
}
