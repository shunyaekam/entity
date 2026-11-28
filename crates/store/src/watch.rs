//! Keep the index live and say what changed: proto::Event lines on stdout.
use crate::db::{Change, Index};
use crate::scan;
use anyhow::Result;
use entity_proto::Event;
use notify::{RecursiveMode, Watcher};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Apply one changed path to the index and return the events it caused.
pub fn apply(idx: &Index, node: &str, path: &Path) -> Result<Vec<Event>> {
    let mut out = Vec::new();
    let ev = |kind: &str, body| Event::new(node, "store", kind, body);
    if path.is_dir() {
        for e in walkdir::WalkDir::new(path).follow_links(false).into_iter().flatten() {
            if e.file_type().is_file() {
                out.extend(apply(idx, node, e.path())?);
            }
        }
    } else if path.exists() {
        if let Some((change, r)) = scan::index_one(idx, node, path)? {
            let body = json!({"hash": r.hash, "where": format!("{node}:{}", r.path), "kind": r.kind, "size": r.size});
            match change {
                Change::New => out.push(ev("file.new", body)),
                Change::Changed => out.push(ev("file.changed", body)),
                Change::Same => {}
            }
        }
    } else if let Some(p) = path.to_str() {
        for (p, hash) in idx.remove(node, p)? {
            out.push(ev("file.gone", json!({"hash": hash, "where": format!("{node}:{p}")})));
        }
    }
    Ok(out)
}

pub fn watch(idx: &Index, root: &Path, node: &str, threads: usize) -> Result<()> {
    let root = PathBuf::from(scan::root_str(root)?);
    let (tx, rx) = mpsc::channel();
    let mut w = notify::recommended_watcher(tx)?;
    w.watch(&root, RecursiveMode::Recursive)?;
    // catch up with whatever happened while nobody was watching
    let st = scan::scan(idx, &root, node, threads, false)?;
    eprintln!("watching {} ({st})", root.display());
    let mut stdout = std::io::stdout().lock();
    loop {
        let first = rx.recv()?;
        let mut paths = BTreeSet::new();
        let mut take = |r: notify::Result<notify::Event>| {
            if let Ok(e) = r {
                paths.extend(e.paths);
            }
        };
        take(first);
        // let bursts settle (a copy fires many writes)
        while let Ok(r) = rx.recv_timeout(Duration::from_millis(300)) {
            take(r);
        }
        idx.conn.execute_batch("BEGIN")?;
        for p in &paths {
            match apply(idx, node, p) {
                Ok(evs) => {
                    for e in evs {
                        writeln!(stdout, "{}", serde_json::to_string(&e)?)?;
                    }
                }
                Err(e) => eprintln!("skip: {e}"),
            }
        }
        idx.conn.execute_batch("COMMIT")?;
        stdout.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apply_emits_new_changed_gone() {
        let dir = tempfile::tempdir().unwrap();
        let idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        let f = dir.path().canonicalize().unwrap().join("a.txt");
        std::fs::write(&f, "one").unwrap();
        let kinds = |evs: Vec<Event>| evs.into_iter().map(|e| e.kind).collect::<Vec<_>>();
        assert_eq!(kinds(apply(&idx, "n", &f).unwrap()), ["file.new"]);
        assert!(apply(&idx, "n", &f).unwrap().is_empty());
        std::fs::write(&f, "two!").unwrap();
        assert_eq!(kinds(apply(&idx, "n", &f).unwrap()), ["file.changed"]);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(kinds(apply(&idx, "n", &f).unwrap()), ["file.gone"]);
        assert!(apply(&idx, "n", &f).unwrap().is_empty());
    }
}
