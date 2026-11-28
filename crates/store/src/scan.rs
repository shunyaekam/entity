//! Walk a folder, hash what changed, write the map. Gentle: a small, fixed thread pool.
use crate::db::{Change, Index, Record};
use crate::detect;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Files above this are memory-mapped for hashing; below, read in a stream.
const MMAP_AT: u64 = 16 << 20;
const BATCH: usize = 500;

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub seen: u64,
    pub hashed: u64,
    pub bytes: u64,
    pub new: u64,
    pub changed: u64,
    pub gone: u64,
    pub errors: u64,
    pub secs: f64,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let s = self.secs.max(1e-9);
        write!(
            f,
            "seen {} files, hashed {} ({:.1} MB) in {:.2}s: {:.0} files/s, {:.1} MB/s; new {}, changed {}, gone {}, errors {}",
            self.seen,
            self.hashed,
            self.bytes as f64 / 1e6,
            self.secs,
            self.hashed as f64 / s,
            self.bytes as f64 / 1e6 / s,
            self.new,
            self.changed,
            self.gone,
            self.errors
        )
    }
}

fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn mtime_ns(m: &Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

/// Files we never index: empty files, OS litter, the index itself.
pub fn skip(path: &Path, meta: &Metadata) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    meta.len() == 0
        || matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
        || name.starts_with("._")
        || name.ends_with(".sqlite")
        || name.ends_with(".sqlite-wal")
        || name.ends_with(".sqlite-shm")
}

pub fn hash_file(path: &Path, size: u64) -> Result<String> {
    let mut h = blake3::Hasher::new();
    if size >= MMAP_AT {
        h.update_mmap(path)?;
    } else {
        h.update_reader(File::open(path)?)?;
    }
    Ok(format!("b3:{}", h.finalize().to_hex()))
}

/// Everything we know about one file, without touching the index.
pub fn analyze(node: &str, path: &Path, meta: &Metadata) -> Result<Record> {
    let p = path.to_str().context("path is not UTF-8")?;
    let size = meta.len();
    let hash = hash_file(path, size)?;
    let mut head = [0u8; 16];
    let n = File::open(path)?.read(&mut head)?;
    let kind = detect::kind(path, &head[..n]);
    let source = detect::source(p);
    let (time, camera) = match kind {
        "photo" => detect::exif(path),
        // a container creation date is usually written by the recording device
        "video" => detect::video_time(path).map_or((None, false), |t| (Some(t), true)),
        _ => (None, false),
    };
    Ok(Record {
        node: node.into(),
        path: p.into(),
        size,
        mtime: mtime_ns(meta),
        hash,
        kind: kind.into(),
        arrived: secs(meta.created().or_else(|_| meta.modified()).unwrap_or(UNIX_EPOCH)),
        time: time.map(|t| t.timestamp()),
        source: source.into(),
        made: detect::made(kind, source, camera),
        text: detect::text(path, kind),
    })
}

pub fn root_str(root: &Path) -> Result<String> {
    let r = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    Ok(r.to_str().context("root is not UTF-8")?.trim_end_matches('/').to_string())
}

