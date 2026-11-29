//! Landing received bytes in the store, exactly as received: `in/<origin>/<date> <what>/…`
//! for one-time exports, `in/<origin>/live/<feed>/…` for continuous feeds (append-only).
use anyhow::{bail, Context, Result};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub fn hash_file(p: &Path) -> Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(p).with_context(|| format!("open {}", p.display()))?)?;
    Ok(h.finalize())
}

fn hash_prefix(p: &Path, n: u64) -> Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(p)?.take(n))?;
    Ok(h.finalize())
}

/// Copy one file, verify the copy by BLAKE3, rename into place. Never overwrites.
fn copy_verified(src: &Path, dst: &Path) -> Result<()> {
    if let Some(d) = dst.parent() { fs::create_dir_all(d)?; }
    let tmp = dst.with_file_name(format!(".{}.part", dst.file_name().unwrap_or_default().to_string_lossy()));
    fs::copy(src, &tmp).with_context(|| format!("copy {}", src.display()))?;
    if hash_file(src)? != hash_file(&tmp)? { let _ = fs::remove_file(&tmp); bail!("copy of {} did not verify", src.display()); }
    if dst.exists() { let _ = fs::remove_file(&tmp); bail!("{} appeared while copying", dst.display()); }
    fs::rename(&tmp, dst)?;
    Ok(())
}

/// Land a one-time export (a file or a folder) into `<in>/<origin>/<today> <what>/`.
/// Files already there with the same hash are skipped; a different file of the same name
/// gets a numbered sibling, never an overwrite. Returns the landing folder.
pub fn land_export(in_root: &Path, origin: &str, what: &str, src: &Path) -> Result<PathBuf> {
    let day = chrono::Local::now().format("%Y-%m-%d");
    let dest = in_root.join(crate::text::slug(origin, 60)).join(format!("{day} {}", crate::text::slug_title(what, 60)));
    let files: Vec<(PathBuf, PathBuf)> = if src.is_dir() {
        walkdir::WalkDir::new(src).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file())
            .map(|e| (e.path().to_path_buf(), dest.join(e.path().strip_prefix(src).unwrap()))).collect()
    } else {
        vec![(src.to_path_buf(), dest.join(src.file_name().context("no file name")?))]
    };
    for (s, mut d) in files {
        let mut n = 1;
        while d.exists() {
            if hash_file(&d)? == hash_file(&s)? { break; }
            n += 1;
            let stem = d.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let ext = d.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            d = d.with_file_name(format!("{} ({n}){ext}", stem.trim_end_matches(&format!(" ({})", n - 1))));
        }
        if !d.exists() { copy_verified(&s, &d)?; }
    }
    Ok(dest)
}

#[derive(Debug, PartialEq)]
pub enum Mirrored { Same, New(u64), Appended(u64), Versioned(PathBuf) }

/// Keep `dst` an append-only copy of the growing file `src` (an agent's session log).
/// - missing → copied; - `src` grew and `dst` is its prefix → only the tail is appended;
/// - same size and bytes → nothing; - anything else (rewritten, truncated) → the old copy
///   is kept as `<name>.v<N>` and the new bytes copied, so nothing novel is ever lost.
pub fn mirror(src: &Path, dst: &Path) -> Result<Mirrored> {
    let sl = fs::metadata(src)?.len();
    let Ok(dm) = fs::metadata(dst) else {
        copy_verified(src, dst)?;
        return Ok(Mirrored::New(sl));
    };
    let dl = dm.len();
    if dl <= sl && hash_prefix(src, dl)? == hash_file(dst)? {
        if dl == sl { return Ok(Mirrored::Same); }
        let mut r = File::open(src)?;
        r.seek(SeekFrom::Start(dl))?;
        let mut w = fs::OpenOptions::new().append(true).open(dst)?;
        let n = std::io::copy(&mut r.take(sl - dl), &mut w)?;
        w.sync_all()?;
        return Ok(Mirrored::Appended(n));
    }
    let mut k = 1;
    let keep = loop {
        let c = dst.with_file_name(format!("{}.v{k}", dst.file_name().unwrap_or_default().to_string_lossy()));
        if !c.exists() { break c; }
        k += 1;
    };
    fs::rename(dst, &keep)?;
    copy_verified(src, dst)?;
    Ok(Mirrored::Versioned(keep))
}

/// Write bytes produced by a connector (not copied from a file) under a live feed, append-only.
pub fn append(dst: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(d) = dst.parent() { fs::create_dir_all(d)?; }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(dst)?;
    f.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_appends_and_versions() {
        let t = tempfile::tempdir().unwrap();
        let (s, d) = (t.path().join("a.jsonl"), t.path().join("m/a.jsonl"));
        fs::write(&s, "one\n").unwrap();
        assert_eq!(mirror(&s, &d).unwrap(), Mirrored::New(4));
        assert_eq!(mirror(&s, &d).unwrap(), Mirrored::Same);
        fs::write(&s, "one\ntwo\n").unwrap();
        assert_eq!(mirror(&s, &d).unwrap(), Mirrored::Appended(4));
        assert_eq!(fs::read_to_string(&d).unwrap(), "one\ntwo\n");
        fs::write(&s, "rewritten\n").unwrap();
        assert!(matches!(mirror(&s, &d).unwrap(), Mirrored::Versioned(_)));
        assert_eq!(fs::read_to_string(&d).unwrap(), "rewritten\n");
        assert_eq!(fs::read_to_string(t.path().join("m/a.jsonl.v1")).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn land_is_idempotent() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("export");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/x.json"), "{}").unwrap();
        let a = land_export(&t.path().join("in"), "chatgpt", "export", &src).unwrap();
        let b = land_export(&t.path().join("in"), "chatgpt", "export", &src).unwrap();
        assert_eq!(a, b);
        assert_eq!(fs::read_dir(a.join("sub")).unwrap().count(), 1);
        fs::write(src.join("sub/x.json"), "{\"v\":2}").unwrap();
        land_export(&t.path().join("in"), "chatgpt", "export", &src).unwrap();
        assert_eq!(fs::read_dir(a.join("sub")).unwrap().count(), 2);
    }
}
