//! Fast, bounded local recall for the mind:
//! 1. `sessions_snapshot`: live local sessions (`sessions/index.json`) + newest mirrored Mac sessions
//!    (`in/mac-live/self/{claude-code,codex,cursor,gemini-cli}`).
//! 2. `recall`: keyword-driven <20 ms recall from `index.sqlite` FTS5 + mirrored Mac sessions & notes.
use entity_proto::SessionStatus;
use entity_sessions::Index as SessionIndex;
use entity_store::Index as StoreIndex;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "can", "had", "her", "was", "one",
    "our", "out", "has", "his", "how", "man", "new", "now", "old", "see", "two", "way", "who",
    "did", "get", "let", "put", "say", "she", "too", "use", "what", "when", "where", "which",
    "who", "why", "will", "with", "this", "that", "from", "they", "have", "been", "more", "very",
    "some", "into", "them", "then", "than", "also", "just", "like", "know", "take", "make",
    "about", "could", "would", "should", "there", "their", "these", "those", "being", "going",
    "doing", "right", "think", "check", "please", "thanks", "hello", "hey", "okay", "yeah",
    "tell", "show", "give", "find", "look", "need", "want", "help", "latest", "recent", "last",
    "current", "status", "update", "session", "sessions", "agent", "agents", "thing", "things",
    "work", "working", "today", "yesterday", "file", "files", "random", "image", "images",
    "photo", "photos", "picture", "pictures", "phone", "iphone", "document", "documents", "docs",
    "chat", "chats", "project", "projects", "anything", "something", "around", "really",
    "note", "notes", "year", "years", "ago", "pull", "surface", "regards", "stop", "cancel",
];

fn clip_str(s: &str, max_bytes: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.len() <= max_bytes {
        return clean;
    }
    let mut end = max_bytes;
    while end > 0 && !clean.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &clean[..end])
}

fn age_short(t: Option<chrono::DateTime<chrono::Utc>>) -> String {
    let Some(t) = t else { return "?".into() };
    let mins = (chrono::Utc::now() - t).num_minutes().max(0);
    if mins < 60 {
        format!("{mins}m")
    } else if mins < 48 * 60 {
        format!("{}h", mins / 60)
    } else {
        format!("{}d", mins / 1440)
    }
}

fn is_entity_internal_cwd(cwd: Option<&str>) -> bool {
    let Some(c) = cwd else { return false };
    let trimmed = c.trim_end_matches('/');
    trimmed.ends_with("/.entity") || trimmed.ends_with("/.entity/work")
}

/// Extract a crisp summary line from the head of a markdown session/note file.
fn head_preview(path: &Path, max_read: usize, max_out: usize) -> String {
    let Ok(mut f) = fs::File::open(path) else { return String::new() };
    let mut buf = vec![0u8; max_read];
    let n = f.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    // Skip leading YAML frontmatter if present.
    let body = if let Some(rest) = text.strip_prefix("---\n") {
        rest.split_once("\n---\n").map_or(text.as_ref(), |(_, b)| b)
    } else {
        text.as_ref()
    };
    clip_str(body, max_out)
}

/// Collect recent `.md` files under `<root>/<subdir>/<newest-2-year-dirs>` sorted by mtime desc.
fn recent_markdown_files(root: &Path, sources: &[&str], per_source_limit: usize) -> Vec<(SystemTime, String, PathBuf)> {
    let mut entries = Vec::new();
    for src in sources {
        let base = root.join(src);
        let Ok(rd) = fs::read_dir(&base) else { continue };
        let mut subdirs: Vec<PathBuf> = Vec::new();
        let mut direct_files: Vec<(SystemTime, PathBuf)> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                subdirs.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                let mt = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                direct_files.push((mt, p));
            }
        }
        // Sort year subdirs lexicographically descending (e.g. "2026", "2025") and inspect top 2.
        subdirs.sort();
        subdirs.reverse();
        for sub in subdirs.into_iter().take(2) {
            if let Ok(sub_rd) = fs::read_dir(&sub) {
                for e in sub_rd.flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "md") {
                        let mt = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                        direct_files.push((mt, p));
                    }
                }
            }
        }
        direct_files.sort_by(|a, b| b.0.cmp(&a.0));
        for (mt, p) in direct_files.into_iter().take(per_source_limit) {
            entries.push((mt, (*src).to_string(), p));
        }
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    entries
}

