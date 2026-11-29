# Life data: one store, past and senses

How every byte of the owner's life gets onto the host, and stays current. Public doc: no personal details here (the owner's own checklist is local only).

## 1. The model

Bytes about a life sit on other people's machines (Apple, Google, Meta…) or on the owner's devices. The entity wants them all on one disk. Only two things can happen to a source:

| | What it is | Physical picture |
|---|---|---|
| **Import** (the past) | a one-time export: a zip, an mbox, a folder | a package delivered once |
| **Sense** (the present) | a live feed: a device pushing new files, IMAP, a local DB watched, a scheduled export | a pipe that stays open |

Every source starts as an import (catch up on the past) and, where possible, becomes a sense (never fall behind again). Overlap between the two does not matter, because **identity is the content hash**: the same photo arriving from an iCloud export, a Google Takeout and the phone itself is one thing with three `where` entries.

"Replacing" a service means moving the **first landing place** of new bytes from the vendor's machine to the host. The phone camera writes to backdesk first, a note is spoken to the entity first, mail is pulled by IMAP the moment it arrives. After that the vendor holds only a copy, and dropping it loses nothing.

Rules (from `decisions.md`):

1. **Stored once.** One disk is one store. No `life/` wrapper. The SQLite index is the map, the files are the territory; delete the index and a rescan rebuilds it.
2. **Kept as received.** An export is never edited, renamed or "cleaned". The received bytes are the evidence; every interpretation lives in the index.
3. **Dedupe by hash** (BLAKE3). Duplicates are extra `where` entries, not extra things.
4. **Nothing is deleted** until a second copy exists on another disk.
5. **Secrets never enter the index.** Password-manager exports, tokens and recovery codes are stored encrypted (age) and indexed only as "a secret file arrived", never by content.

## 2. Where received bytes land

The only facts known with no interpretation at the moment bytes arrive are **where they came from** and **when they arrived**. The layout uses exactly those two:

```
<disk>/
  in/<origin>/<arrival date> <what>/…    one-time imports, exactly as received
  in/<origin>/live/…                     a sense's continuous drop (append-only)
  (existing folders stay where they are: Media/, Documents/, Downloads/…, indexed in place)
```

- `origin` is the machine the bytes came from: a device (`iphone`, `mac`, `android-1`) or an account on someone else's machine (`icloud`, `google-<account>`, `instagram`, `chatgpt`…). It is physical: you can point at it.
- Examples: `in/icloud/2026-12-02 privacy export/iCloud Photos Part 1 of 9.zip`, `in/google-main/2026-12-01 takeout/takeout-…-001.zip`, `in/iphone/live/2026/12/IMG_0001.HEIC`, `in/imap-icloud/live/Maildir/…`.
- **Archives stay zipped.** The index reads a zip's central directory and records each member as a thing whose `where` is `…/x.zip#path/inside`. The FUSE lens serves members as normal files. One copy, nothing extracted twice. Ask exporters for `.zip`, not `.tgz` (tar has no index, so members can't be read in place).
- Existing folders are not moved. The index already maps them; moving bytes would only risk them. Lenses (`by/time`, `by/person`, `by/ask/…`) are generated on open and replace any need to reorganize.
- Things the owner makes inside the entity (spoken notes, agent transcripts) live in the entity's own data dir; they are already born on the host.

## 3. From bytes to things

```
bytes land in in/<origin>/…  →  store watcher  →  index rows (Thing)  →  file.new events  →  kernel  →  mind / sleep
```

1. **Land.** An importer or a sense only writes bytes into `in/<origin>/`. It does not parse anything.
2. **Index.** The store watcher (`entity-store watch`) sees the new file, hashes it, and writes one Thing row per thing. Containers are opened: a zip gives one row per member, an mbox one row per message (`where = file#offset`), a chat export one row per message.
3. **Normalize.** A per-source reader fills the Thing fields from what the source already says. It never invents categories.

| Thing field | Filled from |
|---|---|
| `made` / received | camera roll, sent mail, own posts, own notes, own chat turns = made; inbox, received messages, downloads = received |
| `arrived` | when it entered the owner's life: capture time, message received time, download time. For a backfill this is the *original* time, not the import day |
| `time` | the thing's own time if different (EXIF, publish date) |
| `source` | the origin above |
| `people` | sender/recipients, chat members, tagged faces, contact cards |
| `place` | GPS from EXIF or sidecar JSON, check-ins, ride start/end |
| `links` | reply-to, attachment-of, same-event |

4. **Announce.** Each new row emits `file.new {hash, where, kind, size}` (already built). A backfill sets `import: <batch id>` on its events; the kernel folds a batch into one `import.done {source, count, span}` for the mind, so 30,000 old photos are one event, not 30,000 wake-ups. The nightly sleep agent digests the batch at its own pace.
5. **Same hash** → no new thing, just another `where`. Re-importing a whole export is therefore always safe.

