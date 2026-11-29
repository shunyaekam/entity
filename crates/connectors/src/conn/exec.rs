//! Wrap a mature tool (icloudpd, mbsync, imessage-exporter, rclone…) as a subprocess.
//! The tool writes into `in/<origin>/live/<name>/` (passed as `$OUT` and `{out}` in its
//! arguments); the connector runs it with a timeout and a clean environment, then records
//! every new or grown file there as a `file` record (the store indexes the bytes themselves).
//! Exit status and stderr become health: words like "login", "2FA", "password",
//! "unauthorized" → `auth_needed`; "rate"/"429" → rate limited; else transient.
use crate::{ConnError, Connector, Layout, Pass, Record};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Exec { pub name: String, pub cmd: Vec<String>, pub origin: String, pub timeout: Duration, pub env: Vec<String> }

impl Exec {
    pub fn out_dir(&self, p: &Pass) -> PathBuf { p.cx.inbox_root.join(&p.origin).join("live").join(crate::text::slug(&self.name, 60)) }
}

/// Map a failed tool's stderr to an error class.
pub fn classify(stderr: &str) -> ConnError {
    let l = stderr.to_ascii_lowercase();
    let tail: String = stderr.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
    if ["login", "2fa", "two-factor", "password", "unauthorized", "authenticat", "401", "403", "token expired", "invalid_grant"].iter().any(|w| l.contains(w)) {
        ConnError::AuthNeeded(tail)
    } else if ["rate limit", "too many requests", "429"].iter().any(|w| l.contains(w)) {
        ConnError::RateLimited(Duration::from_secs(900))
    } else {
        ConnError::Transient(tail)
    }
}

impl Connector for Exec {
    fn name(&self) -> String { self.name.clone() }
    fn origin(&self) -> String { self.origin.clone() }
    fn run(&self, p: &mut Pass) -> Result<(), ConnError> {
        if self.cmd.is_empty() { return Err(ConnError::Fatal("exec: empty cmd".into())); }
        let out = self.out_dir(p);
        std::fs::create_dir_all(&out)?;
        let args: Vec<String> = self.cmd.iter().map(|a| a.replace("{out}", &out.to_string_lossy())).collect();
        let mut c = Command::new(&args[0]);
        c.args(&args[1..]).current_dir(&out).env_clear().env("OUT", &out).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for k in ["PATH", "HOME", "LANG", "USER", "TMPDIR"].iter().map(|s| s.to_string()).chain(self.env.iter().cloned()) {
            if let Ok(v) = std::env::var(&k) { c.env(&k, v); }
        }
        let mut child = c.spawn().map_err(|e| ConnError::Fatal(format!("start {}: {e}", args[0])))?;
        let (mut so, mut se) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let t_out = std::thread::spawn(move || { let mut s = Vec::new(); let _ = so.read_to_end(&mut s); s });
        let t_err = std::thread::spawn(move || { let mut s = Vec::new(); let _ = se.read_to_end(&mut s); s });
        let t0 = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? { break Some(s); }
            if t0.elapsed() > self.timeout { let _ = child.kill(); let _ = child.wait(); break None; }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _ = t_out.join();
        let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
        // whatever it wrote is kept and recorded, even if it then failed
        for e in walkdir::WalkDir::new(&out).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let path = e.path().to_path_buf();
            let key = path.to_string_lossy().to_string();
            if !p.changed(&key, &path) { continue; }
            let rel = path.strip_prefix(&out).unwrap_or(&path).to_string_lossy().to_string();
            let m = std::fs::metadata(&path)?;
            let t = m.modified().ok().map(chrono::DateTime::<chrono::Utc>::from);
            let r = Record::new(format!("{}:{rel}", self.name), "file").at(t).titled(rel.clone()).from(&key).with("size", m.len());
            p.put(&format!("{}-files", crate::text::slug(&self.name, 40)), Layout::Month, r)?;
            p.done(&key, &path)?;
        }
        match status {
            None => Err(ConnError::Transient(format!("timed out after {}s", self.timeout.as_secs()))),
            Some(s) if s.success() => Ok(()),
            Some(s) => Err(match classify(&stderr) { ConnError::Transient(t) => ConnError::Transient(format!("exit {s}: {t}")), e => e }),
        }
    }
}
