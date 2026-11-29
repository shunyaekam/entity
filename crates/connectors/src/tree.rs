//! An export as a tree of files, whether it is a folder or a zip (read in place, never extracted).
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

pub enum Tree {
    Dir(PathBuf),
    Zip(PathBuf, RefCell<zip::ZipArchive<BufReader<File>>>),
}

/// One file inside a tree: its path relative to the tree root (always `/`-separated).
#[derive(Debug, Clone)]
pub struct Entry { pub rel: String, pub size: u64 }

impl Tree {
    /// A folder, or a `.zip` file.
    pub fn open(p: &Path) -> Result<Tree> {
        if p.is_dir() { return Ok(Tree::Dir(p.to_path_buf())); }
        let f = File::open(p).with_context(|| format!("open {}", p.display()))?;
        let z = zip::ZipArchive::new(BufReader::new(f)).with_context(|| format!("read zip {}", p.display()))?;
        Ok(Tree::Zip(p.to_path_buf(), RefCell::new(z)))
    }

    pub fn path(&self) -> &Path { match self { Tree::Dir(p) | Tree::Zip(p, _) => p } }

    /// Every file in the tree, sorted. Hidden AppleDouble files (`._x`, `.DS_Store`) are left out.
    pub fn files(&self) -> Result<Vec<Entry>> {
        let mut v = Vec::new();
        match self {
            Tree::Dir(root) => {
                for e in walkdir::WalkDir::new(root).follow_links(false).into_iter().filter_map(|e| e.ok()) {
                    if !e.file_type().is_file() { continue; }
                    let rel = e.path().strip_prefix(root).unwrap_or(e.path()).to_string_lossy().to_string();
                    #[cfg(windows)]
                    let rel = rel.replace('\\', "/");
                    v.push(Entry { rel, size: e.metadata().map(|m| m.len()).unwrap_or(0) });
                }
            }
            Tree::Zip(_, z) => {
                let mut z = z.borrow_mut();
                for i in 0..z.len() {
                    let f = z.by_index_raw(i)?;
                    if f.is_dir() { continue; }
                    v.push(Entry { rel: f.name().to_string(), size: f.size() });
                }
            }
        }
        v.retain(|e| {
            let base = e.rel.rsplit('/').next().unwrap_or("");
            !base.starts_with("._") && base != ".DS_Store" && !e.rel.starts_with("__MACOSX/")
        });
        v.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(v)
    }

    /// Stream one file to `f`.
    pub fn with_reader<T>(&self, rel: &str, f: impl FnOnce(&mut dyn Read) -> Result<T>) -> Result<T> {
        match self {
            Tree::Dir(root) => {
                let mut r = BufReader::with_capacity(1 << 20, File::open(root.join(rel)).with_context(|| format!("open {rel}"))?);
                f(&mut r)
            }
            Tree::Zip(_, z) => {
                let mut z = z.borrow_mut();
                let mut m = z.by_name(rel).with_context(|| format!("zip member {rel}"))?;
                f(&mut m)
            }
        }
    }

    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        self.with_reader(rel, |r| { let mut b = Vec::new(); r.read_to_end(&mut b)?; Ok(b) })
    }

    pub fn read_string(&self, rel: &str) -> Result<String> {
        let b = self.read(rel)?;
        Ok(match String::from_utf8(b) { Ok(s) => s, Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned() }
            .trim_start_matches('\u{feff}').to_string())
    }

    /// Where a file's bytes are, for a record's `source`: `/abs/dir/rel` or `/abs/x.zip#rel`.
    pub fn source(&self, rel: &str) -> String {
        match self {
            Tree::Dir(root) => root.join(rel).to_string_lossy().into_owned(),
            Tree::Zip(p, _) => format!("{}#{rel}", p.display()),
        }
    }

    /// (checkpoint key, file whose fingerprint stands for it). For a zip that is the zip itself.
    pub fn key(&self, rel: &str) -> (String, PathBuf) {
        match self {
            Tree::Dir(root) => { let p = root.join(rel); (p.to_string_lossy().into_owned(), p) }
            Tree::Zip(p, _) => (format!("{}#{rel}", p.display()), p.clone()),
        }
    }
}

/// Open each path as trees: a folder is one tree, a zip is one tree, and a folder holding
/// Takeout-style split zips (`takeout-…-001.zip`, `-002.zip`) gives one tree per zip.
pub fn open_all(paths: &[PathBuf]) -> Result<Vec<Tree>> {
    let mut v = Vec::new();
    for p in paths {
        if p.is_dir() {
            let zips: Vec<PathBuf> = std::fs::read_dir(p)?.flatten().map(|e| e.path())
                .filter(|q| q.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) && q.is_file()).collect();
            let others = std::fs::read_dir(p)?.flatten().any(|e| e.path().is_dir());
            if !zips.is_empty() && !others {
                let mut zips = zips;
                zips.sort();
                for z in zips { v.push(Tree::open(&z)?); }
                continue;
            }
        }
        v.push(Tree::open(p)?);
    }
    Ok(v)
}
