# senses

Senses bring the world in as `message.in` events. `entity run` starts every sense whose secrets exist,
each as its own child process, and restarts it if it exits (`--no-senses` turns that off). By hand:

```
entity-senses [--data <dir>] [telegram|imessage|mail ...]
entity-senses [--data <dir>] setup telegram [--token <t>] [--user <id>]     # = entity setup telegram
```

Each event is appended to `<data>/inbox.jsonl`; a running `entity run` takes it and the mind wakes.
A sense without its secret prints `not configured` and the others keep going.

## Switch on Telegram in 3 steps

1. **BotFather.** In Telegram, open **@BotFather**, send `/newbot`, pick a name and a username ending in `bot`. It replies with a token like `123456:ABC-…`.
2. **Token.** Run `cargo run -p entity-mind --bin entity -- setup telegram` and paste the token. It checks it (`getMe`) and shows the bot's @name.
3. **Message the bot.** When it says "send any message to @yourbot", do that from your own account and answer `y`. Your numeric id is saved as the only one allowed. Done: start `entity run`.

Now a message to the bot from you appears on screen as you (a person) with what you asked for, a draft reply and Accept / Reply / Ignore.
Nothing goes back until you choose. Anyone else who writes to the bot is ignored and logged. To let someone else in, add their numeric id
as a new line in `<data>/secrets/telegram_allow` (or `entity setup telegram --token <t> --user <id>`).

## Senses

| Sense | Turn it on | Event body |
|---|---|---|
| telegram | `entity setup telegram`, which writes `<data>/secrets/telegram` (bot token) and `<data>/secrets/telegram_allow` (numeric user ids, one per line). **The allow list is required**: without it the sense refuses to run, because anyone who finds the bot would reach a system that runs shell commands. Optional `secrets/telegram_api`: another Bot API base URL (a local Bot API server, or a mock in tests). | `{kind:"telegram", from:{id,name,username}, chat:{id,type,title}, text, media:[{kind,hash,size,name,mime}], message_id, date}` |
| imessage | macOS only, opt-in: write `on` to `<data>/secrets/imessage`, and grant **Full Disk Access** to the app that runs `entity` (System Settings > Privacy & Security > Full Disk Access). | `{kind:"imessage", from:{id}, chat:{id,title}, service, text, media:[…], guid, rowid, date}` |
| mail | `<data>/secrets/mail`: `{"host":"imap.example.com","user":"me@example.com","pass":"<app password>"}` (optional `port` 993, `folder` INBOX). | `{kind:"mail", from:{name,address}, to, chat:{id:folder}, subject, text, date, message_id, attachments, uid, size}` |
| whatsapp | The Go sidecar in [`senses/whatsapp/`](../../senses/whatsapp/README.md): build it, `entity setup whatsapp`, scan the QR code. **Burner number first.** | `{kind:"whatsapp", from:{id,name,jid}, chat:{id,type}, text, media:[{kind,mime}], message_id, date}` |

Media are saved to `<data>/inbox/<blake3-hex>.<ext>` and referenced by hash (`b3:…`).
Cursors (Telegram offset, last iMessage row, last IMAP uid) live in `<data>/senses/`, so a restart neither loses nor repeats messages.
On first start iMessage and mail begin at the newest message; history is not replayed.

## How each works

- **telegram**: Bot API long polling (`getUpdates`, 50 s). Only `message` updates.
- **imessage**: never opens `~/Library/Messages/chat.db`. When its mtime (or its `-wal`'s) changes, it copies `chat.db`, `chat.db-wal` and `chat.db-shm` to a temp dir and reads the copy. Incoming rows only (`is_from_me = 0`), so messages entity sends are not sensed back. Text comes from `text`, or is decoded from `attributedBody` when `text` is NULL (newer macOS). If access is denied it says "needs Full Disk Access" once and keeps checking.
- **mail**: IMAP over TLS (rustls), `SELECT`, fetch new UIDs with `BODY.PEEK` (mail stays unread), then `IDLE` and repeat. Reconnects with backoff.
- **whatsapp**: whatsmeow (WhatsApp Web multi-device). Speaks JSONL with `entity run` (stdout events, stdin sends). See its README for the human-pace and reply-only rules.

When started by `entity run` (`ENTITY_SUPERVISED=1`), a sense exits as soon as `entity run` is gone (its stdin closes), so no orphan keeps polling.

## Replies

Replies are not a sense's job: the mind writes `{"hand":{"hand":"message.out",…}}`, which runs `entity-hands` (see `crates/hands`).
It only runs while the mind is handling your own choice (`you.chose` / `you.said`); otherwise it is held and logged.

## WhatsApp: why a sidecar

WhatsApp has no API for personal accounts. whatsmeow (Go) speaks the WhatsApp Web protocol, pairs by QR code once and keeps working while
the phone is off; mautrix-whatsapp is the same library wrapped as a Matrix bridge, heavier than needed. The Business Cloud API is official
but needs a business number and cannot read personal chats; GUI automation is fragile. **Ban risk**: any unofficial client breaks
WhatsApp's terms. Reading is low risk in practice; automated, bulk or cold sending gets numbers banned, sometimes permanently.
So the sidecar replies only into chats that wrote first, at human pace, and should run on a **burner number** first.
