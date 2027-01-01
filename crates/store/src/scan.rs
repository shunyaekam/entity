//! Walk a folder, hash what changed, write the map. Gentle: a small, fixed thread pool.
//!
//! Quick mode (`scan --quick`) never reads a whole file. It records path, size, mtime,
//! kind, source and made, and reads only headers: the first 64 KB of a photo (EXIF),
//! the moov/mvhd box of a video (by seeking), 16 bytes of anything else, and at most
//! 16 KB of a note. Instead of the BLAKE3 content hash it stores a placeholder
//!
//!   q:<blake3(node \0 path \0 size \0 mtime_ns)>
//!
//! which marks the row as unhashed. It is unique per location, so quick rows never
//! count as duplicates. A later full scan, or `full_hash` on fetch or dedupe, replaces
//! it with the real `b3:` hash. Quick scans keep real hashes they already have.
use crate::db::{is_quick, Change, Index, Record};
use crate::detect;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::fs::{File, Metadata};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Files above this are memory-mapped for hashing; below, read in a stream.
const MMAP_AT: u64 = 16 << 20;
const BATCH: usize = 500;
/// How much of a photo quick mode reads to find its EXIF.
const HEAD: u64 = 64 << 10;
/// How much of a note quick mode keeps for search.
const QUICK_NOTE: u64 = 16 << 10;
const FULL_NOTE: u64 = 256 << 10;

/// Folders never walked: version control, dependency trees, caches, OS litter.
pub const SKIP_DIRS: &[&str] = &[
    ".git", ".hg", ".svn", "node_modules", ".cache", "__pycache__", ".venv", "venv", ".tox", ".docker",
    ".Trash", ".Trashes", ".Spotlight-V100", ".TemporaryItems", ".fseventsd", ".DocumentRevisions-V100",
];

#[derive(Debug, Clone)]
pub struct Opts {
    pub threads: usize,
    /// Read headers only and store placeholder hashes (see the module docs).
    pub quick: bool,
    /// Pause after each file, to leave the disk to others.
    pub throttle: Duration,
    /// Folder names to skip, on top of SKIP_DIRS.
    pub skip: Vec<String>,
    pub progress: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { threads: 2, quick: false, throttle: Duration::ZERO, skip: vec![], progress: false }
    }
}

