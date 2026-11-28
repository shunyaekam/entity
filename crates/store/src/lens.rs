//! Lenses: virtual folders computed from the index when read. Nothing is stored.
//!   by/time/<year>/<month>/  by/kind/<kind>/  by/source/<source>/  by/text/<query>/
//! Folders hold links to the real files on this node.
use crate::db::Index;
use crate::query::Filter;
use anyhow::Result;
use rusqlite::ToSql;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Dir(String),
    Link(String, String),
}

impl Entry {
    pub fn name(&self) -> &str {
        match self {
            Entry::Dir(n) | Entry::Link(n, _) => n,
        }
    }
}

const MAX_FILES: usize = 100_000;
const WHEN: &str = "coalesce(time, arrived), 'unixepoch'";

fn dirs(v: Vec<String>) -> Vec<Entry> {
    v.into_iter().filter(|s| !s.is_empty() && !s.contains('/')).map(Entry::Dir).collect()
}

/// Links to the files on `node` matching `f`; clashing names get a short hash.
fn files(idx: &Index, node: &str, f: &Filter) -> Result<Vec<Entry>> {
    let (cond, args) = f.sql();
    let sql = format!(
        "SELECT l.path, t.hash FROM things t JOIN locations l ON l.hash = t.hash
         WHERE l.node = ? AND {cond} ORDER BY coalesce(t.time, t.arrived) LIMIT {MAX_FILES}"
    );
    let mut all: Vec<&dyn ToSql> = vec![&node];
    all.extend(args.iter().map(|a| a as &dyn ToSql));
    let mut st = idx.conn.prepare(&sql)?;
    let rows: Vec<(String, String)> =
        st.query_map(rusqlite::params_from_iter(all), |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut count: HashMap<String, usize> = HashMap::new();
    let base = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for (p, _) in &rows {
        *count.entry(base(p)).or_default() += 1;
    }
    Ok(rows
        .into_iter()
        .map(|(p, h)| {
            let b = base(&p);
            let name = if count[&b] > 1 {
                let short = h.trim_start_matches("b3:").get(..8).unwrap_or("");
                match b.rsplit_once('.') {
                    Some((stem, ext)) if !stem.is_empty() => format!("{stem}~{short}.{ext}"),
                    _ => format!("{b}~{short}"),
                }
            } else {
                b
            };
            Entry::Link(name, p)
        })
        .collect())
}

/// The entries of a lens folder, or None if the folder does not exist.
pub fn list(idx: &Index, node: &str, path: &[&str]) -> Result<Option<Vec<Entry>>> {
    let d = |s: &str| Entry::Dir(s.into());
    let q = |sql: &str, args: &[&dyn ToSql]| idx.distinct(sql, args).map(dirs);
    Ok(Some(match path {
        [] => vec![d("by")],
        ["by"] => vec![d("time"), d("kind"), d("source"), d("text")],
        ["by", "time"] => q(&format!("SELECT DISTINCT strftime('%Y', {WHEN}) FROM things ORDER BY 1"), &[])?,
        ["by", "time", y] => {
            q(&format!("SELECT DISTINCT strftime('%m', {WHEN}) FROM things WHERE strftime('%Y', {WHEN}) = ?1 ORDER BY 1"), &[y])?
        }
        ["by", "time", y, m] => files(idx, node, &Filter::default().with("year", y).with("month", m))?,
        ["by", "kind"] => q("SELECT DISTINCT kind FROM things ORDER BY 1", &[])?,
        ["by", "kind", k] => files(idx, node, &Filter::default().with("kind", k))?,
        ["by", "source"] => q("SELECT DISTINCT source FROM things ORDER BY 1", &[])?,
        ["by", "source", s] => files(idx, node, &Filter::default().with("source", s))?,
        // any name under by/text is a search
        ["by", "text"] => vec![],
        ["by", "text", t] => files(idx, node, &Filter::default().with("text", t))?,
        _ => return Ok(None),
    }))
}

/// Is `path` a lens folder? by/text/<anything> always is.
pub fn is_dir(idx: &Index, node: &str, path: &[&str]) -> Result<bool> {
    if let ["by", "text", _] = path {
        return Ok(true);
    }
    let Some((name, parent)) = path.split_last() else { return Ok(true) };
    Ok(list(idx, node, parent)?.is_some_and(|es| es.iter().any(|e| matches!(e, Entry::Dir(n) if n == name))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Record;

    #[test]
    fn lens_folders() {
        let dir = tempfile::tempdir().unwrap();
        let idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        let rec = |path: &str, hash: &str, time: i64| Record {
            node: "n".into(),
            path: path.into(),
            size: 1,
            hash: hash.into(),
            kind: "photo".into(),
            arrived: time,
            source: "media".into(),
            ..Default::default()
        };
        idx.put(&rec("/m/a/IMG_1.jpg", "b3:aaaaaaaaaaaa", 1_562_198_400)).unwrap(); // 2019-07
        idx.put(&rec("/m/b/IMG_1.jpg", "b3:bbbbbbbbbbbb", 1_562_198_400)).unwrap();
        idx.put(&rec("/m/c.jpg", "b3:cccccccccccc", 1_262_304_000)).unwrap(); // 2010-01
        let names = |p: &[&str]| list(&idx, "n", p).unwrap().unwrap().iter().map(|e| e.name().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&["by", "time"]), ["2010", "2019"]);
        assert_eq!(names(&["by", "time", "2019"]), ["07"]);
        let mut july = names(&["by", "time", "2019", "07"]);
        july.sort();
        assert_eq!(july, ["IMG_1~aaaaaaaa.jpg", "IMG_1~bbbbbbbb.jpg"]);
        assert_eq!(names(&["by", "kind"]), ["photo"]);
        assert_eq!(names(&["by", "text", "c"]), ["c.jpg"]);
        assert!(is_dir(&idx, "n", &["by", "source", "media"]).unwrap());
        assert!(!is_dir(&idx, "n", &["by", "source", "nope"]).unwrap());
        assert!(list(&idx, "n", &["nope"]).unwrap().is_none());
    }
}