## 4. Which sense for which source

Prefer the copy of the bytes nearest to where they were made:

1. **the device that made them** (phone camera roll, the Mac's local databases)
2. **an open protocol** (IMAP, CalDAV/CardDAV)
3. **an official API**
4. **a scheduled export** (Google Takeout every two months)
5. **a manual export** (request, wait for an email, download)

The full per-service table is in §6.

## 5. Build order

Highest value per hour of work first. "Value" means how much of the owner's mind and life it carries.

| # | Importer | Why first | Sense after |
|---|---|---|---|
| 1 | **Photos + video** (iCloud export zips + CSV details, Takeout Photos JSON sidecars, files in place) | biggest, the life's visual record; fixes misdated files from sidecar times | phone → host upload (PhotoSync / entity app), or icloudpd on a timer |
| 2 | **Notes** (iCloud Notes export, Keep, Obsidian/Notion) | the owner's own thinking, small, text | Mac exporter nightly → host; later notes are spoken to the entity |
| 3 | **Mail** (`.eml`, Takeout mbox) | people + receipts + accounts; one row per message | IMAP pull (mbsync) |
| 4 | **Chats** (AI chats: ChatGPT/Claude/Gemini exports, Claude Code/Codex/Cursor logs; messengers: iMessage, WhatsApp, Telegram, Discord) | conversations are where intent is said out loud; AI chats are tiny and high signal | local logs synced from devices; messenger senses |
| 5 | **Rest of Takeout** (YouTube history + uploads, Chrome, Maps timeline, Search, Calendar, Contacts, Drive) | attention and movement over years | scheduled Takeout; on-device timeline export |
| 6 | **Social** (Instagram, Facebook, X, Reddit, LinkedIn, TikTok, Snapchat) | what the owner published and saw | periodic export; most have no personal API |
| 7 | Money, health, trips, listening (bank CSV, Health XML, Uber, Spotify) | structured, cheap to parse | monthly CSV; device exports |

Each importer is a small reader with a fixture test made of **fake** data. Since 2026-11-29 they live in `crates/connectors` (§7); status per row: 1 Photos — Takeout sidecars + iCloud "Photo Details" CSV parsed, originals still indexed by the store as they are; 2 Notes — iCloud Notes export + Keep done, live Mac Notes not yet; 3 Mail — Takeout mbox done (headers + first 2,000 chars), IMAP not yet; 4 Chats — ChatGPT, Claude.ai, Gemini (Takeout), Claude Code, Codex, Gemini CLI, Cursor, WhatsApp exports, Google Chat done; iMessage/Telegram exports not yet; 5 Rest of Takeout — done (YouTube, Chrome, My Activity, Calendar, Contacts, Maps saved, Timeline); 6 Social — not yet; 7 Health XML done, the rest not yet.

## 6. Where life data lives online, and how to get it out

Wait times are what the services state or users report (Nov 2026); they change. "Feed" = how the entity keeps it current.

### Apple
| Data | Export | Wait / format | Feed |
|---|---|---|---|
| iCloud Photos, Drive, Notes, Mail, Contacts, Calendars, Reminders, Bookmarks, App Store activity | privacy.apple.com → *Get a copy of your data* (pick categories; downloads in parts of up to 25 GB) | up to ~7 days; zips, CSV, `.eml`, `.vcf`, `.ics`. Check every "Part N of M" arrived | Photos: phone → host upload, or `icloudpd` on a timer (owner logs in once). Mail: IMAP. Contacts/Calendar: CardDAV/CalDAV |
| Messages (iMessage/SMS) | not in privacy export (end-to-end encrypted). Mac `~/Library/Messages/chat.db` (needs Full Disk Access), or an encrypted iPhone backup | immediate; SQLite | watch `chat.db` on the Mac |
| Health | iPhone Health → profile → *Export All Health Data* | minutes; zip of XML + GPX | periodic re-export; or an encrypted iPhone backup |
| Everything on the phone (call log, Messages, WhatsApp, Health, app data) | encrypted local backup: Finder, or `idevicebackup2` (libimobiledevice) straight to the host | 1–2 h; Apple backup format | scheduled backup over USB/Wi-Fi to the host |
| Voice Memos | Mac group container `group.com.apple.VoiceMemos.shared/Recordings` | immediate; `.m4a` | folder sync Mac → host |

### Google
| Data | Export | Wait / format | Feed |
|---|---|---|---|
| All products: Gmail (mbox), Drive, Photos, YouTube (uploads, history, comments, playlists), Chrome, Calendar (ics), Contacts (vcf), Keep, Chat, Fit/Fitbit, Maps (saved places), My Activity (Search, YouTube, **Gemini Apps**), Play, Tasks, Voice | takeout.google.com, one per account. Choose `.zip`, 50 GB parts | hours to days | **Scheduled export: every 2 months for 1 year** (renew yearly; not available under Advanced Protection). Photos-only exports can now be incremental. Gmail: IMAP. Calendar/Contacts: CalDAV/CardDAV |
| Gemini chats | Takeout → My Activity → *Gemini Apps* (JSON). The separate "Gemini" item holds only Gems | as above | scheduled Takeout |
| Location timeline | now stored on the phone, not in Takeout: Google Maps → Settings → Location → Timeline → *Export* | immediate; JSON | periodic export, or the entity's own phone node logging location |

### Meta and messengers
| Data | Export | Wait / format | Feed |
|---|---|---|---|
| Instagram, Facebook (posts, messages, comments, likes, search) | Accounts Center → *Your information and permissions* → *Download your information*. Pick **JSON**, all time, include messages | hours to ~30 days; link valid ~4 days | periodic export; no personal API |
| WhatsApp | per chat: *Export chat* (txt ± media). Mac app DB in its group container (`ChatStorage.sqlite`). Account report has no messages | immediate | linked-device bridge (whatsmeow) as the messages sense |
| Telegram | Telegram Desktop → Settings → Advanced → *Export Telegram data* (JSON, all chats + media) | immediate | user API (TDLib/Telethon) or a bot for new chats |
| Discord | Settings → Data & Privacy → *Request all of my data* (only your own messages) | up to 30 days; JSON/CSV | none for DMs without breaking ToS; re-request |
| Snapchat | accounts.snapchat.com → *My Data* (Memories as download links) | ~1 day; JSON/HTML | periodic export |

### Other social and content
| Service | Export | Wait / format | Feed |
|---|---|---|---|
| X / Twitter | Settings → Your account → *Download an archive of your data* (incl. bookmarks, likes, DMs) | ~1 day+; JS/JSON | periodic archive; the entity's own browser saves what you read |
| LinkedIn | Settings → Data privacy → *Get a copy of your data* (fast set ~10 min, full ~1 day) | CSV | periodic |
| Reddit | reddit.com/settings/data-request | up to 30 days; CSV | Reddit API for own saved/upvoted |
| TikTok | Settings → Account → *Download your data* (JSON) | days | periodic |
| Pinterest | Settings → Privacy and data → *Request your data* | days | periodic |
| YouTube | via Google Takeout | — | scheduled Takeout; entity browser history |
| Spotify | Account → Privacy → *Download your data*; tick **Extended streaming history** (lifetime) | account data ~5 days, extended up to 30 days; JSON | Web API recently-played (last 50) polled |
| Netflix | Account → *Download your personal information*; viewing activity CSV is instant | up to 30 days | periodic CSV |
| Steam | help.steampowered.com → account data | immediate | Web API |

### Commerce, money, movement, fitness
| Service | Export | Wait / format | Feed |
|---|---|---|---|
| Amazon | Privacy Central → *Request your data* (orders, Kindle, Alexa voice) | days to 30 days; CSV | order emails arrive by IMAP already |
| Uber / Uber Eats | myprivacy.uber.com → *Download your data* | ~1 day; CSV | trip receipts by mail |
| Banks and cards | online banking → transactions → CSV/OFX per account; monthly PDF statements | immediate | monthly download; receipts by mail. Aggregator APIs put a third party in the loop |
| Strava / fitness | Strava Settings → My Account → *Download request*; Garmin/Fitbit data export | hours; GPX/FIT + CSV | Strava API; device files |

### Work, code, AI
| Service | Export | Wait / format | Feed |
|---|---|---|---|
| ChatGPT | Settings → Data controls → *Export data* | up to 7 days, link valid 24 h; zip (JSON + HTML) | re-export; or use chats through the entity instead |
| Claude.ai | Settings → Privacy → *Export data* (web/desktop only) | link valid 24 h; zip (JSON) | re-export |
| Claude Code / Codex / Cursor / Gemini CLI | local: `~/.claude/projects/*.jsonl`, `~/.codex/sessions/`, Cursor `state.vscdb` (SQLite), `~/.gemini/` | immediate | folder sync device → host (append-only files) |
| GitHub | Settings → Account → *Export account data*; repos via `git clone --mirror` | ~1 day | `git fetch` on a timer |
| Notion | Settings → *Export all workspace content* (Markdown & CSV) | minutes; zip | Notion API |
| Obsidian | already local Markdown | — | folder sync |
| Microsoft (Outlook, OneDrive, Teams, Xbox) | account.microsoft.com/privacy → *Download your data*; OneDrive via sync client | days | Outlook IMAP; OneDrive sync |
| Browser history and bookmarks | Chrome: `…/Google/Chrome/Default/History` (SQLite), `Bookmarks` (JSON). Safari: `~/Library/Safari/History.db`, `Bookmarks.plist` (Full Disk Access) | immediate | copy the DBs on a timer (Chrome locks History while open: copy, then read the copy) |
| Password manager (Apple Passwords, 1Password, Bitwarden…) | app → *Export* (CSV) | immediate | **handle with care**: store only an encrypted export (age) on the host and the backup disk; never index content, never put it in a transcript |

Also easy to forget: phone carrier (call/SMS logs, bills), school and work accounts (Classroom, Slack), old phones and old laptops, external drives, game saves, and messages in apps that have no export (screenshots are the last resort).

## 7. Connectors: the repository of self (built v1, 2026-11-29)

`crates/connectors` (binary `entity-connect`; `entity connect …` and `entity import …` pass through). Research and the comparison with Lifestream and ~55 peers: [research/connectors.md](research/connectors.md).

Two layers, so "kept as received" (rule 2) still holds:

| Layer | Where | What | Rebuildable? |
|---|---|---|---|
| **Received bytes** | where they already are (an export already on the disk is read in place: no replica), or `in/<origin>/<date> <what>/` with `entity import --land`, or `in/<origin>/live/<feed>/` for append-only logs a connector mirrors (agent sessions) | exactly as received; zips never extracted | no: this is the evidence |
| **Records** (the repository of self) | `<data>/self/<origin>/<stream>/…` (`ENTITY_SELF`) | plain files an agent can grep: **docs** (one Markdown file per conversation / note / chat-month: a one-line JSON front matter, then the text) at `<stream>/<YYYY>/<date> <title> ~<id>.md`, and **streams** (one JSON line per visit / watch / search / mail / event / contact / place / photo) at `<stream>/<YYYY-MM>.jsonl` | yes: delete it and re-run |

A record is `{id, kind, time, updated, title, text, people, url, source, extra}`; `id` is stable from the source, `source` points at the received bytes (`path`, `zip#member`, `mbox#offset`).

**One pass** of a connector: discover inputs → skip those whose size+mtime did not move (checkpoint `<data>/connectors/<name>/state.json`; Chrome also keeps a cursor on visit time) → parse → write records (a file is rewritten only when its bytes change; a retitled doc moves, never duplicates; month files merge by id) → sync the disk once → save the checkpoint → `health.json` → events. Re-running anything is always safe.

**Health** per connector: `ok`, `failing` (transient, retried with jittered exponential backoff), `broken` (5 failures in a row), `auth_needed` (a wrapped tool asked for a login), `rate_limited`, `schema_drift`. One unreadable or changed-format file is counted (`(format changed) …`, `(unreadable) …`) and retried next pass; it does not fail the pass. Events into `<data>/inbox.jsonl`: `import.done {source, connector, count, changed, span, ms, streams}` when something new landed, `connector.health {connector, state, was, error}` on a state change (it wakes the mind only for `auth_needed`, `broken`, `schema_drift`).

| Kind | Reads | Streams written |
|---|---|---|
| `takeout` | one Google account's Takeout, folder or zips (split parts too) | mail, calendar, contacts, chrome-visits/-bookmarks/-reading-list, keep, activity-<product> (My Activity, HTML or JSON), gemini (Gemini Apps, one doc per day), youtube-watch/-search/-<csv>, saved-<list>, places-saved, places (Timeline: semantic history and on-device export), photos (sidecars), google-chat, gemini-workspace |
| `apple` | privacy.apple.com export, iCloud Notes/Contacts exports, Health `export.xml` | notes, contacts (nested zips too), calendar, photos (Photo Details CSV), health |
| `chatgpt`, `claude-ai` | export zip or `conversations.json` | chatgpt / claude-ai (ChatGPT: only the branch last shown) |
| `claude-code`, `codex`, `gemini-cli`, `cursor` | live session logs (`.jsonl`, `.jsonl.zst`, Cursor `state.vscdb` from a copy); `mirror` copies append-only logs byte-exact into `in/<origin>/live/<agent>/` | one doc per session file (text turns + one line per tool call; tool output left in the raw log) |
| `chrome` | live profiles: `History` (from a copy) and `Bookmarks` | chrome-visits, chrome-bookmarks |
| `whatsapp` | "Export chat" `.txt`/`.zip`, iOS and Android formats | whatsapp (one doc per chat per month) |
| `exec` | any tool as a subprocess writing into `in/<origin>/live/<name>/` (icloudpd, mbsync, imessage-exporter…), timeout, clean env, stderr → health | `<name>-files` |

Live kinds run every 60 s with `entity connect --all --watch` (exports every 6 h); `<data>/connectors.json` lists instances (`entity connect add <name> <kind> [path…]`), else this machine's default agent-log and Chrome paths are used.