impl Opts {
    fn skip_dir(&self, path: &Path) -> bool {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let parent = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("");
        SKIP_DIRS.contains(&name)
            || self.skip.iter().any(|s| s == name)
            // Immich's generated thumbnails and transcodes
            || (parent == "Immich_Internal" && matches!(name, "thumbs" | "encoded-video"))
    }
}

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
    pub quick: bool,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let s = self.secs.max(1e-9);
        let verb = if self.quick { "read headers of" } else { "hashed" };
        write!(
            f,
            "seen {} files, {verb} {} ({:.1} MB of files) in {:.2}s: {:.0} files/s; new {}, changed {}, gone {}, errors {}",
            self.seen,
            self.hashed,
            self.bytes as f64 / 1e6,
            self.secs,
            self.hashed as f64 / s,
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

/// The placeholder identity of a file that has not been read: see the module docs.
pub fn quick_hash(node: &str, path: &str, size: u64, mtime: i64) -> String {
    let mut h = blake3::Hasher::new();
    h.update(node.as_bytes());
    h.update(&[0]);
    h.update(path.as_bytes());
    h.update(&[0]);
    h.update(&size.to_le_bytes());
    h.update(&mtime.to_le_bytes());
    format!("q:{}", h.finalize().to_hex())
}

/// Everything we know about one file, without touching the index.
/// `quick` reads only headers and stores a placeholder hash.
pub fn analyze(node: &str, path: &Path, meta: &Metadata, quick: bool) -> Result<Record> {
    let p = path.to_str().context("path is not UTF-8")?;
    let size = meta.len();
    let mtime = mtime_ns(meta);
    let hash = if quick { quick_hash(node, p, size, mtime) } else { hash_file(path, size)? };
    let by_ext = detect::kind_by_ext(path);
    // photos (and files the extension says nothing about) get a 64 KB head for EXIF
    let want = if quick && matches!(by_ext, "photo" | "") { HEAD } else { 16 };
    let mut head = Vec::new();
    File::open(path)?.take(want).read_to_end(&mut head)?;
    let kind = detect::kind(path, &head);
    let source = detect::source(p);
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut orientation: Option<u32> = None;
    let mut duration_ms: Option<u64> = None;
    let mut lat: Option<f64> = None;
    let mut lng: Option<f64> = None;
    let mut camera_name: Option<String> = None;
    let (time, camera) = match kind {
        // HEIF keeps EXIF wherever it likes, so it is found by seeking, not from the head
        "photo" if quick && !detect::is_isobmff(&head) => {
            let ex = detect::exif_meta_from(&mut Cursor::new(&head));
            width = ex.width;
            height = ex.height;
            orientation = ex.orientation;
            lat = ex.lat;
            lng = ex.lng;
            let has_cam = ex.camera.is_some();
            camera_name = ex.camera;
            (ex.time, has_cam)
        }
        "photo" => {
            let ex = detect::exif_meta(path);
            width = ex.width;
            height = ex.height;
            orientation = ex.orientation;
            lat = ex.lat;
            lng = ex.lng;
            let has_cam = ex.camera.is_some();
            camera_name = ex.camera;
            (ex.time, has_cam)
        }
        // a container creation date is usually written by the recording device
        "video" => {
            let (t, dur) = detect::video_meta(path);
            duration_ms = dur;
            (t, t.is_some())
        }
        _ => (None, false),
    };
    let time = match kind {
        "photo" | "video" => time.or_else(|| detect::path_time(path)),
        _ => time,
    };
    let mut text = detect::text(path, kind, if quick { QUICK_NOTE } else { FULL_NOTE });
    if text.is_none() && !quick && kind == "doc" && size <= (40 << 20) {
        text = detect::pdf_text(path, 16 << 10);
    }
    let excerpt = detect::make_excerpt(text.as_deref(), 240);
    Ok(Record {
        node: node.into(),
        path: p.into(),
        size,
        mtime,
        hash,
        kind: kind.into(),
        arrived: secs(meta.created().or_else(|_| meta.modified()).unwrap_or(UNIX_EPOCH)),
        time: time.map(|t| t.timestamp()),
        source: source.into(),
        made: detect::made(kind, source, camera),
        text,
        width,
        height,
        orientation,
        duration_ms,
        lat,
        lng,
        camera: camera_name,
        excerpt,
    })
}

pub fn root_str(root: &Path) -> Result<String> {
    let r = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    Ok(r.to_str().context("root is not UTF-8")?.trim_end_matches('/').to_string())
}

/// Full scan with default options (see `scan_with`).
pub fn scan(idx: &Index, root: &Path, node: &str, threads: usize, progress: bool) -> Result<Stats> {
    scan_with(idx, root, node, &Opts { threads, progress, ..Opts::default() })
}

/// Incremental scan: only files whose (path, size, mtime) changed are read. A full scan
/// also reads files that so far only have a quick placeholder hash.
pub fn scan_with(idx: &Index, root: &Path, node: &str, o: &Opts) -> Result<Stats> {
    let start = Instant::now();
    let root_s = root_str(root)?;
    let mut known = idx.known(node, &format!("{root_s}/"))?;
    let mut st = Stats { quick: o.quick, ..Stats::default() };

    // 1. walk (one thread: on spinning disks more readers only add seeks)
    let mut todo: Vec<(PathBuf, Metadata)> = Vec::new();
    let walk = walkdir::WalkDir::new(&root_s).follow_links(false).into_iter();
    for e in walk.filter_entry(|e| e.depth() == 0 || !e.file_type().is_dir() || !o.skip_dir(e.path())) {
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
            Some((size, mtime, q)) if size == meta.len() && mtime == mtime_ns(&meta) && (o.quick || !q) => {}
            _ => todo.push((e.into_path(), meta)),
        }
    }
    // read in inode order: on ext4 that is close to on-disk order, so the head moves less
    #[cfg(unix)]
    todo.sort_by_key(|(_, m)| std::os::unix::fs::MetadataExt::ino(m));

    // 2. read in a small pool, write from this thread in batches
    let (tx, rx) = mpsc::sync_channel::<Result<Record>>(256);
    let node_s = node.to_string();
    let (quick, throttle) = (o.quick, o.throttle);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(o.threads.max(1)).build()?;
    let worker = std::thread::spawn(move || {
        pool.install(|| {
            todo.par_iter().for_each_with(tx, |tx, (p, m)| {
                drop(tx.send(analyze(&node_s, p, m, quick)));
                if !throttle.is_zero() {
                    std::thread::sleep(throttle);
                }
            })
        });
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
        if o.progress && last.elapsed() > Duration::from_secs(5) {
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

/// The real content hash of one file, hashing it now if the index only has a quick
/// placeholder (or the file changed). Use on fetch or dedupe.
pub fn full_hash(idx: &Index, node: &str, path: &Path) -> Result<String> {
    let path = &path.canonicalize().with_context(|| format!("cannot open {}", path.display()))?;
    let p = path.to_str().context("path is not UTF-8")?;
    let meta = std::fs::metadata(path)?;
    if let Some((size, mtime, hash)) = idx.stamp(node, p)? {
        if !is_quick(&hash) && size == meta.len() && mtime == mtime_ns(&meta) {
            return Ok(hash);
        }
    }
    let r = analyze(node, path, &meta, false)?;
    idx.put(&r)?;
    Ok(r.hash)
}

/// Index one path now (used by the watcher). None if it is not an indexable file.
pub fn index_one(idx: &Index, node: &str, path: &Path) -> Result<Option<(Change, Record)>> {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Ok(None) };
    if !meta.is_file() || skip(path, &meta) {
        return Ok(None);
    }
    let p = path.to_str().context("path is not UTF-8")?;
    let unchanged = idx.stamp(node, p)?.map(|(s, m, _)| (s, m)) == Some((meta.len(), mtime_ns(&meta)));
    if unchanged {
        return Ok(None);
    }
    let r = analyze(node, path, &meta, false)?;
    Ok(Some((idx.put(&r)?, r)))
}

#[cfg(test)]
pub(crate) mod tests {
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

    /// A JPEG holding only an EXIF DateTimeOriginal.
    pub fn jpeg_taken(when: &str) -> Vec<u8> {
        let mut tiff = b"MM\0\x2A\0\0\0\x08".to_vec();
        tiff.extend([0, 1, 0x87, 0x69, 0, 4, 0, 0, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0]);
        tiff.extend([0, 1, 0x90, 0x03, 0, 2, 0, 0, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0]);
        tiff.extend(when.as_bytes());
        tiff.push(0);
        let mut f = vec![0xFF, 0xD8, 0xFF, 0xE1];
        f.extend(((tiff.len() + 8) as u16).to_be_bytes());
        f.extend(b"Exif\0\0");
        f.extend(tiff);
        f.extend([0xFF, 0xD9]);
        f
    }

    #[test]
    fn quick_scan_reads_headers_and_upgrades_later() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join("Media/2021/03")).unwrap();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::create_dir_all(root.join("proj/node_modules/x")).unwrap();
        std::fs::create_dir_all(root.join("proj/.git")).unwrap();
        std::fs::write(root.join("Media/2021/03/IMG_1.jpg"), jpeg_taken("2019:07:04 10:00:00")).unwrap();
        std::fs::write(root.join("Media/2021/03/IMG_2.jpg"), vec![0xFFu8, 0xD8, 0xFF, 0xD9]).unwrap();
        std::fs::write(root.join("notes/a.md"), "hello tokyo").unwrap();
        std::fs::write(root.join("proj/node_modules/x/i.js"), "x").unwrap();
        std::fs::write(root.join("proj/.git/HEAD"), "ref").unwrap();
        let idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        let quick = Opts { threads: 1, quick: true, ..Opts::default() };

        let s = scan_with(&idx, &root, "test", &quick).unwrap();
        assert_eq!((s.seen, s.hashed), (3, 3), "node_modules and .git are skipped");
        let hits = idx.query(&Filter::parse("year:2019 kind:photo"), 10).unwrap();
        assert_eq!(hits.len(), 1, "EXIF time from the header");
        assert!(is_quick(&hits[0].hash));
        assert_eq!(idx.query(&Filter::parse("year:2021 kind:photo"), 10).unwrap().len(), 1, "no EXIF: the folder date");
        assert_eq!(idx.query(&Filter::parse("tokyo"), 10).unwrap().len(), 1);
        assert_eq!(scan_with(&idx, &root, "test", &quick).unwrap().hashed, 0, "quick scans are incremental");

        // fetch: one file gets its real hash on demand
        let one = root.join("notes/a.md");
        let h = full_hash(&idx, "test", &one).unwrap();
        assert_eq!(h, hash_file(&one, 11).unwrap());
        assert_eq!(full_hash(&idx, "test", &one).unwrap(), h);

        // a full scan hashes what is still quick, then nothing
        let s = scan(&idx, &root, "test", 1, false).unwrap();
        assert_eq!((s.hashed, s.changed), (2, 2));
        assert_eq!(scan(&idx, &root, "test", 1, false).unwrap().hashed, 0);
        // and quick scans keep the real hashes
        assert_eq!(scan_with(&idx, &root, "test", &quick).unwrap().hashed, 0);
        let q: i64 = idx.conn.query_row("SELECT count(*) FROM things WHERE hash LIKE 'q:%'", [], |r| r.get(0)).unwrap();
        assert_eq!(q, 0, "placeholder rows are dropped once hashed");
    }
}
