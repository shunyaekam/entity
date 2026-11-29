//! Which hands events wake the mind. Hands log every action into the inbox (`hand.done`, and
//! `message.out` for each message sent). Waking the mind for each would cost a model call per
//! action and can loop (act → hand.done → wake → act …). So:
//!
//! - `message.out` never wakes: it is the log of something the mind (or the owner) already did.
//! - `hand.done` wakes only if the action failed, or the mind asked to be told (`"tell": true`).
//! - Even then, not past `MAX_HOPS`: an action taken while handling a `hand.done` carries
//!   `hop` = that action's hop + 1 (set by `hand::run`), so a chain of failures stops by itself.
use entity_proto::Event;

/// A hand.done at this hop or deeper never wakes the mind.
pub const MAX_HOPS: u64 = 2;

/// Agent-session events: `session.seen` wakes only for a session that just hit a limit (worth
/// deciding a handoff); a failed `session.continued` wakes; handoff progress and requests never do
/// (the body runs requests itself, with no model call).
pub fn sessions_rule(ev: &Event) -> Option<bool> {
    match ev.kind.as_str() {
        "session.seen" => Some(ev.body["session"]["status"] == "limited"),
        "session.continued" => Some(ev.body["ok"] != true),
        "session.handoff" | "session.continue" => Some(false),
        _ => None,
    }
}

/// Some(decision) for hands events, None for everything else (the general rule decides).
pub fn hands_rule(ev: &Event) -> Option<bool> {
    match ev.kind.as_str() {
        "message.out" => Some(false),
        "hand.done" => {
            let a = &ev.body["action"];
            let failed = ev.body["ok"] != true;
            let tell = a["tell"] == true;
            let hop = a["hop"].as_u64().unwrap_or(0);
            Some((failed || tell) && hop < MAX_HOPS)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn done(ok: bool, action: serde_json::Value) -> Event { Event::new("n", "hands.shell", "hand.done", json!({"ok": ok, "action": action})) }

    #[test]
    fn hands_events() {
        assert_eq!(hands_rule(&Event::new("n", "hands.message.out", "message.out", json!({}))), Some(false));
        assert_eq!(hands_rule(&done(true, json!({"hand": "shell"}))), Some(false), "success is quiet");
        assert_eq!(hands_rule(&done(false, json!({"hand": "shell"}))), Some(true), "failure wakes");
        assert_eq!(hands_rule(&done(true, json!({"hand": "shell", "tell": true}))), Some(true), "asked to be told");
        assert_eq!(hands_rule(&done(false, json!({"hand": "shell", "hop": 1}))), Some(true));
        assert_eq!(hands_rule(&done(false, json!({"hand": "shell", "hop": 2}))), Some(false), "loops stop");
        assert_eq!(hands_rule(&Event::new("n", "senses.telegram", "message.in", json!({}))), None);
    }

    #[test]
    fn sessions_events() {
        let ev = |k: &str, b: serde_json::Value| Event::new("n", "sessions", k, b);
        assert_eq!(sessions_rule(&ev("session.seen", json!({"session": {"status": "waiting"}}))), Some(false));
        assert_eq!(sessions_rule(&ev("session.seen", json!({"session": {"status": "limited"}}))), Some(true));
        assert_eq!(sessions_rule(&ev("session.continued", json!({"ok": true}))), Some(false));
        assert_eq!(sessions_rule(&ev("session.continued", json!({"ok": false}))), Some(true));
        assert_eq!(sessions_rule(&ev("session.continue", json!({}))), Some(false));
    }
}
