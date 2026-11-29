//! Voice in the loop: the face as a child process.
//! Its stdout carries `you.said` events → emitted here (they wake the mind).
//! Every `mind.said` → one `{"say":…}` line on its stdin → spoken.
//! Without `--mic` the face only speaks (`--no-mic`).
//!
//! Two faces speak the same JSONL contract (docs/face.md):
//! - **native** (`apps/face-swift`, binary `entity-face`): Swift + FluidAudio on the ANE, echo
//!   cancellation, Smart Turn. The default on macOS when the binary is built.
//! - **python** (`face/`, uv): the v1 prototype, the fallback. Also used when the native face
//!   dies at startup. `ENTITY_FACE=python` forces it; `ENTITY_FACE_BIN` points at a native binary.
use entity_kernel::Kernel;
use entity_proto::Event;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// A face that ran at least this long is restarted when it dies; one that dies sooner is broken.
const HEALTHY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Face {
    /// The Swift binary.
    Native(PathBuf),
    /// The uv project dir of the Python face.
    Python(PathBuf),
}

/// Where the native face is built by default (outside iCloud-synced ~/Documents).
pub fn native_default() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    home.join(".cache/entity-face-swift/build/release/entity-face")
}

/// Which face to start: `ENTITY_FACE=python` forces v1; otherwise the native face if a binary
/// exists (`ENTITY_FACE_BIN`, next to this executable, or the default build path), on macOS only.
pub fn pick(python_dir: &Path) -> Face {
    let mut c: Vec<PathBuf> = vec![];
    if let Ok(p) = std::env::var("ENTITY_FACE_BIN") { c.push(p.into()); }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) { c.push(d.join("entity-face")); }
    c.push(native_default());
    choose(std::env::var("ENTITY_FACE").ok().as_deref(), cfg!(target_os = "macos"), c, python_dir)
}

/// The first native candidate that exists, unless python is forced or this isn't a Mac.
fn choose(forced: Option<&str>, mac: bool, candidates: Vec<PathBuf>, python_dir: &Path) -> Face {
    let py = Face::Python(python_dir.to_path_buf());
    if forced == Some("python") || !mac { return py; }
    candidates.into_iter().find(|p| p.is_file()).map(Face::Native).unwrap_or(py)
}

/// The command that starts the face.
pub fn command(face: &Face, node: &str, mic: bool) -> Command {
    let mut c = match face {
        Face::Native(bin) => {
            let mut c = Command::new(bin);
            c.args(["--node", node]);
            c
        }
        Face::Python(dir) => {
            let uv = std::env::var("ENTITY_UV").unwrap_or_else(|_| "uv".into());
            let mut c = Command::new(uv);
            c.arg("run").arg("--project").arg(dir).args(["face", "--node", node]).current_dir(dir);
            c
        }
    };
    if !mic { c.arg("--no-mic"); }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
    c
}

/// One line from the face → the event to emit, if it is a `you.said` with words.
pub fn heard(line: &str) -> Option<Event> {
    let ev: Event = serde_json::from_str(line.trim()).ok()?;
    (ev.kind == "you.said" && ev.body["text"].as_str().is_some_and(|t| !t.trim().is_empty())).then_some(ev)
}

/// One event → the line the face should speak, if any.
pub fn say_line(ev: &Event) -> Option<String> {
    if ev.kind != "mind.said" { return None; }
    let text = ev.body["text"].as_str()?.trim();
    (!text.is_empty()).then(|| json!({"say": text}).to_string())
}