/// Incremental scan: only files whose (path, size, mtime) changed are hashed.
pub fn scan(idx: &Index, root: &Path, node: &str, threads: usize, progress: bool) -> Result<Stats> {
    let start = Instant::now();
    let root_s = root_str(root)?;
    let mut known = idx.known(node, &format!("{root_s}/"))?;
    let mut st = Stats::default();

    // 1. walk (one thread: on spinning disks more readers only add seeks)
    let mut todo: Vec<(PathBuf, Metadata)> = Vec::new();
    for e in walkdir::WalkDir::new(&root_s).follow_links(false) {
        let Ok(e) = e else {
            st.errors += 1;
            continue;
        };
        if !e.file_type().is_file() {
            continue;
        }
        let Ok(meta) = e.metadata() else {
            st.errors += 1;
            continue;
        };
        if skip(e.path(), &meta) {
            continue;
        }
        let Some(p) = e.path().to_str() else {
            st.errors += 1;
            continue;
        };
        st.seen += 1;
        match known.remove(p) {
            Some((size, mtime)) if size == meta.len() && mtime == mtime_ns(&meta) => {}
            _ => todo.push((e.into_path(), meta)),
        }
    }

    // 2. hash in a small pool, write from this thread in batches
    let (tx, rx) = mpsc::sync_channel::<Result<Record>>(256);
    let node_s = node.to_string();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads.max(1)).build()?;
    let worker = std::thread::spawn(move || {
        pool.install(|| todo.par_iter().for_each_with(tx, |tx, (p, m)| drop(tx.send(analyze(&node_s, p, m)))));
    });
    let mut in_batch = 0;
    let mut last = Instant::now();
    idx.conn.execute_batch("BEGIN")?;
    for r in rx {
        let Ok(r) = r else {
            st.errors += 1;
            continue;
        };
        st.hashed += 1;
        st.bytes += r.size;
        match idx.put(&r)? {
            Change::New => st.new += 1,
            Change::Changed => st.changed += 1,
            Change::Same => {}
        }
        in_batch += 1;
        if in_batch >= BATCH {
            idx.conn.execute_batch("COMMIT; BEGIN")?;
            in_batch = 0;
        }
        if progress && last.elapsed() > Duration::from_secs(5) {
            last = Instant::now();
            st.secs = start.elapsed().as_secs_f64();
            eprintln!("… {st}");
        }
    }
    worker.join().ok();

    // 3. whatever was known but not seen is gone
    for p in known.keys() {
        st.gone += idx.remove(node, p)?.len() as u64;
    }
    idx.conn.execute_batch("COMMIT")?;
    st.secs = start.elapsed().as_secs_f64();
    Ok(st)
}

/// Index one path now (used by the watcher). None if it is not an indexable file.
pub fn index_one(idx: &Index, node: &str, path: &Path) -> Result<Option<(Change, Record)>> {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Ok(None) };
    if !meta.is_file() || skip(path, &meta) {
        return Ok(None);
    }
    let p = path.to_str().context("path is not UTF-8")?;
    let unchanged = idx
        .conn
        .query_row("SELECT size, mtime FROM locations WHERE node = ?1 AND path = ?2", rusqlite::params![node, p], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?))
        })
        .ok()
        == Some((meta.len(), mtime_ns(&meta)));
    if unchanged {
        return Ok(None);
    }
    let r = analyze(node, path, &meta)?;
    Ok(Some((idx.put(&r)?, r)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Filter;

    #[test]
    fn scan_incremental_dups_and_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("files");
        std::fs::create_dir_all(root.join("Downloads")).unwrap();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/trip.md"), "We went to Tokyo in spring").unwrap();
        std::fs::write(root.join("Downloads/a.bin"), vec![7u8; 1000]).unwrap();
        std::fs::write(root.join("notes/copy.bin"), vec![7u8; 1000]).unwrap();
        std::fs::write(root.join("empty.txt"), "").unwrap();
        let idx = Index::open(&dir.path().join("i.sqlite")).unwrap();

        let s = scan(&idx, &root, "test", 2, false).unwrap();
        assert_eq!((s.seen, s.hashed, s.new), (3, 3, 3));

        let s = scan(&idx, &root, "test", 2, false).unwrap();
        assert_eq!((s.seen, s.hashed), (3, 0), "second scan must skip unchanged files");

        let hits = idx.query(&Filter::parse("text:tokyo"), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, "note");
        assert!(hits[0].made);
        let hits = idx.query(&Filter::parse("kind:note made:true trip"), 10).unwrap();
        assert_eq!(hits.len(), 1);

        let d = idx.dups().unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].1, d[0].2.len()), (1000, 2));

        std::fs::remove_file(root.join("notes/copy.bin")).unwrap();
        std::fs::write(root.join("notes/trip.md"), "Now it is about Osaka").unwrap();
        let s = scan(&idx, &root, "test", 1, false).unwrap();
        assert_eq!((s.hashed, s.changed, s.gone), (1, 1, 1));
        assert!(idx.dups().unwrap().is_empty());
        assert!(idx.query(&Filter::parse("tokyo"), 10).unwrap().is_empty());
        assert_eq!(idx.query(&Filter::parse("osaka"), 10).unwrap().len(), 1);
        let n: i64 = idx.conn.query_row("SELECT count(*) FROM things", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2, "old note hash must be dropped");
    }
}
