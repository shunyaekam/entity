# hands

Hands act on this node. One action is JSON with a `hand` field:

```
entity-hands '{"hand":"shell","cmd":"uptime","timeout_s":30}'
entity-hands '{"hand":"message.out","via":"telegram","chat":123456,"text":"on my way"}'
entity-hands '{"hand":"message.out","via":"imessage","to":"+15550001111","text":"on my way"}'
entity-hands '{"hand":"message.out","via":"whatsapp","chat":"15550001111@s.whatsapp.net","text":"on my way"}'
entity-hands '{"hand":"open","target":"https://example.com"}'
```

| Hand | Does | Result |
|---|---|---|
| `shell` | `sh -c cmd` with a timeout (default 120 s), output captured (64 KB each) | `{code, stdout, stderr, timed_out}` |
| `message.out` | Telegram `sendMessage` (token in `<data>/secrets/telegram`, API base overridable in `secrets/telegram_api`), iMessage via `osascript` on macOS (text passed as an argument, never spliced into the script), or WhatsApp: queued in `<data>/outbox/whatsapp.jsonl`, sent by the sidecar at human pace | `{message_id}` / `{sent:true}` / `{queued:true}` |
| `open` | `open` (macOS) or `xdg-open` on a URL or path | `{opened}` |

There is no permission gate here. Every action is logged as events in `<data>/inbox.jsonl`:
`message.out` when a message went out, and `hand.done` `{hand, action, ok, result|error, ms}` for every action.
The mind runs hands with `{"hand":{…}}`; the gate for outward ones (your choice first) lives in the mind (`crates/mind/src/hand.rs`).
A `hand.done` wakes the mind only if it failed or the action had `"tell":true` (and `hop` < 2).
The first iMessage send asks macOS once to let the terminal control Messages (Automation).
