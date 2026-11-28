//! A job's env: the hash of what, besides its command and inputs, decides its bytes.
//! env = BLAKE3(os, arch, and for each tool the job calls: resolved path + `--version`).
//! A tool's version is cached per node in `<home>/env.json`, keyed by path, size and mtime,
//! so the cost is one `--version` per tool per install.
use anyhow::Result;
use entity_proto::Hash;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
/// Words that start a shell segment but are not the tool.
const KEYWORDS: &[&str] = &["if", "then", "else", "elif", "fi", "do", "done", "for", "while", "until", "case", "esac", "in", "{", "}", "!", "function"];
/// Prefixes whose next word is also a tool.
const WRAPPERS: &[&str] = &["env", "exec", "command", "time", "nice", "nohup", "xargs", "timeout"];

/// The tools a command calls: `run[0]`, plus, for `sh -c SCRIPT`, the first word of each
/// segment of the script that resolves on PATH.
pub fn tools(run: &[String]) -> Vec<String> {
    let mut out: Vec<String> = run.first().cloned().into_iter().collect();
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let script = match run {
        [sh, flag, script, ..] if SHELLS.contains(&base(sh).as_str()) && flag == "-c" => script,
        _ => return out,
    };
    for seg in script.split(['|', ';', '&', '(', ')', '\n', '`']) {
        for w in seg.split_whitespace().map(|w| w.trim_matches(['\'', '"'])) {
            if w.contains('=') && !w.starts_with('/') || KEYWORDS.contains(&w) || w.starts_with('-') {
                continue;
            }
            if which(w).is_some() && !out.iter().any(|t| t == w) {
                out.push(w.to_string());
            }
            if !WRAPPERS.contains(&w) {
                break;
            }
        }
    }
    out
}

/// Resolve a command like the job's `Command::new` will (this process's PATH).
pub fn which(cmd: &str) -> Option<PathBuf> {
    if cmd.contains('/') {
        let p = PathBuf::from(cmd);
        return p.is_absolute().then_some(p).filter(|p| p.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(cmd)).find(|p| p.is_file())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Seen {
    size: u64,
    mtime: u64,
    version: String,
}

/// Per-node env cache.
pub struct Envs {
    file: PathBuf,
    seen: Mutex<BTreeMap<String, Seen>>,
}

impl Envs {
    pub fn open(home: &Path) -> Self {
        let file = home.join("env.json");
        let seen = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, seen: Mutex::new(seen) }
    }

    /// The env hash of `run` on this node.
    pub fn env(&self, run: &[String]) -> Result<Hash> {
        let mut parts = vec![];
        let mut dirty = false;
        for t in tools(run) {
            let Some(path) = which(&t) else {
                parts.push((t, String::new(), String::new()));
                continue;
            };
            let key = path.display().to_string();
            let meta = std::fs::metadata(&path)?;
            let mtime = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            let mut seen = self.seen.lock().unwrap();
            let v = match seen.get(&key) {
                Some(s) if s.size == meta.len() && s.mtime == mtime => s.version.clone(),
                _ => {
                    let version = version(&path);
                    seen.insert(key.clone(), Seen { size: meta.len(), mtime, version: version.clone() });
                    dirty = true;
                    version
                }
            };
            parts.push((t, key, v));
        }
        if dirty {
            let seen = self.seen.lock().unwrap();
            let _ = std::fs::write(&self.file, serde_json::to_vec_pretty(&*seen)?);
        }
        let platform = (std::env::consts::OS, std::env::consts::ARCH);
        Ok(entity_proto::hash_bytes(serde_json::to_string(&(platform, parts))?.as_bytes()))
    }
}

/// First line of `tool --version` (2 s limit), else the BLAKE3 of the binary itself.
fn version(path: &Path) -> String {
    let run = || -> Option<String> {
        let mut c = Command::new(path).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let t = Instant::now();
        loop {
            match c.try_wait().ok()? {
                Some(st) if st.success() => break,
                Some(_) => return None,
                None if t.elapsed() > Duration::from_secs(2) => {
                    let _ = c.kill();
                    let _ = c.wait();
                    return None;
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        let mut s = String::new();
        std::io::Read::read_to_string(&mut c.stdout.take()?, &mut s).ok()?;
        s.lines().map(str::trim).find(|l| !l.is_empty()).map(String::from)
    };
    run().unwrap_or_else(|| std::fs::read(path).map(|b| entity_proto::hash_bytes(&b)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn finds_tools_inside_shell_scripts() {
        let t = tools(&v(&["sh", "-c", "LC_ALL=C sort in/0 | gzip -9 -n > out/x.gz; if true; then env FOO=1 cat in/0; fi 2>&1"]));
        assert_eq!(t[0], "sh");
        for w in ["sort", "gzip", "cat", "env"] {
            assert!(t.contains(&w.to_string()), "{w} missing from {t:?}");
        }
        assert!(!t.iter().any(|w| w.contains('=') || w == "if" || w == "1"), "{t:?}");
        assert_eq!(tools(&v(&["cat", "in/0"])), v(&["cat"]));
    }
    #[test]
    fn env_is_stable_and_tool_specific() {
        let home = crate::scratch_dir("env");
        let e = Envs::open(&home);
        let a = e.env(&v(&["sh", "-c", "cat in/0"])).unwrap();
        assert_eq!(a, Envs::open(&home).env(&v(&["sh", "-c", "cat in/0"])).unwrap(), "cached env must match");
        assert_ne!(a, e.env(&v(&["sh", "-c", "wc in/0"])).unwrap());
        std::fs::remove_dir_all(home).unwrap();
    }
}
