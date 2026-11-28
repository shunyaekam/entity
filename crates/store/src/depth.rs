//! The shell's depth view, from the index: {"depth":{today, clusters, span}}.
//! Only counts and short labels leave here, never file names or contents.
use crate::db::Index;
use anyhow::Result;
use chrono::{Datelike, TimeZone, Utc};
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::HashSet;

/// (id, name, shell kind, condition over `things t`). Empty groups are left out.
const CLUSTERS: &[(&str, &str, &str, &str)] = &[
    ("photos", "Photos", "photo", "t.kind = 'photo'"),
    ("videos", "Videos", "video", "t.kind = 'video'"),
    ("notes", "Notes", "note", "t.kind = 'note'"),
    ("mail", "Mail", "mail", "t.kind = 'mail'"),
    ("docs", "Documents", "doc", "t.kind = 'doc'"),
    ("code", "Code", "code", "t.kind = 'code'"),
    ("web", "Web", "web", "t.kind = 'web' OR (t.source = 'downloads' AND t.kind IN ('archive', 'other'))"),
    ("audio", "Audio", "audio", "t.kind = 'audio'"),
];

/// A year needs this many things to open the span, so one stray date does not stretch it.
const SPAN_MIN: i64 = 3;

/// The word for a kind in a `today` label.
fn noun(kind: &str) -> &'static str {
    match kind {
        "photo" => "Photo",
        "video" => "Video",
        "audio" => "Audio",
        "note" => "Note",
        "doc" => "Document",
        "mail" => "Mail",
        "code" => "Code",
        "web" => "Page",
        "archive" => "Archive",
        "contact" => "Contact",
        "message" => "Message",
        _ => "File",
    }
}

/// "just now", "5 minutes ago", "yesterday", "3 weeks ago", "2 years ago".
pub fn ago(secs: i64) -> String {
    let n = |v: i64, unit: &str| if v == 1 { format!("1 {unit} ago") } else { format!("{v} {unit}s ago") };
    let (m, h, d) = (60, 3600, 86_400);
    match secs.max(0) {
        s if s < 90 => "just now".into(),
        s if s < h => n((s + 30) / m, "minute"),
        s if s < d => n((s + h / 2) / h, "hour"),
        s if s < 2 * d => "yesterday".into(),
        s if s < 14 * d => n(s / d, "day"),
        s if s < 60 * d => n(s / (7 * d), "week"),
        s if s < 365 * d => n(s / (30 * d), "month"),
        s => n(s / (365 * d), "year"),
    }
}

/// People: distinct names (FN) across indexed contact cards, else the number of cards.
fn people(idx: &Index) -> Result<i64> {
    let mut st = idx.conn.prepare(
        "SELECT f.text FROM fts f JOIN locations l ON l.id = f.rowid JOIN things t ON t.hash = l.hash WHERE t.kind = 'contact'",
    )?;
    let (mut names, mut cards) = (HashSet::new(), 0i64);
    for text in st.query_map([], |r| r.get::<_, Option<String>>(0))? {
        for line in text?.unwrap_or_default().lines() {
            let line = line.trim();
            if line.eq_ignore_ascii_case("BEGIN:VCARD") {
                cards += 1;
            } else if let Some((key, v)) = line.split_once(':') {
                if key.split(';').next().is_some_and(|k| k.eq_ignore_ascii_case("FN")) && !v.trim().is_empty() {
                    names.insert(v.trim().to_lowercase());
                }
            }
        }
    }
    Ok(if names.is_empty() { cards } else { names.len() as i64 })
}