/// Compact summary of recent coding-agent sessions across local index and mirrored Mac sessions.
pub fn sessions_snapshot(data: &Path) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();

    // 1. Live indexed sessions (local node / synced sessions index).
    let ix_path = SessionIndex::path(data);
    if ix_path.exists() {
        let ix = SessionIndex::load(&ix_path);
        let mut local: Vec<_> = ix
            .sessions()
            .into_iter()
            .filter(|s| s.parent.is_none() && !s.headless() && !is_entity_internal_cwd(s.cwd.as_deref()))
            .collect();
        local.sort_by(|a, b| b.last.cmp(&a.last));
        if !local.is_empty() {
            lines.push("Live indexed:".into());
            for s in local.into_iter().take(8) {
                let st = match s.status {
                    SessionStatus::Running => "running",
                    SessionStatus::Waiting => "waiting",
                    SessionStatus::Limited => "limited",
                    SessionStatus::Done => "done",
                };
                let title = s.title.as_deref().or(s.first.as_deref()).unwrap_or("(untitled)");
                let cwd = s.cwd.as_deref().unwrap_or("?");
                let short_id: String = s.id.chars().take(8).collect();
                lines.push(format!(
                    "- [{st}] {} on {} ({}) · {} · {} ({short_id})",
                    s.engine,
                    s.node,
                    age_short(s.last),
                    clip_str(cwd, 42),
                    clip_str(title, 90)
                ));
            }
        }
    }

    // 2. Mirrored Mac sessions (`in/mac-live/self/{claude-code,codex,cursor,gemini-cli}`).
    let mac_root = data.join("in/mac-live/self");
    if mac_root.is_dir() {
        let mac_files = recent_markdown_files(&mac_root, &["claude-code", "codex", "cursor", "gemini-cli"], 12);
        if !mac_files.is_empty() {
            lines.push("Mirrored Mac sessions (in/mac-live/self):".into());
            for (_, src, path) in mac_files.into_iter().take(10) {
                let rel = path.strip_prefix(data).unwrap_or(&path).display();
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                // Strip trailing ` ~<hash>` from filename for cleaner display.
                let label = stem.split(" ~").next().unwrap_or(stem);
                let is_generic = label.ends_with(" session") || label == "session";
                let extra = if is_generic {
                    let preview = head_preview(&path, 1024, 100);
                    if preview.is_empty() { String::new() } else { format!(" — {preview}") }
                } else {
                    String::new()
                };
                lines.push(format!("- [{src}] {}{extra} ({rel})", clip_str(label, 95)));
            }
        }
    }

    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Extract up to 6 distinctive lowercase keywords from a user query.
pub fn keywords(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in query.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
        let w = raw.trim_matches(|c| c == '-' || c == '_').to_ascii_lowercase();
        if w.len() < 3 || w.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if STOPWORDS.contains(&w.as_str()) {
            continue;
        }
        if seen.insert(w.clone()) {
            out.push(w);
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

fn requested_year(query: &str) -> Option<String> {
    use chrono::Datelike;
    let lc = query.to_ascii_lowercase();
    let now_y = chrono::Utc::now().year();
    for tok in lc.split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() == 4 {
            if let Ok(y) = tok.parse::<i32>() {
                if (2005..=now_y + 1).contains(&y) {
                    return Some(y.to_string());
                }
            }
        }
    }
    if lc.contains("last year") || lc.contains("one year ago") || lc.contains("1 year ago") {
        return Some((now_y - 1).to_string());
    }
    if lc.contains("two years ago") || lc.contains("2 years ago") {
        return Some((now_y - 2).to_string());
    }
    if lc.contains("three years ago") || lc.contains("3 years ago") {
        return Some((now_y - 3).to_string());
    }
    if lc.contains("this year") {
        return Some(now_y.to_string());
    }
    None
}

fn requested_kinds(query: &str) -> Vec<&'static str> {
    let lc = query.to_ascii_lowercase();
    let mut out = Vec::new();
    if ["photo", "image", "picture", "pic ", "pics", "camera", "snapshot", "screenshot"].iter().any(|k| lc.contains(k)) {
        out.push("photo");
    }
    if ["note", "notes", "icloud note"].iter().any(|k| lc.contains(k)) {
        out.push("note");
    }
    if ["document", "documents", "doc ", "docs", "pdf", "paper"].iter().any(|k| lc.contains(k)) {
        out.push("doc");
        if !out.contains(&"note") { out.push("note"); }
    }
    if ["mail", "email", "inbox"].iter().any(|k| lc.contains(k)) {
        out.push("mail");
    }
    out
}

