# entity-whatsapp

A small Go sidecar on [whatsmeow](https://github.com/tulir/whatsmeow) (the WhatsApp Web multi-device protocol).
It reads messages and sends replies; `entity run` starts it, feeds it, and restarts it.

**Ban risk.** This is an unofficial client, which breaks WhatsApp's terms. Reading is low risk in practice;
automated sending is what gets numbers banned, sometimes for good. So: **use a burner number first**
(a spare phone or eSIM), and only switch your real number on once the burner has run for a while.
The sidecar only replies into chats that wrote to you in the last 72 h, waits 2–5 s, marks the message read,
shows typing for about as long as typing takes, keeps 5 s between sends and stops at 30 sends an hour.

## Switch it on

```sh
brew install go                                            # once (or https://go.dev/dl)
cd senses/whatsapp && go build -o ../../target/debug/entity-whatsapp . && cd ../..
cargo run -p entity-mind --bin entity -- setup whatsapp    # shows a QR code
#   phone: WhatsApp > Settings > Linked devices > Link a device > scan it
cargo run -p entity-mind --bin entity -- run               # starts WhatsApp with the other senses
```

Put the binary next to `entity` (as above), on your PATH, or point `ENTITY_WHATSAPP` at it.
Optional `<data>/secrets/whatsapp_allow`: phone numbers (or chat ids like `123-456@g.us`), one per line.
Without it every private chat comes in; groups come in only when listed. Your own messages never do.

Files: `<data>/secrets/whatsapp/session.db` (the linked-device keys: treat as a password) and `paired`;
`<data>/senses/whatsapp.chats.json` (when each chat last wrote, for the 72 h rule). To unlink, remove the
device on the phone, or delete `<data>/secrets/whatsapp/`.

## Protocol (JSONL)

| Direction | Line |
|---|---|
| stdout | `{"kind":"message.in","body":{"kind":"whatsapp","from":{"id","name","jid"},"chat":{"id","type"},"text","media":[{"kind","mime"}],"message_id","date"}}` |
| stdout | `{"kind":"message.out","body":{"kind":"whatsapp","to","text","result":{"message_id"}}}` once a reply really went out |
| stdout | `{"kind":"hand.done","body":{"hand":"message.out","ok":false,"error","action":{…}}}` when it could not (wakes the mind) |
| stdin | `{"chat":"<chat id>","text":"…"}`: `entity-hands` queues these in `<data>/outbox/whatsapp.jsonl`, `entity run` feeds them in |

End of stdin means `entity run` is gone, so it stops. Media are listed but not downloaded yet.

`go test .` checks who gets in, the 72 h reply rule and the hourly cap. Nothing in the tests talks to WhatsApp.