/// Build the depth message. `now` is seconds since the epoch.
pub fn depth(idx: &Index, today: usize, now: i64) -> Result<Value> {
    // today: the most recently arrived or modified things
    let mut st = idx.conn.prepare(
        "SELECT t.hash, t.kind, max(coalesce(t.arrived, 0), max(l.mtime) / 1000000000) AS w
         FROM things t JOIN locations l ON l.hash = t.hash
         WHERE t.kind NOT IN ('other') GROUP BY t.hash HAVING w <= ?1 ORDER BY w DESC LIMIT ?2",
    )?;
    let recent: Vec<(String, String, i64)> = st
        .query_map(params![now + 3600, today as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let today: Vec<Value> = recent
        .into_iter()
        .map(|(hash, kind, w)| {
            let shell_kind = if kind == "contact" { "person".to_string() } else { kind.clone() };
            json!({"id": hash, "kind": shell_kind, "label": format!("{} · {}", noun(&kind), ago(now - w))})
        })
        .collect();

    // clusters: real counts; the photo cluster first (the shell draws it as the timeline)
    let mut clusters = Vec::new();
    for (id, name, kind, cond) in CLUSTERS {
        let n: i64 = idx.conn.query_row(&format!("SELECT count(*) FROM things t WHERE {cond}"), [], |r| r.get(0))?;
        if n > 0 {
            clusters.push((*id, *name, *kind, n));
        }
    }
    let people = people(idx)?;
    if people > 0 {
        clusters.push(("people", "People", "person", people));
    }
    clusters.sort_by_key(|c| (c.2 != "photo", -c.3));
    let clusters: Vec<Value> = clusters.into_iter().map(|(id, name, kind, n)| json!({"id": id, "name": name, "count": n, "kind": kind})).collect();

    // span: the first and the last year of the user's life in the index
    let this_year = Utc.timestamp_opt(now, 0).single().map_or(9999, |t| t.year() as i64);
    let mut st = idx.conn.prepare(
        "SELECT CAST(strftime('%Y', coalesce(time, arrived), 'unixepoch') AS INTEGER) AS y, count(*)
         FROM things WHERE kind != 'other' GROUP BY y",
    )?;
    let years: Vec<(i64, i64)> = st
        .query_map([], |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(y, _)| (1990..=this_year).contains(y))
        .collect();
    let first = years.iter().filter(|(_, n)| *n >= SPAN_MIN).map(|(y, _)| *y).min();
    let last = years.iter().map(|(y, _)| *y).max();
    let span = match (first.or(last), last) {
        (Some(a), Some(b)) => json!([a, b]),
        _ => json!([]),
    };
    Ok(json!({"depth": {"today": today, "clusters": clusters, "span": span}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{scan_with, tests::jpeg_taken, Opts};

    #[test]
    fn relative_times() {
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(60 * 5), "5 minutes ago");
        assert_eq!(ago(3600), "1 hour ago");
        assert_eq!(ago(86_400 + 5), "yesterday");
        assert_eq!(ago(86_400 * 2), "2 days ago");
        assert_eq!(ago(86_400 * 21), "3 weeks ago");
        assert_eq!(ago(86_400 * 400), "1 year ago");
    }

    #[test]
    fn depth_from_a_quick_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("home");
        for d in ["Media/2019/07", "Media/2007/01", "notes", "contacts"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for i in 0..3 {
            std::fs::write(root.join(format!("Media/2019/07/IMG_{i}.jpg")), jpeg_taken(&format!("2019:07:0{} 10:00:00", i + 1))).unwrap();
            std::fs::write(root.join(format!("Media/2007/01/IMG_{i}.jpg")), [0xFF, 0xD8, 0xFF, i]).unwrap();
        }
        std::fs::write(root.join("notes/secret-name.md"), "private words").unwrap();
        std::fs::write(
            root.join("contacts/all.vcf"),
            "BEGIN:VCARD\nFN:Ana\nEND:VCARD\nBEGIN:VCARD\nFN:Ben\nEND:VCARD\nBEGIN:VCARD\nFN:ana\nEND:VCARD\n",
        )
        .unwrap();
        let idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        scan_with(&idx, &root, "t", &Opts { quick: true, ..Opts::default() }).unwrap();

        let now = Utc::now().timestamp();
        let d = depth(&idx, 4, now).unwrap();
        let d = &d["depth"];
        let s = d.to_string();
        assert!(!s.contains("secret") && !s.contains("private") && !s.contains("Ana"), "no names or contents: {s}");
        assert_eq!(d["today"].as_array().unwrap().len(), 4);
        assert!(d["today"][0]["label"].as_str().unwrap().ends_with("just now"));
        let cl = d["clusters"].as_array().unwrap();
        assert_eq!(cl[0]["id"], "photos");
        assert_eq!(cl[0]["count"], 6);
        let count = |id: &str| cl.iter().find(|c| c["id"] == id).map(|c| c["count"].clone());
        assert_eq!(count("notes"), Some(json!(1)));
        assert_eq!(count("people"), Some(json!(2)), "distinct names");
        assert_eq!(count("videos"), None, "empty groups are left out");
        let this_year = Utc::now().year() as i64;
        assert_eq!(d["span"], json!([2007, this_year]));
    }
}