/// Fast keyword + kind + year recall from `index.sqlite` FTS5 + instant sampling + mirrored Mac sessions & iCloud notes.
pub fn recall(data: &Path, query: &str) -> Option<String> {
    let kws = keywords(query);
    let year = requested_year(query);
    let kinds = requested_kinds(query);
    let wants_random = {
        let lc = query.to_ascii_lowercase();
        lc.contains("random") || lc.contains("any ") || (kws.is_empty() && (!kinds.is_empty() || year.is_some()))
    };
    if kws.is_empty() && kinds.is_empty() && year.is_none() {
        return None;
    }

    let mut hits: Vec<String> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    // 1. SQLite FTS5 index (if present) — includes content hash so the mind can render real photos/PDFs/notes via `body: "hash:<hash>"`.
    let sqlite = data.join("index.sqlite");
    if sqlite.is_file() {
        if let Ok(ix) = StoreIndex::open(&sqlite) {
            if wants_random || (kws.is_empty() && (!kinds.is_empty() || year.is_some())) {
                if let Ok(samples) = ix.sample_items(&kinds, year.as_deref(), 6) {
                    for (hash, kind, path, date) in samples {
                        if seen_paths.insert(path.clone()) {
                            let shown_path = path.strip_prefix(&data.display().to_string()).unwrap_or(&path).trim_start_matches('/');
                            let when = if date.is_empty() { String::new() } else { format!(" ({date})") };
                            hits.push(format!("- [{kind} hash:{hash}]{when} {shown_path}"));
                        }
                    }
                }
            }
            if !kws.is_empty() {
                let primary_kind = (kinds.len() == 1).then_some(kinds[0]);
                let mut rows = ix
                    .fts_search_filtered(&kws, primary_kind, year.as_deref(), 10)
                    .unwrap_or_default();
                if rows.is_empty() && (primary_kind.is_some() || year.is_some()) {
                    rows = ix.fts_search_filtered(&kws, None, None, 8).unwrap_or_default();
                }
                for (hash, kind, name, path, snippet) in rows {
                    if seen_paths.insert(path.clone()) {
                        let shown_path = path.strip_prefix(&data.display().to_string()).unwrap_or(&path).trim_start_matches('/');
                        let body = if snippet.trim().is_empty() { name } else { clip_str(&snippet, 260) };
                        hits.push(format!("- [{kind} hash:{hash}] {shown_path}: {body}"));
                    }
                }
            }
        }
    }

    if kws.is_empty() {
        return (!hits.is_empty()).then(|| hits.join("\n"));
    }

    // 2. Fast filename match across recent mirrored Mac sessions & iCloud notes.
    let mut candidates: Vec<(usize, SystemTime, PathBuf)> = Vec::new();
    for (root, srcs) in [
        (data.join("in/mac-live/self"), &["claude-code", "codex", "cursor", "gemini-cli"][..]),
        (data.join("self/icloud"), &["notes"][..]),
    ] {
        if !root.is_dir() {
            continue;
        }
        for (mt, _, path) in recent_markdown_files(&root, srcs, 80) {
            let name_lc = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let score = kws.iter().filter(|k| name_lc.contains(k.as_str())).count();
            if score > 0 {
                candidates.push((score, mt, path));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, path) in candidates.into_iter().take(4) {
        let rel = path.strip_prefix(data).unwrap_or(&path).display().to_string();
        if !seen_paths.insert(rel.clone()) {
            continue;
        }
        let preview = head_preview(&path, 2048, 320);
        if !preview.is_empty() {
            hits.push(format!("- [file] {rel}: {preview}"));
        } else {
            hits.push(format!("- [file] {rel}"));
        }
    }

    (!hits.is_empty()).then(|| hits.join("\n"))
}
