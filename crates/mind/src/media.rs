//! Native WebP thumbnail pyramid (`sm` 320px, `md` 1440px) for Photos, Videos, and PDFs.
//!
//! - Sharded disk cache: `<data>/cache/thumbs/<a0..2>/<a2..4>/<safe_hash>_{sm,md}.webp`
//! - Bounded concurrency (`Semaphore(2)` interactive, `Semaphore(1)` background pre-bake)
//! - Single-flight deduplication so concurrent scrolls never stampede the same hash
//! - Native Linux tools (`vipsthumbnail`, `ffmpegthumbnailer`/`ffmpeg`, `pdftoppm`) at idle priority
use entity_store::Index as StoreIndex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, Semaphore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbTier {
    Sm,
    Md,
}

impl ThumbTier {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sm" | "small" | "grid" => Some(Self::Sm),
            "md" | "medium" | "stage" | "lg" => Some(Self::Md),
            _ => None,
        }
    }

    pub fn from_px(px: u32) -> Self {
        if px <= 520 { Self::Sm } else { Self::Md }
    }

    pub fn max_px(self) -> u32 {
        match self {
            Self::Sm => 320,
            Self::Md => 1440,
        }
    }

    pub fn quality(self) -> u8 {
        match self {
            Self::Sm => 76,
            Self::Md => 82,
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Self::Sm => "sm",
            Self::Md => "md",
        }
    }
}

/// Shared thumbnail pipeline held in `BridgeState`.
#[derive(Clone)]
pub struct MediaPipeline {
    data: PathBuf,
    node: String,
    interactive_sem: Arc<Semaphore>,
    inflight: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    bake_running: Arc<AtomicBool>,
    baked_count: Arc<AtomicU64>,
    bake_errors: Arc<AtomicU64>,
}

