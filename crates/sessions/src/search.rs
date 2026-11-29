//! Search across every session's words. Terms are ANDed, case-insensitive. Line-based stores are
//! filtered on the raw bytes before any JSON is parsed, so a search over gigabytes stays cheap.
use crate::{index, text_of, Kind};
use entity_proto::{Session, TranscriptLine};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct Hit { pub session: Session, pub step: TranscriptLine, pub snippet: String }

fn matches(text: &str, terms: &[String]) -> bool {
    let t = text.to_lowercase();
    terms.iter().all(|w| t.contains(w.as_str()))
}

/// A short window of `text` around the first term.
pub fn snippet(text: &str, terms: &[String], width: usize) -> String {
    let flat = text.replace(['\n', '\r', '\t'], " ");
    let low = flat.to_lowercase();
    let at = terms.first().and_then(|w| low.find(w.as_str())).unwrap_or(0);
    let mut start = at.saturating_sub(width / 3);
    while start > 0 && !flat.is_char_boundary(start) { start -= 1; }
    let s = crate::clip(&flat[start..], width);
    if start > 0 { format!("…{s}") } else { s }
}

/// Hits in `sessions` (at most `limit`), newest sessions first. A session whose title, cwd or first
/// prompt matches counts as one hit even when no single step does.
pub fn search(sessions: &[Session], query: &str, limit: usize) -> Vec<Hit> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() { return vec![]; }
    let mut hits = vec![];
    for s in sessions {
        if hits.len() >= limit { break; }
        let meta = format!("{} {} {}", s.title.as_deref().unwrap_or(""), s.cwd.as_deref().unwrap_or(""), s.first.as_deref().unwrap_or(""));
        let found = steps(s, &terms);
        if found.is_empty() && matches(&meta, &terms) {
            let step = crate::step(s, s.last, entity_proto::LineType::Text, serde_json::json!(meta.trim()));
            hits.push(Hit { session: s.clone(), snippet: snippet(&meta, &terms, 160), step });
            continue;
        }
        for st in found.into_iter().take(3) {
            let snippet = snippet(&text_of(&st), &terms, 160);
            hits.push(Hit { session: s.clone(), step: st, snippet });
        }
    }
    hits.truncate(limit);
    hits
}

/// The steps of one session whose words hold every term.
fn steps(s: &Session, terms: &[String]) -> Vec<crate::TranscriptLine> {
    let Some(kind) = Kind::parse(&s.engine) else { return vec![] };
    if kind.incremental() {
        let mut out = vec![];
        let mut scratch = s.clone();
        let mut r = crate::reader(kind, "");
        let _ = crate::follow::each_line(Path::new(&s.path), 0, |raw| {
            // Cheap byte filter first; then parse only lines that could match.
            if matches(raw, terms) {
                out.extend(r.line(raw, &mut scratch).into_iter().filter(|l| matches(&text_of(l), terms)));
            }
        });
        return out;
    }
    index::transcript(s).map(|(_, lines)| lines.into_iter().filter(|l| matches(&text_of(l), terms)).collect()).unwrap_or_default()
}
