//! Reading append-only JSONL from a byte offset: only whole lines (ending in `\n`) are handed out,
//! so a line the engine is still writing is read on the next pass, never half.
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

/// Call `f` for every complete line from `from`; returns the offset after the last complete line.
/// If the file is now shorter than `from` (rewritten), it starts again from 0.
pub fn each_line(path: &Path, from: u64, mut f: impl FnMut(&str)) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut at = if from > len { 0 } else { from };
    file.seek(SeekFrom::Start(at))?;
    let mut r = BufReader::with_capacity(1 << 16, file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 || buf.last() != Some(&b'\n') { break; }
        at += n as u64;
        let line = String::from_utf8_lossy(&buf[..n - 1]);
        let line = line.trim_end_matches('\r');
        if !line.is_empty() { f(line); }
    }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn partial_lines_wait() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.jsonl");
        std::fs::write(&p, "one\ntwo\nthr").unwrap();
        let mut got = vec![];
        let at = each_line(&p, 0, |l| got.push(l.to_string())).unwrap();
        assert_eq!(got, ["one", "two"]);
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"ee\n").unwrap();
        let mut more = vec![];
        let at2 = each_line(&p, at, |l| more.push(l.to_string())).unwrap();
        assert_eq!(more, ["three"]);
        assert_eq!(at2, 14);
        std::fs::write(&p, "new\n").unwrap();
        let mut again = vec![];
        each_line(&p, at2, |l| again.push(l.to_string())).unwrap();
        assert_eq!(again, ["new"], "a shorter file is read from the start");
    }
}
