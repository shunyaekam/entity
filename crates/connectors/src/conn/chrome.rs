//! Chrome on this machine: `History` (SQLite; Chrome keeps visits ~90 days, so read it often)
//! and `Bookmarks` (JSON), for every profile. History is read from a copy (Chrome holds a lock).
//! Incremental: a per-profile cursor on the last visit time read.
use crate::text;
use crate::{ConnError, Connector, Layout, Pass, Record};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct Chrome { pub name: String, pub paths: Vec<PathBuf>, pub origin: String }

pub fn default_paths() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    vec![home.join("Library/Application Support/Google/Chrome"), home.join(".config/google-chrome"), home.join(".config/chromium")]
}

/// Profile folders under a user-data dir (or the dir itself if it is a profile).
fn profiles(p: &Path) -> Vec<PathBuf> {
    if p.join("History").exists() || p.join("Bookmarks").exists() { return vec![p.to_path_buf()]; }
    let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|d| d.join("History").exists() || d.join("Bookmarks").exists()).collect();
    v.sort();
    v
}

impl Connector for Chrome {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        let profs: Vec<PathBuf> = self.paths.iter().flat_map(|x| profiles(x)).collect();
        if profs.is_empty() { return Err(ConnError::Fatal(format!("no Chrome profile at {:?}", self.paths))); }
        for prof in profs {
            let pname = prof.file_name().unwrap_or_default().to_string_lossy().to_string();
            let h = prof.join("History");
            if h.exists() { history(p, &h, &pname)?; }
            let b = prof.join("Bookmarks");
            if b.exists() {
                let key = b.to_string_lossy().to_string();
                if p.changed(&key, &b) {
                    let v: Value = serde_json::from_slice(&std::fs::read(&b)?).map_err(|e| ConnError::SchemaDrift(format!("Bookmarks: {e}")))?;
                    let mut out = Vec::new();
                    for (root, node) in v["roots"].as_object().into_iter().flatten() { walk(node, &mut vec![root.clone()], &mut out); }
                    for (path, n) in out {
                        let id = n["guid"].as_str().or(n["id"].as_str()).unwrap_or("").to_string();
                        let t = n["date_added"].as_str().and_then(|s| s.parse().ok()).and_then(text::webkit_micros);
                        let mut r = Record::new(format!("chrome-bookmark:{pname}:{id}"), "bookmark").at(t)
                            .titled(n["name"].as_str().unwrap_or("").to_string()).from(&key).with("folder", path.join("/")).with("profile", pname.as_str());
                        r.url = n["url"].as_str().map(String::from);
                        p.put("chrome-bookmarks", Layout::Month, r)?;
                    }
                    p.done(&key, &b)?;
                }
            }
        }
        Ok(())
    }
}

fn walk<'a>(n: &'a Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, &'a Value)>) {
    match n["type"].as_str() {
        Some("url") => out.push((path.clone(), n)),
        _ => {
            for c in n["children"].as_array().into_iter().flatten() {
                let pushed = c["type"] == "folder";
                if pushed { path.push(c["name"].as_str().unwrap_or("").to_string()); }
                walk(c, path, out);
                if pushed { path.pop(); }
            }
        }
    }
}

fn history(p: &mut Pass, db: &Path, profile: &str) -> Result<(), ConnError> {
    let ckey = format!("history:{}", db.display());
    let since = p.state.cursor.get(&ckey).and_then(|v| v.as_i64()).unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("entity-chrome-{}-{}", std::process::id(), text::slug(profile, 30)));
    std::fs::create_dir_all(&tmp)?;
    std::fs::copy(db, tmp.join("History"))?;
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    if wal.exists() { let _ = std::fs::copy(&wal, tmp.join("History-wal")); }
    let res = (|| -> Result<i64, ConnError> {
        let c = rusqlite::Connection::open(tmp.join("History"))?;
        let mut st = c.prepare(
            "SELECT v.visit_time, u.url, u.title, v.transition, v.visit_duration, u.visit_count \
             FROM visits v JOIN urls u ON u.id = v.url WHERE v.visit_time > ?1 ORDER BY v.visit_time")?;
        let rows = st.query_map([since], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?)))?;
        let mut max = since;
        let src = db.to_string_lossy().to_string();
        for row in rows {
            let (vt, url, title, tr, dur, count) = row?;
            max = max.max(vt);
            let id = format!("chrome:{profile}:{vt}:{}", &blake3::hash(url.as_bytes()).to_hex()[..12]);
            let mut r = Record::new(id, "visit").at(text::webkit_micros(vt)).titled(title.unwrap_or_default()).from(&src)
                .with("transition", tr & 0xff).with("profile", profile).with("visits", count);
            if dur > 0 { r = r.with("seconds", dur / 1_000_000); }
            r.url = Some(url);
            p.put("chrome-visits", Layout::Month, r)?;
        }
        Ok(max)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    let max = res?;
    p.flush()?;
    p.state.cursor.insert(ckey, max.into());
    p.save_state()
}
