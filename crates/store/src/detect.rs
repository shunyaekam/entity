//! Cheap guesses about a file: kind, source, made, its own time, its text.
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Kind from the extension, else from the first bytes.
pub fn kind(path: &Path, head: &[u8]) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let by_ext = match ext.as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "gif" | "webp" | "tif" | "tiff" | "bmp" | "dng" | "cr2"
        | "cr3" | "nef" | "arw" | "orf" | "rw2" | "raf" | "avif" => "photo",
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" | "3gp" | "mts" | "m2ts" | "wmv" | "mpg" | "mpeg" => "video",
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "opus" | "aiff" | "wma" | "amr" => "audio",
        "txt" | "md" | "markdown" | "org" | "rst" | "note" => "note",
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "pages" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx"
        | "key" | "numbers" | "epub" | "tex" => "doc",
        "eml" | "mbox" | "msg" | "emlx" => "mail",
        "html" | "htm" | "mhtml" | "webarchive" | "url" | "webloc" => "web",
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "bz2" | "xz" | "zst" | "dmg" | "iso" => "archive",
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "kt"
        | "swift" | "rb" | "sh" | "zsh" | "lua" | "zig" | "hs" | "ml" | "ex" | "exs" | "cs" | "php" | "sql"
        | "toml" | "yaml" | "yml" | "css" | "scss" | "vue" | "svelte" | "nix" | "el" | "vim" => "code",
        _ => "",
    };
    if !by_ext.is_empty() {
        return by_ext;
    }
    magic(head)
}

fn magic(h: &[u8]) -> &'static str {
    let at = |i: usize, m: &[u8]| h.len() >= i + m.len() && &h[i..i + m.len()] == m;
    if at(0, b"\xFF\xD8\xFF") || at(0, b"\x89PNG") || at(0, b"GIF8") || (at(0, b"RIFF") && at(8, b"WEBP")) {
        "photo"
    } else if at(4, b"ftyp") {
        let brand = h.get(8..12).unwrap_or(b"");
        match brand {
            b"heic" | b"heix" | b"mif1" | b"msf1" | b"avif" => "photo",
            b"M4A " => "audio",
            _ => "video",
        }
    } else if (at(0, b"RIFF") && at(8, b"AVI ")) || at(0, b"\x1A\x45\xDF\xA3") {
        "video"
    } else if at(0, b"ID3") || at(0, b"fLaC") || at(0, b"OggS") || (at(0, b"RIFF") && at(8, b"WAVE")) {
        "audio"
    } else if at(0, b"%PDF") {
        "doc"
    } else if at(0, b"PK\x03\x04") || at(0, b"\x1F\x8B") || at(0, b"7z\xBC\xAF") || at(0, b"Rar!") {
        "archive"
    } else if at(0, b"<!DOCTYPE html") || at(0, b"<html") {
        "web"
    } else {
        "other"
    }
}

/// Where the file came from, guessed from its path.
pub fn source(path: &str) -> &'static str {
    let p = path.to_ascii_lowercase();
    let has = |s: &str| p.contains(s);
    if has("takeout") {
        "takeout"
    } else if has("icloud") || has("mobile documents") {
        "icloud"
    } else if has("whatsapp") {
        "whatsapp"
    } else if has("telegram") {
        "telegram"
    } else if has("/downloads/") || has("/download/") {
        "downloads"
    } else if has("screenshot") || has("スクリーンショット") {
        "screenshot"
    } else if has("/dcim/") || has("camera roll") {
        "camera"
    } else if has("/.git/") || has("/src/") || has("/code/") || has("/projects/") || has("/dev/") {
        "code"
    } else if has("/media/") {
        "media"
    } else if has("/desktop/") {
        "desktop"
    } else if has("/documents/") {
        "documents"
    } else {
        "local"
    }
}

/// Did the user make this thing (true) or receive it (false)?
/// The single place to improve this heuristic.
pub fn made(kind: &str, source: &str, camera: bool) -> bool {
    match (kind, source) {
        (_, "downloads" | "whatsapp" | "telegram") => false,
        ("web", _) => false,
        ("photo" | "video", _) => camera || source == "screenshot" || source == "camera",
        ("note", _) => true,
        ("code", s) => s == "code",
        _ => false,
    }
}

fn parse_exif_time(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim().trim_matches('"');
    let n = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S"))
        .ok()?;
    Some(Utc.from_utc_datetime(&n))
}

