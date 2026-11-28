# senses

Senses bring the world in as `message.in` events. Run them with:

```
entity-senses [--data <dir>] [telegram|imessage|mail ...]
```

Each event is appended to `<data>/inbox.jsonl`; a running `entity run` takes it and the mind wakes.
A sense without its secret prints `not configured` and the others keep going.

| Sense | Turn it on | Event body |
|---|---|---|
| telegram | `<data>/secrets/telegram`: bot token from @BotFather. Optional `<data>/secrets/telegram_allow`: your numeric user id(s); without it anyone who finds the bot reaches entity. | `{kind:"telegram", from:{id,name,username}, chat:{id,type,title}, text, media:[{kind,hash,size,name,mime}], message_id, date}` |
| imessage | macOS only. Grant **Full Disk Access** to the app that runs `entity-senses` (System Settings > Privacy & Security > Full Disk Access). | `{kind:"imessage", from:{id}, chat:{id,title}, service, text, media:[…], guid, rowid, date}` |
| mail | `<data>/secrets/mail`: `{"host":"imap.example.com","user":"me@example.com","pass":"<app password>"}` (optional `port` 993, `folder` INBOX). | `{kind:"mail", from:{name,address}, to, chat:{id:folder}, subject, text, date, message_id, attachments, uid, size}` |

Media are saved to `<data>/inbox/<blake3-hex>.<ext>` and referenced by hash (`b3:…`).
Cursors (Telegram offset, last iMessage row, last IMAP uid) live in `<data>/senses/`, so a restart neither loses nor repeats messages.
On first start iMessage and mail begin at the newest message; history is not replayed.

## How each works

- **telegram**: Bot API long polling (`getUpdates`, 50 s). Only `message` updates.
- **imessage**: never opens `~/Library/Messages/chat.db`. When its mtime (or its `-wal`'s) changes, it copies `chat.db`, `chat.db-wal` and `chat.db-shm` to a temp dir and reads the copy. Incoming rows only (`is_from_me = 0`), so messages entity sends are not sensed back. Text comes from `text`, or is decoded from `attributedBody` when `text` is NULL (newer macOS). If access is denied it says "needs Full Disk Access" once and keeps checking.
- **mail**: IMAP over TLS (rustls), `SELECT`, fetch new UIDs with `BODY.PEEK` (mail stays unread), then `IDLE` and repeat. Reconnects with backoff.

## WhatsApp (not built)

WhatsApp has no API for personal accounts. The options:

1. **whatsmeow bridge as a sidecar** (recommended if we do it). [whatsmeow](https://github.com/tulir/whatsmeow) is a Go library that speaks the WhatsApp Web multi-device protocol; it pairs like WhatsApp Web (scan a QR code once) and keeps working while the phone is off. A small Go sidecar would log in, write incoming messages as JSONL to stdout (or straight into `<data>/inbox.jsonl`) and accept sends on stdin. The Rust side only spawns it and reads lines, so the Go code stays outside this workspace. mautrix-whatsapp is the same library wrapped as a Matrix bridge, heavier than we need.
2. **WhatsApp Business Cloud API**: official and safe, but needs a business number and Meta approval, and cannot read your personal chats. Wrong fit.
3. **Driving WhatsApp Desktop/Web via GUI or browser automation**: fragile and slow.

**Ban risk**: any unofficial client breaks WhatsApp's terms. Reading only is low risk in practice; sending, especially automated, bulk or to people who never wrote to you, is what gets numbers banned, and bans can be permanent. Mitigations: read-only at first, send only replies in existing chats at human pace, and try it on a **burner number** (a cheap second SIM or eSIM) before ever linking the real one. Keep the session keys in `<data>/secrets/whatsapp/`, never in git.