pub async fn run(k: Arc<Kernel>, dir: PathBuf, mic: bool) {
    let mut face = pick(&dir);
    loop {
        if let Face::Python(d) = &face {
            if !d.join("pyproject.toml").is_file() {
                eprintln!("entity: voice off: no face at {} (set ENTITY_FACE_DIR, or build apps/face-swift)", d.display());
                return;
            }
        }
        eprintln!("entity: face: {}", match &face { Face::Native(b) => format!("native ({})", b.display()), Face::Python(d) => format!("python ({})", d.display()) });
        let started = Instant::now();
        let mut child = match command(&face, &k.node, mic).spawn() {
            Ok(c) => c,
            Err(e) if matches!(face, Face::Native(_)) => { eprintln!("entity: native face failed to start ({e}); trying the python face"); face = Face::Python(dir.clone()); continue; }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("entity: voice off: uv not found (install: curl -LsSf https://astral.sh/uv/install.sh | sh)");
                return;
            }
            Err(e) => { eprintln!("entity: voice off: {e}"); return; }
        };
        let (mut stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        // ear → events
        let k2 = k.clone();
        let ear = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if let Some(ev) = heard(&l) { let _ = k2.emit(ev); }
            }
        });
        // events → mouth
        let mut rx = k.subscribe();
        let mouth = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => if let Some(l) = say_line(&ev) {
                        if stdin.write_all(format!("{l}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() { return; }
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return,
                }
            }
        });
        let status = child.wait().await;
        ear.abort();
        mouth.abort();
        let ran = started.elapsed();
        let ok = status.as_ref().is_ok_and(|s| s.success());
        eprintln!("entity: face stopped after {} s ({})", ran.as_secs(), status.map(|s| s.to_string()).unwrap_or_else(|e| e.to_string()));
        if ran < HEALTHY {
            if !ok && matches!(face, Face::Native(_)) {
                eprintln!("entity: native face broken; falling back to the python face");
                face = Face::Python(dir.clone());
                continue;
            }
            if !ok { eprintln!("entity: voice off (to see why: cd {} && uv sync && uv run face --no-mic)", dir.display()); }
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_lines_in_and_out() {
        let ev = Event::new("mac", "face", "you.said", json!({"text": "hi there", "latency_ms": 450}));
        assert_eq!(heard(&serde_json::to_string(&ev).unwrap()).unwrap().body["text"], "hi there");
        assert!(heard("face: ready in 1.2 s").is_none());
        assert!(heard(&serde_json::to_string(&Event::new("mac", "face", "you.said", json!({"text": " "}))).unwrap()).is_none());
        let said = Event::new("mac", "mind", "mind.said", json!({"text": "Done."}));
        assert_eq!(say_line(&said).unwrap(), r#"{"say":"Done."}"#);
        assert!(say_line(&Event::new("mac", "mind", "scene.set", json!({}))).is_none());
    }

    #[test]
    fn native_face_is_picked_when_built() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(command(&Face::Native("/x/entity-face".into()), "mac", false).as_std().get_args().collect::<Vec<_>>(), ["--node", "mac", "--no-mic"]);
        let py = command(&Face::Python(dir.path().into()), "mac", true);
        assert!(py.as_std().get_args().any(|a| a == "face") && !py.as_std().get_args().any(|a| a == "--no-mic"));
        let bin = dir.path().join("entity-face");
        let none = dir.path().join("missing");
        assert_eq!(choose(None, true, vec![none.clone()], dir.path()), Face::Python(dir.path().into()), "not built: python");
        std::fs::write(&bin, "").unwrap();
        assert_eq!(choose(None, true, vec![none, bin.clone()], dir.path()), Face::Native(bin.clone()));
        assert_eq!(choose(Some("python"), true, vec![bin.clone()], dir.path()), Face::Python(dir.path().into()));
        assert_eq!(choose(None, false, vec![bin], dir.path()), Face::Python(dir.path().into()), "native is macOS only");
    }

    /// A stand-in face (a shell script) proves the plumbing: says reach its stdin, its stdout
    /// becomes events on the bus.
    #[tokio::test]
    async fn a_fake_face_talks_through_the_loop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pyproject.toml"), "").unwrap();
        // fake uv: echo each say line back as a you.said event
        let uv = dir.path().join("uv");
        std::fs::write(&uv, "#!/bin/sh\nwhile read l; do printf '{\"id\":\"01JD0000000000000000000000\",\"time\":\"2026-11-28T00:00:00Z\",\"node\":\"t\",\"source\":\"face\",\"kind\":\"you.said\",\"body\":{\"text\":\"heard %s\"}}\\n' \"$(echo $l | wc -c | tr -d ' ')\"; done\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&uv, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("ENTITY_UV", &uv);
        std::env::set_var("ENTITY_FACE", "python");
        let k = Kernel::open(dir.path().join("data"), "t").unwrap();
        let mut rx = k.subscribe();
        tokio::spawn(run(k.clone(), dir.path().into(), false));
        tokio::time::sleep(Duration::from_millis(300)).await;
        k.emit(k.event("mind", "mind.said", json!({"text": "Hello."}))).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), async {
            loop { let e = rx.recv().await.unwrap(); if e.kind == "you.said" { return e; } }
        }).await.expect("the face's you.said came back");
        assert!(got.body["text"].as_str().unwrap().starts_with("heard "));
        assert!(k.events().iter().any(|e| e.kind == "you.said"), "logged like any event");
    }
}
