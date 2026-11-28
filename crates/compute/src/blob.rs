//! A local content-addressed blob directory: `<dir>/<hex>` holds the bytes of `b3:<hex>`.
//! This stands in for the iroh-blobs store that crates/wire is building.
use anyhow::{bail, Context, Result};
use entity_proto::Hash;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Blobs {
    dir: PathBuf,
}

/// "b3:<hex>" -> "<hex>", refusing anything that is not a BLAKE3 hash (it becomes a file name).
pub fn hex(hash: &str) -> Result<&str> {
    let h = hash.strip_prefix("b3:").unwrap_or(hash);
    if h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("not a b3 hash: {hash}");
    }
    Ok(h)
}

impl Blobs {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Self { dir })
    }

    pub fn path(&self, hash: &str) -> Result<PathBuf> {
        Ok(self.dir.join(hex(hash)?))
    }

    pub fn has(&self, hash: &str) -> bool {
        self.path(hash).map(|p| p.is_file()).unwrap_or(false)
    }

    pub fn size(&self, hash: &str) -> u64 {
        self.path(hash).ok().and_then(|p| fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
    }

    pub fn put_bytes(&self, bytes: &[u8]) -> Result<Hash> {
        self.put_reader(bytes)
    }

    /// Stream bytes in, hashing as we go, then rename into place (atomic, idempotent).
    pub fn put_reader(&self, mut r: impl Read) -> Result<Hash> {
        let tmp = self.dir.join(format!(".tmp-{}", ulid::Ulid::new()));
        let mut f = fs::File::create(&tmp)?;
        let mut h = blake3::Hasher::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            f.write_all(&buf[..n])?;
        }
        drop(f);
        let hash = format!("b3:{}", h.finalize().to_hex());
        fs::rename(&tmp, self.path(&hash)?)?;
        Ok(hash)
    }

    /// Store bytes that claim to have `hash`; reject them if they do not.
    pub fn put_verified(&self, hash: &str, r: impl Read) -> Result<()> {
        let got = self.put_reader(r)?;
        if got != hash {
            let _ = fs::remove_file(self.path(&got)?);
            bail!("blob mismatch: wanted {hash}, got {got}");
        }
        Ok(())
    }

    pub fn put_file(&self, p: &Path) -> Result<Hash> {
        self.put_reader(fs::File::open(p).with_context(|| format!("open {}", p.display()))?)
    }

    pub fn get(&self, hash: &str) -> Result<Vec<u8>> {
        fs::read(self.path(hash)?).with_context(|| format!("blob {hash} not held"))
    }

    /// Every hash held. Fine for a prototype; the wire will answer `has?` per hash instead.
    pub fn list(&self) -> Vec<Hash> {
        let mut v: Vec<Hash> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| hex(n).is_ok())
            .map(|n| format!("b3:{n}"))
            .collect();
        v.sort();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_verify() {
        let d = crate::scratch_dir("blobtest");
        let b = Blobs::open(&d).unwrap();
        let h = b.put_bytes(b"hello").unwrap();
        assert_eq!(h, entity_proto::hash_bytes(b"hello"));
        assert!(b.has(&h));
        assert_eq!(b.get(&h).unwrap(), b"hello");
        assert!(b.put_verified(&h, &b"evil"[..]).is_err());
        assert_eq!(b.list(), vec![h]);
        assert!(hex("b3:../../etc/passwd").is_err());
        fs::remove_dir_all(d).unwrap();
    }
}
