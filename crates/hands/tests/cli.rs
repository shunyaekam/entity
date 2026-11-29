//! The `entity-hands` binary: what the mind runs for a `{"hand":…}` action.
use std::process::Command;

#[test]
fn runs_one_action_and_logs_it_in_the_inbox() {
    let t = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_entity-hands")).arg("--data").arg(t.path())
        .arg(r#"{"hand":"shell","cmd":"echo hi","tell":true}"#).output().unwrap();
    assert!(out.status.success());
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["stdout"], "hi\n");
    let inbox = std::fs::read_to_string(t.path().join("inbox.jsonl")).unwrap();
    let ev: serde_json::Value = serde_json::from_str(inbox.trim()).unwrap();
    assert_eq!(ev["kind"], "hand.done");
    assert_eq!(ev["body"]["ok"], true);
    assert_eq!(ev["body"]["action"]["tell"], true, "the action (with tell/hop) is echoed so the mind's wake filter can read it");
}
