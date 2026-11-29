//! The `entity-senses` binary: what `entity run` starts as a child process.
use std::process::Command;
use std::time::{Duration, Instant};

fn senses() -> Command { Command::new(env!("CARGO_BIN_EXE_entity-senses")) }

#[test]
fn telegram_without_allow_list_refuses_and_exits() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("secrets")).unwrap();
    std::fs::write(t.path().join("secrets/telegram"), "1:TOKEN").unwrap();
    std::fs::write(t.path().join("secrets/telegram_api"), "http://127.0.0.1:9").unwrap();
    let start = Instant::now();
    let out = senses().args(["--data"]).arg(t.path()).arg("telegram").output().unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("refusing to run without"), "{err}");
    assert!(!t.path().join("inbox.jsonl").exists());
}

#[test]
fn nothing_configured_reads_nothing() {
    let t = tempfile::tempdir().unwrap();
    let out = senses().args(["--data"]).arg(t.path()).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    for s in ["telegram", "imessage", "mail"] { assert!(err.contains(&format!("senses.{s}: not configured")), "{err}"); }
}