/// EXIF capture time and whether a camera wrote the file (Make/Model present).
pub fn exif(path: &Path) -> (Option<DateTime<Utc>>, bool) {
    let Ok(f) = File::open(path) else { return (None, false) };
    let Ok(ex) = exif::Reader::new().read_from_container(&mut BufReader::new(f)) else { return (None, false) };
    let camera = ex.get_field(exif::Tag::Make, exif::In::PRIMARY).is_some()
        || ex.get_field(exif::Tag::Model, exif::In::PRIMARY).is_some();
    let time = [exif::Tag::DateTimeOriginal, exif::Tag::DateTimeDigitized, exif::Tag::DateTime]
        .iter()
        .filter_map(|t| ex.get_field(*t, exif::In::PRIMARY))
        .find_map(|f| parse_exif_time(&f.display_value().to_string()))
        // cameras with an unset clock write 0000 or 1970
        .filter(|t| t.timestamp() > 86_400 * 365);
    (time, camera)
}

/// Creation time from an MP4/MOV `moov/mvhd` box. Only box headers are read.
pub fn video_time(path: &Path) -> Option<DateTime<Utc>> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (start, end) = find_box(&mut f, 0, len, b"moov")?;
    let (mv, _) = find_box(&mut f, start, end, b"mvhd")?;
    f.seek(SeekFrom::Start(mv)).ok()?;
    let mut b = [0u8; 12];
    f.read_exact(&mut b).ok()?;
    let secs = if b[0] == 1 { u64::from_be_bytes(b[4..12].try_into().ok()?) } else { u32::from_be_bytes(b[4..8].try_into().ok()?) as u64 };
    // seconds since 1904-01-01
    let unix = secs.checked_sub(2_082_844_800)? as i64;
    (unix > 86_400 * 365).then(|| Utc.timestamp_opt(unix, 0).single()).flatten()
}

/// Find a child box by type between `from` and `to`; returns its payload range.
fn find_box(f: &mut File, mut pos: u64, to: u64, want: &[u8; 4]) -> Option<(u64, u64)> {
    for _ in 0..10_000 {
        if pos + 8 > to {
            return None;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u32::from_be_bytes(h[0..4].try_into().ok()?) as u64;
        let mut hdr = 8;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            hdr = 16;
        } else if size == 0 {
            size = to - pos;
        }
        if size < hdr {
            return None;
        }
        if &h[4..8] == want {
            return Some((pos + hdr, (pos + size).min(to)));
        }
        pos += size;
    }
    None
}

/// Text worth searching, for notes only (for now). Capped so huge logs stay cheap.
pub fn text(path: &Path, kind: &str) -> Option<String> {
    if kind != "note" {
        return None;
    }
    let mut buf = Vec::new();
    File::open(path).ok()?.take(256 * 1024).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kinds() {
        assert_eq!(kind(Path::new("a/IMG_1.JPG"), b""), "photo");
        assert_eq!(kind(Path::new("a/noext"), b"\x89PNG\r\n"), "photo");
        assert_eq!(kind(Path::new("a/x"), b"\0\0\0\x18ftypqt  "), "video");
        assert_eq!(kind(Path::new("a/x"), b"\0\0\0\x18ftypheic"), "photo");
        assert_eq!(kind(Path::new("notes/a.md"), b""), "note");
        assert_eq!(kind(Path::new("x"), b"hello"), "other");
    }
    #[test]
    fn sources_and_made() {
        assert_eq!(source("/home/u/Takeout/Google Photos/x.jpg"), "takeout");
        assert_eq!(source("/home/u/Downloads/a.pdf"), "downloads");
        assert_eq!(source("/home/u/Media/2019/07/a.jpg"), "media");
        assert!(made("photo", "media", true));
        assert!(!made("photo", "downloads", true));
        assert!(made("note", "local", false));
        assert!(!made("web", "local", false));
    }
    #[test]
    fn mp4_time() {
        // ftyp box, then moov containing mvhd v0 with creation 2019-07-04 00:00:00 UTC
        let created: u32 = (1_562_198_400u64 + 2_082_844_800) as u32;
        let mut mvhd = vec![0u8, 0, 0, 0];
        mvhd.extend(created.to_be_bytes());
        mvhd.extend([0u8; 92]);
        let mut moov_body = ((mvhd.len() + 8) as u32).to_be_bytes().to_vec();
        moov_body.extend(b"mvhd");
        moov_body.extend(&mvhd);
        let mut file = 16u32.to_be_bytes().to_vec();
        file.extend(b"ftypisom\0\0\0\0");
        file.extend(((moov_body.len() + 8) as u32).to_be_bytes());
        file.extend(b"moov");
        file.extend(&moov_body);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v.mp4");
        std::fs::write(&p, file).unwrap();
        assert_eq!(video_time(&p).unwrap().timestamp(), 1_562_198_400);
    }
}
