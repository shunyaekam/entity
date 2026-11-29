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

/// A leading year with a single thing, further than this from the next year with things, is a
/// stray (one wrong date) and does not stretch the span. Otherwise one thing opens a year.
const SPAN_GAP: i64 = 5;

/// Arrivals older than this are not "today" any more: their labels show their own date instead.
const FRESH_SECS: i64 = 2 * 86_400;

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

/// "Jul 2019": the month a thing is from.
fn month(secs: i64) -> Option<String> {
    Utc.timestamp_opt(secs, 0).single().map(|t| t.format("%b %Y").to_string())
}

/// Open the index read-only and build the depth message, or None when there is no index file.
/// Never creates or changes the file (a missing index must not become an empty one).
pub fn from_file(db: &std::path::Path, today: usize, now: i64) -> Result<Option<Value>> {
    if !db.is_file() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(Some(depth(&Index { conn }, today, now)?))
}

/// The newest things, at most `n`, taking kinds in turn so one big import does not fill the row.
/// Rows come newest first: (hash, kind, when it arrived or changed, its own time).
fn pick_today(rows: Vec<(String, String, i64, Option<i64>)>, n: usize) -> Vec<(String, String, i64, Option<i64>)> {
    let mut kinds: Vec<(String, std::collections::VecDeque<_>)> = Vec::new();
    for r in rows {
        match kinds.iter_mut().find(|(k, _)| *k == r.1) {
            Some((_, q)) => q.push_back(r),
            None => kinds.push((r.1.clone(), std::collections::VecDeque::from([r]))),
        }
    }
    let mut out = Vec::new();
    while out.len() < n && kinds.iter().any(|(_, q)| !q.is_empty()) {
        for (_, q) in kinds.iter_mut() {
            if out.len() < n {
                out.extend(q.pop_front());
            }
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse((r.2, r.3)));
    out
}

/// Build the depth message. `now` is seconds since the epoch.
pub fn depth(idx: &Index, today: usize, now: i64) -> Result<Value> {
    // today: the most recently arrived or modified things, kinds mixed
    let mut st = idx.conn.prepare(
        "SELECT t.hash, t.kind, max(coalesce(t.arrived, 0), max(l.mtime) / 1000000000) AS w, t.time
         FROM things t JOIN locations l ON l.hash = t.hash
         WHERE t.kind NOT IN ('other') GROUP BY t.hash HAVING w <= ?1 ORDER BY w DESC, t.time DESC LIMIT ?2",
    )?;
    let recent: Vec<(String, String, i64, Option<i64>)> = st
        .query_map(params![now + 3600, (today * 40) as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let today: Vec<Value> = pick_today(recent, today)
        .into_iter()
        .map(|(hash, kind, w, time)| {
            let shell_kind = if kind == "contact" { "person".to_string() } else { kind.clone() };
            // fresh arrivals say when they came; old ones say when they are from
            let when = match time.and_then(month) {
                Some(m) if now - w > FRESH_SECS => m,
                _ => ago(now - w),
            };
            json!({"id": hash, "kind": shell_kind, "label": format!("{} · {when}", noun(&kind))})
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
    let first = span_start(&years);
    let last = years.iter().map(|(y, _)| *y).max();
    let span = match (first.or(last), last) {
        (Some(a), Some(b)) => json!([a, b]),
        _ => json!([]),
    };
    Ok(json!({"depth": {"today": today, "clusters": clusters, "span": span}}))
}

/// The first year of the span: the earliest year with things, skipping leading strays
/// (a single thing more than SPAN_GAP years before the next year with things).
fn span_start(years: &[(i64, i64)]) -> Option<i64> {
    let mut ys: Vec<(i64, i64)> = years.iter().copied().filter(|(_, n)| *n > 0).collect();
    ys.sort();
    let stray = |i: usize| ys[i].1 == 1 && ys.get(i + 1).is_some_and(|next| next.0 - ys[i].0 > SPAN_GAP);
    (0..ys.len()).find(|&i| !stray(i)).map(|i| ys[i].0)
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
    fn span_keeps_sparse_early_years_but_not_strays() {
        assert_eq!(span_start(&[(2007, 2), (2010, 3), (2014, 91), (2026, 9)]), Some(2007));
        assert_eq!(span_start(&[(1995, 1), (2007, 1), (2010, 3)]), Some(2007));
        assert_eq!(span_start(&[(2007, 3), (2019, 3), (2026, 2)]), Some(2007), "a gap in a life is not a stray");
        assert_eq!(span_start(&[(2020, 4)]), Some(2020));
        assert_eq!(span_start(&[]), None);
    }

    #[test]
    fn today_mixes_kinds_and_dates_old_imports() {
        let r = |h: &str, k: &str, w: i64, t: Option<i64>| (h.to_string(), k.to_string(), w, t);
        let rows = vec![r("a", "photo", 100, Some(9)), r("b", "photo", 100, Some(8)), r("c", "photo", 100, Some(7)), r("d", "note", 50, None)];
        let ids: Vec<String> = pick_today(rows, 3).into_iter().map(|x| x.0).collect();
        assert_eq!(ids, ["a", "b", "d"]);
    }

    #[test]
    fn missing_index_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("none.sqlite");
        assert!(from_file(&p, 4, 0).unwrap().is_none());
        assert!(!p.exists());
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