impl MediaPipeline {
    pub fn new(data: PathBuf, node: String) -> Self {
        Self {
            data,
            node,
            interactive_sem: Arc::new(Semaphore::new(2)),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            bake_running: Arc::new(AtomicBool::new(false)),
            baked_count: Arc::new(AtomicU64::new(0)),
            bake_errors: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn stats(&self) -> (bool, u64, u64) {
        (
            self.bake_running.load(Ordering::Relaxed),
            self.baked_count.load(Ordering::Relaxed),
            self.bake_errors.load(Ordering::Relaxed),
        )
    }

    /// Sharded cache path: `<data>/cache/thumbs/<c0..2>/<c2..4>/<safe>_{sm|md}.webp`
    pub fn thumb_path(&self, hash: &str, tier: ThumbTier) -> PathBuf {
        let bare = hash.split_once(':').map(|(_, rest)| rest).unwrap_or(hash);
        let hex: String = bare.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let s1 = hex.get(0..2).unwrap_or("00");
        let s2 = hex.get(2..4).unwrap_or("00");
        let safe: String = hash.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        self.data
            .join("cache/thumbs")
            .join(s1)
            .join(s2)
            .join(format!("{safe}_{}.webp", tier.suffix()))
    }

    /// Ensure a WebP thumbnail exists on disk for `src` (Photo, Video, or PDF).
    /// Returns the cached path if available or successfully generated.
    pub async fn ensure_thumb(&self, src: &Path, hash: &str, tier: ThumbTier) -> Option<PathBuf> {
        let dst = self.thumb_path(hash, tier);
        if dst.is_file() {
            return Some(dst);
        }
        if !is_previewable(src) {
            return None;
        }

        let key = format!("{hash}:{}", tier.suffix());
        loop {
            let (notify, is_leader) = {
                let mut map = self.inflight.lock().unwrap();
                if let Some(existing) = map.get(&key) {
                    (existing.clone(), false)
                } else {
                    let n = Arc::new(Notify::new());
                    map.insert(key.clone(), n.clone());
                    (n, true)
                }
            };

            if !is_leader {
                notify.notified().await;
                if dst.is_file() {
                    return Some(dst);
                }
                return None;
            }

            let permit = self.interactive_sem.clone().acquire_owned().await.ok();
            let src_c = src.to_path_buf();
            let dst_c = dst.clone();
            let data_c = self.data.clone();
            let hash_c = hash.to_string();
            let res = tokio::task::spawn_blocking(move || {
                let ok = bake_sync(&src_c, &dst_c, tier, false);
                if ok && tier == ThumbTier::Sm {
                    let dims = probe_webp_dims(&dst_c);
                    if let Ok(ix) = StoreIndex::open(&data_c.join("index.sqlite")) {
                        let _ = ix.update_thumb_meta(&hash_c, dims.map(|d| d.0), dims.map(|d| d.1), None);
                    }
                }
                ok
            })
            .await
            .unwrap_or(false);
            drop(permit);

            {
                let mut map = self.inflight.lock().unwrap();
                map.remove(&key);
            }
            notify.notify_waiters();

            return res.then_some(dst);
        }
    }

    /// Spawn a gentle background pre-baker (`ionice -c 3`, single-worker) for unbaked photos, videos, and PDFs.
    /// Returns `true` if started, `false` if already running.
    pub fn spawn_background_bake(&self, max_items: usize) -> bool {
        if self.bake_running.swap(true, Ordering::SeqCst) {
            return false;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let sqlite = me.data.join("index.sqlite");
            let mut processed = 0usize;
            while processed < max_items {
                let batch = {
                    let sqlite_c = sqlite.clone();
                    let node_c = me.node.clone();
                    tokio::task::spawn_blocking(move || -> Vec<(String, String, String)> {
                        let Ok(ix) = StoreIndex::open(&sqlite_c) else { return vec![] };
                        let _ = ix.ensure_artifact_meta_backfilled();
                        ix.unbaked_artifacts(&node_c, 64).unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                };
                if batch.is_empty() {
                    break;
                }
                for (hash, path_str, _form) in batch {
                    if processed >= max_items {
                        break;
                    }
                    processed += 1;
                    let src = PathBuf::from(&path_str);
                    let full = if src.is_absolute() { src } else { me.data.join(&src) };
                    let dst_sm = me.thumb_path(&hash, ThumbTier::Sm);
                    let data_c = me.data.clone();
                    let hash_c = hash.clone();
                    let ok = tokio::task::spawn_blocking(move || {
                        if !full.is_file() {
                            return false;
                        }
                        let ok = if dst_sm.is_file() {
                            true
                        } else {
                            bake_sync(&full, &dst_sm, ThumbTier::Sm, true)
                        };
                        if ok {
                            let dims = probe_webp_dims(&dst_sm);
                            if let Ok(ix) = StoreIndex::open(&data_c.join("index.sqlite")) {
                                let _ = ix.update_thumb_meta(&hash_c, dims.map(|d| d.0), dims.map(|d| d.1), None);
                            }
                        }
                        ok
                    })
                    .await
                    .unwrap_or(false);
                    if ok {
                        me.baked_count.fetch_add(1, Ordering::Relaxed);
                    } else {
                        me.bake_errors.fetch_add(1, Ordering::Relaxed);
                        // Mark attempted to avoid infinite retry loops on corrupt files
                        let sqlite_c = sqlite.clone();
                        let hash_c = hash.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(ix) = StoreIndex::open(&sqlite_c) {
                                let _ = ix.update_thumb_meta(&hash_c, None, None, None);
                            }
                        })
                        .await;
                    }
                    // Yield gently between items so HDD stays crisp for interactive traffic
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
            me.bake_running.store(false, Ordering::SeqCst);
        });
        true
    }
}

pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_photo_ext(ext: &str) -> bool {
    matches!(
        ext,
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" | "heif" | "tif" | "tiff" | "avif" | "bmp" | "dng"
    )
}

pub fn is_video_ext(ext: &str) -> bool {
    matches!(ext, "mp4" | "mov" | "m4v" | "mkv" | "webm" | "avi" | "3gp" | "mts" | "m2ts")
}

pub fn is_previewable(path: &Path) -> bool {
    let ext = ext_lower(path);
    is_photo_ext(&ext) || is_video_ext(&ext) || ext == "pdf"
}

fn gentle_cmd(program: &str, idle_io: bool) -> Command {
    #[cfg(target_os = "linux")]
    {
        if idle_io {
            let mut c = Command::new("ionice");
            c.args(["-c", "3", "nice", "-n", "19", program]);
            return c;
        }
        let mut c = Command::new("nice");
        c.args(["-n", "12", program]);
        c
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = idle_io;
        Command::new(program)
    }
}

fn run_quiet(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn vips_to_webp(src: &Path, tmp_webp: &Path, max_px: u32, quality: u8, idle_io: bool) -> bool {
    let out_spec = format!("{}[Q={quality},strip]", tmp_webp.display());
    let mut cmd = gentle_cmd("vipsthumbnail", idle_io);
    cmd.arg(src).args(["-s", &max_px.to_string(), "-o", &out_spec]);
    run_quiet(&mut cmd) && tmp_webp.is_file()
}

fn ffmpeg_to_webp(src: &Path, tmp_webp: &Path, max_px: u32, quality: u8, seek_secs: Option<&str>, idle_io: bool) -> bool {
    let mut cmd = gentle_cmd("ffmpeg", idle_io);
    cmd.args(["-y", "-loglevel", "error"]);
    if let Some(ss) = seek_secs {
        cmd.args(["-ss", ss]);
    }
    cmd.arg("-i")
        .arg(src)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale='min({max_px},iw)':'min({max_px},ih)':force_original_aspect_ratio=decrease"),
            "-q:v",
            &quality.to_string(),
        ])
        .arg(tmp_webp);
    run_quiet(&mut cmd) && tmp_webp.is_file()
}

fn bake_sync(src: &Path, dst: &Path, tier: ThumbTier, idle_io: bool) -> bool {
    if dst.is_file() {
        return true;
    }
    let Some(parent) = dst.parent() else { return false };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let id = ulid::Ulid::new();
    let tmp_webp = parent.join(format!(".bake-{id}.webp"));
    let px = tier.max_px();
    let q = tier.quality();
    let ext = ext_lower(src);

    let ok = if is_photo_ext(&ext) {
        vips_to_webp(src, &tmp_webp, px, q, idle_io) || ffmpeg_to_webp(src, &tmp_webp, px, q, None, idle_io)
    } else if is_video_ext(&ext) {
        let tmp_png = parent.join(format!(".vid-{id}.png"));
        let mut ft = gentle_cmd("ffmpegthumbnailer", idle_io);
        ft.arg("-i")
            .arg(src)
            .arg("-o")
            .arg(&tmp_png)
            .args(["-s", &px.to_string(), "-q", "8"]);
        let ok_vid = if run_quiet(&mut ft) && tmp_png.is_file() {
            vips_to_webp(&tmp_png, &tmp_webp, px, q, idle_io) || ffmpeg_to_webp(&tmp_png, &tmp_webp, px, q, None, idle_io)
        } else {
            ffmpeg_to_webp(src, &tmp_webp, px, q, Some("1"), idle_io)
                || ffmpeg_to_webp(src, &tmp_webp, px, q, Some("0"), idle_io)
        };
        let _ = std::fs::remove_file(&tmp_png);
        ok_vid
    } else if ext == "pdf" {
        let prefix = parent.join(format!(".pdf-{id}"));
        let mut ppm = gentle_cmd("pdftoppm", idle_io);
        ppm.args(["-png", "-f", "1", "-l", "1", "-scale-to", &px.to_string()])
            .arg(src)
            .arg(&prefix);
        let mut ok_pdf = false;
        if run_quiet(&mut ppm) {
            // pdftoppm writes <prefix>-1.png, <prefix>-01.png, or <prefix>-001.png depending on page count
            let candidates = [
                parent.join(format!(".pdf-{id}-1.png")),
                parent.join(format!(".pdf-{id}-01.png")),
                parent.join(format!(".pdf-{id}-001.png")),
                parent.join(format!(".pdf-{id}-0001.png")),
            ];
            if let Some(png) = candidates.iter().find(|p| p.is_file()) {
                ok_pdf = vips_to_webp(png, &tmp_webp, px, q, idle_io)
                    || ffmpeg_to_webp(png, &tmp_webp, px, q, None, idle_io);
            }
            for c in &candidates {
                let _ = std::fs::remove_file(c);
            }
        }
        ok_pdf
    } else {
        false
    };

    if ok && tmp_webp.is_file() {
        if std::fs::rename(&tmp_webp, dst).is_ok() {
            return true;
        }
    }
    let _ = std::fs::remove_file(&tmp_webp);
    false
}

/// Fast zero-dependency WebP header dimension reader (VP8, VP8L, VP8X).
pub fn probe_webp_dims(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut buf = [0u8; 32];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut buf).ok()?;
    if n < 30 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WEBP" {
        return None;
    }
    match &buf[12..16] {
        b"VP8X" => {
            let w = 1 + (u32::from(buf[24]) | (u32::from(buf[25]) << 8) | (u32::from(buf[26]) << 16));
            let h = 1 + (u32::from(buf[27]) | (u32::from(buf[28]) << 8) | (u32::from(buf[29]) << 16));
            Some((w, h))
        }
        b"VP8 " => {
            // Simple lossy bitstream: start code 0x9d 0x01 0x2a at offset 23
            if buf[23] == 0x9d && buf[24] == 0x01 && buf[25] == 0x2a {
                let w = u32::from(u16::from_le_bytes([buf[26], buf[27]]) & 0x3fff);
                let h = u32::from(u16::from_le_bytes([buf[28], buf[29]]) & 0x3fff);
                Some((w, h))
            } else {
                None
            }
        }
        b"VP8L" => {
            if buf[20] == 0x2f {
                let bits = u32::from_le_bytes([buf[21], buf[22], buf[23], buf[24]]);
                let w = 1 + (bits & 0x3fff);
                let h = 1 + ((bits >> 14) & 0x3fff);
                Some((w, h))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharded_thumb_paths_and_extensions() {
        let p = MediaPipeline::new(PathBuf::from("/tmp/entity-test"), "backdesk".into());
        let sm = p.thumb_path("b3:9a4f88cc", ThumbTier::Sm);
        assert!(sm.ends_with("cache/thumbs/9a/4f/b3_9a4f88cc_sm.webp"));
        assert!(is_previewable(Path::new("photo.HEIC")));
        assert!(is_previewable(Path::new("clip.MOV")));
        assert!(is_previewable(Path::new("paper.pdf")));
        assert!(!is_previewable(Path::new("notes.md")));
    }
}
