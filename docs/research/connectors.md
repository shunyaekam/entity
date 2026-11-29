# Connectors: the best way to pull a whole life into plain files

Researched 2026-11-29. Builds on [../data.md](../data.md) (where bytes land, §4 order of preference, §6 per-service export routes). This doc answers one question: **what should connector #5 be, what should it wrap, and what should it build in Rust?**

Marks: **[p]** checked in a primary source (repo, API, vendor doc, source code). **[s]** secondary: news, forum, search summary. **[?]** unverified or from memory. GitHub stars, licences and last push dates were read from the GitHub API on 2026-11-29.

Evidence gap, stated up front: Reddit blocks our fetcher, and X search is a paid endpoint. The paid balance was $0.0002, so no paid call ran. **Paid spend: $0.00.** Practitioner evidence below comes from Hacker News (free API), GitHub issues and READMEs, vendor docs and news. r/selfhosted, r/datahoarder, r/quantifiedself and X are **not** covered [?].

---

## 1. Answer in one picture

```
 nearest to the bytes ───────────────────────────────────────────────► furthest
 ┌────────────┬─────────────────┬───────────────┬──────────────┬─────────────┐
 │ device     │ open protocol   │ official API  │ scheduled    │ manual      │
 │ local file │ IMAP CalDAV     │ (own client,  │ export       │ export      │
 │ or DB      │ rsync           │ own token)    │ (Takeout)    │ (email link)│
 ├────────────┼─────────────────┼───────────────┼──────────────┼─────────────┤
 │ seconds    │ minutes         │ minutes-hours │ weeks        │ days        │
 │ no ToS     │ no ToS          │ cost / quota  │ format churn │ format churn│
 └────────────┴─────────────────┴───────────────┴──────────────┴─────────────┘
   chat.db  Notes  Chrome   mbsync  DAV     Spotify  X owned     Photos-only   ChatGPT  Meta
   WhatsApp-desktop  agent  rclone  ICS     reads                incremental   Health   Apple
   logs                                                                                  
         ▲ build in Rust          ▲ wrap mature CLI        ▲ build, small      ▲ build parsers, keep zips
```

**Top pick: a thin Rust connector core that only lands bytes and keeps a checkpoint, plus a small device relay for the Mac, with mature CLIs wrapped as subprocesses where the protocol is hard (mbsync, icloudpd, rclone, imessage-exporter, tdl, WhatsApp-Chat-Exporter) and our own code where the format is simple or the tool is dead (agent logs, Chrome, Spotify, X, export parsers).**

Three facts shape everything:

1. **The server is Linux; Apple's data is not.** iMessage, Notes, Health, Contacts and WhatsApp-desktop live only on Apple devices. A Linux box cannot pull them. A small relay on the Mac (and later the phone) must push files up. Lifestream is Mac-only for this reason; entity needs the relay plus the server.
2. **Silence looks like a quiet life.** A broken connector produces no error in the data, only a gap. Health and lag must be first-class.
3. **Some sources expire if you do not collect continuously**: Claude Code deletes sessions after 30 days by default [p, Lifestream docs], Google Maps Timeline is on-device and auto-deleting [s], Spotify "recently played" returns 50 items [s].

---

## 2. Lifestream, read from source

Repo [shlokkhemani/lifestream](https://github.com/shlokkhemani/lifestream), site trylifestream.com. Apache-2.0. Created 2026-11-24, last push 2026-11-29, 63★, 30 commits, 1 contributor, 2 open issues [p, gh API]. It is **5 days old**; treat every quality number as "new", not "proven".

### What it is

A Mac app plus iPhone app plus Chrome extension that gather "40+ sources" into one encrypted folder, derive a day file per day, and expose it to agents over MCP. Code: TypeScript in `packages/` (core, connect, families, model, privacy, home, runner), Swift for the apps, HomeLink, PhotoLibrary, DeviceFiles and the face engine [p, architecture.md].

### Connectors (from `docs/user/connectors/README.md`)

| Group | Connectors | How it reaches the home |
|---|---|---|
| Messages | iMessage, WhatsApp (Mac desktop DB), Calls | Mac: reads the app's SQLite with Full Disk Access, every 5 min |
| Mail | Gmail | IMAP with a Google **app password**, every 5 min, All Mail only, 500 mails per batch per minute, 2 GB/day cap |
| Calendar | Google Calendar (OAuth, own client), Apple Calendar, Reminders | online / Mac DB |
| Health, places | Apple Health, WHOOP, Location, Motion, Google Maps Timeline | iPhone app pushes; WHOOP via Chrome extension; Timeline via file export |
| Photos | Apple Photos (Mac + iPhone), Google Photos | PhotoKit; Takeout zip |
| Screen | Screen, input, audio, Screen Time, Mac events | Mac recorders |
| Browsing | Chrome, Safari, Google activity | Mac DB; Takeout |
| AI chats | ChatGPT, Claude.ai, Claude Code, Codex | ChatGPT and Claude: Chrome extension in the signed-in browser every 30 min, or export zip; Claude Code and Codex: local session files every 5 min |
| Notes, code, other | Apple Notes, Granola, GitHub, Spotify, Contacts | Mac DB; API with fine-grained token; Spotify **export only**; contacts via iPhone or Takeout |
| Imports | Takeout, Spotify, ChatGPT, Claude, Maps Timeline, iPhone backup | drop the zip; iPhone backup read with the owner's backup password |

### The six connector kinds

`api` (key or token), `oauth` (owner's own OAuth client), `browser` (signed-in Chrome, no key), `mac-app` (an app's SQLite), `folder`, `export` (owner hands over a download) [p, `packages/connect/SKILL.md`]. Every kind has a template. A person's coding agent can write a new connector: `lifestream connectors new / test / preview / install / show / reread / remove`.

### Data model

- A device or acquirer **seals what it fetched as an immutable delivery** in `inbox/`. Readers parse deliveries into rows. Files in a delivery never change, so a later release can re-read them [p].
- One SQLite file `home.db` holds all records. Blobs are named by **SHA-256**. A version id is the SHA-256 of **canonical JSON (RFC 8785)** [p].
- Day files `days/<date>.day.txt` are derived, rebuildable output [p].

### Sync strategy

- **Polling, not watchers**: every 5 min for local DBs and mail, 30 min for the browser extension, "Check every" is a per-connector setting [p].
- **Server-side checkpoint**: the Mac asks the door `POST /v1/exchange` how far the home has taken each source, then sends only newer data via `PUT /v1/acquisitions/<source>/<fetched-at>`. The device stays stateless [p].
- **Two cursors**: new data first, history backwards "newest first" in small budgeted batches (ChatGPT: 10 conversations per 2 min, "about one conversation every 5 seconds, because ChatGPT limits requests that come faster"). "Starts from" and "Catch up every" are per-connector [p].
- **Rules**: "A connector copies what the source states, every field, and a record missing from a delivery is never treated as deleted." "The newest statement wins, and nothing is lost." "Derived work is keyed on what it read." [p, architecture.md]

### Dedupe

Content identity. The same WhatsApp message stated by the Mac and by the phone is one version. A nightly snapshot that restates 122,000 rows "costs a re-read and writes nothing" [p].

### Quality signals

- 1,987 files under test paths or fixtures; `connectors test` runs the connector offline in a child that refuses connections, with a time limit, lands each fixture whole **and with each file spoiled**, and prints "run / not run" per case ("a case not run is never proven") [p].
- A layer checker (`tools/check-layers.ts`) enforces imports downward only [p].
- Honest limits: Apple silicon + macOS 14.2+ only, "runs only while your Mac is awake", no Linux or Android, iPhone app in TestFlight beta, 5 days of history [p, README].
- Two issues open. One is a model-picker bug. Nothing yet about source breakage because nothing has had time to break [p].

### Take from it

| Take | Why |
|---|---|
| Immutable deliveries, parsed later, replayable | Same as our `in/` rule. Parsers can improve without re-fetching. |
| "Missing from a delivery is not deleted" | Prevents the worst class of sync bug. |
| Server-side high-water marks, stateless device | Reinstall-safe. |
| Two cursors: head and backfill, with budgets | Mailbox of 20 years does not block today's mail. |
| Per-connector offline `test` with spoiled fixtures | Cheap, catches format drift. |
| Six kinds as the taxonomy | Matches our own §4 ladder. |
| Agent-written connectors with a strict template | Fits "own code" and the coding-agent-first owner. |
| Read Apple's own stores (SQLite, Biome streams) rather than wait for exports | Seconds-fresh and no ToS. |

### Do not take

| Skip | Why |
|---|---|
| Swift/Mac-only host | We are Linux server plus thin relay. |
| SQLite `home.db` as the authority | Our authority is files plus a rebuildable index. |
| SHA-256 and RFC 8785 canonical JSON | We use BLAKE3 over received bytes; canonicalising is an interpretation, we keep bytes as received. |
| Chrome extension reading ChatGPT/Claude private web APIs as the main path | Works today, ToS-grey, breaks silently. Keep as opt-in only. |
| Model calls inside ingestion | Ours stays "land bytes, nothing else". |
| Gmail via app password as the only route | Fine for IMAP (we do the same via mbsync) but it is Google's legacy path [?]. |
| Unlimited third-party connector code with full home access | They warn it themselves. We use subprocess isolation. |

---

## 3. Sourced comparison: open-source and closed peers

Maintained: **live** = push in last 60 days; **slow** = 2-12 months; **dead** = over a year or archived. Stars and push date from `gh api repos/...` on 2026-11-29 [p]. Verdicts: **adopt** (use as is), **wrap** (subprocess), **inspire** (read, rewrite), **skip**.

### Personal-data aggregators and parsers

| Project | What it does | Sources | Method | Storage | Licence | Lang | ★ · last push | Maint. | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| [Lifestream](https://github.com/shlokkhemani/lifestream) | Mac app: gather life, search, MCP | 40+ (see §2) | local DB, export, IMAP, OAuth, extension | SQLite + blobs, encrypted | Apache-2.0 | TS + Swift | 63 · 2026-11-29 | live (5 days old) | inspire |
| [karlicoss/HPI](https://github.com/karlicoss/HPI) | Python modules that expose your data as typed streams | 100+ via exporters (reddit, github, twitter, takeout, ...) | **export then parse on demand**, cachew cache | the export files | MIT | Python | 1,654 · 2026-11-29 | live | inspire (design) |
| [promnesia](https://github.com/karlicoss/promnesia) | Browser extension + indexer: "where did I see this link" | browser history, notes, chats | local DB + extension | SQLite | MIT | Python | 1,918 · 2026-11-21 | live | inspire |
| [google_takeout_parser](https://github.com/purarue/google_takeout_parser) (formerly under another handle) | Parse Takeout HTML and JSON into typed events, merge several takeouts | Activity, YouTube, Chrome, Keep, Play, location | export-parse | in-memory, cache | MIT | Python | 142 · 2026-07-03 | slow | inspire (format knowledge) |
| Dogsheep: [twitter-to-sqlite](https://github.com/dogsheep/twitter-to-sqlite), [google-takeout-to-sqlite](https://github.com/dogsheep/google-takeout-to-sqlite), [healthkit-to-sqlite](https://github.com/dogsheep/healthkit-to-sqlite), [dogsheep-photos](https://github.com/dogsheep/dogsheep-photos), [pocket-to-sqlite](https://github.com/dogsheep/pocket-to-sqlite) | one tool per service into SQLite, browse with Datasette | X, Takeout (mbox, location), Health, Photos, Pocket | API + export-parse | SQLite | Apache-2.0 | Python | 417 · 2022-12-28; 123 · 2023-09-06; 252 · 2023-01-01; 188 · 2024-01-05; 105 · 2023-07-10 | **dead** | skip (idea: SQLite first, one tool per source) |
| [Datasette](https://github.com/simonw/datasette) | Explore any SQLite over HTTP | n/a | n/a | SQLite | Apache-2.0 | Python | 11,703 · 2026-11-29 | live | skip (not a connector) |
| [Timelinize](https://github.com/timelinize/timelinize) | Import many exports into one timeline with entities, maps | 29 datasource dirs: Google Photos/Location/Voice, Gmail, iMessage, WhatsApp, Telegram, Facebook, Instagram, X, Strava, GitHub, Apple contacts/photos, GPX, KML, vCard, Firefox, SMS backup | **export-parse**, folder drop | SQLite + files by date | **AGPL-3.0** | Go | 3,720 · 2026-05-22 | slow | inspire (cannot copy code: AGPL; README warns the schema still changes and "expect to delete and recreate your timelines") |
| [Perkeep](https://github.com/perkeep/perkeep) | Content-addressed personal store with importers | files, photos, some services | importers, FUSE | blobs + index | Apache-2.0 | Go | 7,284 · 2026-11-16 | slow | skip (same hash identity idea; adoption stalled) |
| [Memex](https://github.com/WorldBrain/Memex) (WorldBrain) | Browser extension: save, annotate, search pages | web pages | extension | IndexedDB | none stated [?] | TS | 4,726 · 2025-12-02 | slow | skip |
| [Screenpipe](https://github.com/screenpipe/screenpipe) | Record screen and mic, searchable context for agents | screen, audio | screen capture + OCR/STT | local SQLite + files | **Screenpipe Commercial License** (source-available, personal use only) | Rust | 22,601 · 2026-11-28 | live | skip as dependency (not OSS); inspire for a screen sense |
| [Khoj](https://github.com/khoj-ai/khoj) | Self-hosted AI answers over your notes and files | Obsidian, files, web | file index + RAG | Postgres | AGPL-3.0 | Python | 38,284 · 2026-08-02 | slow | skip (consumer of data, not connector) |
| Rewind / Limitless | Mac screen recorder + pendant, searchable memory | screen, audio | capture | cloud + local | closed | n/a | n/a | **dead**: Meta acquired Limitless; "Rewind Mac app shutting down" [s, HN 2025-12-05] | skip; lesson: a closed memory product can vanish with your history |
| [ArchiveBox](https://github.com/ArchiveBox/ArchiveBox) / [Karakeep](https://github.com/karakeep-app/karakeep) | Archive pages from bookmarks and history | URLs | crawl | files / SQLite | MIT / AGPL-3.0 | Python / TS | 29,123 · 2026-11-29; 30,937 · 2026-11-29 | live | skip for now; optional later for page text of bookmarks |

### Connector platforms (SaaS-shaped)

| Project | What it does | Method | Storage | Licence | Lang | ★ · last push | Verdict |
|---|---|---|---|---|---|---|---|
| [Airbyte](https://github.com/airbytehq/airbyte) | 600+ ELT connectors, warehouse destinations | API, container per connector, **state messages** | Postgres/warehouse | mixed (ELv2 core, MIT connectors) [?] | Python/Java | 22,460 · 2026-11-26 | skip (heavy; business SaaS, few personal sources); inspire for the state/checkpoint protocol |
| [Singer](https://github.com/singer-io/getting-started) / [Meltano](https://github.com/meltano/meltano) | Taps print `SCHEMA`/`RECORD`/`STATE` lines on stdout; Meltano runs them | API | any target | spec: none; Meltano MIT | Python | 1,352 · 2025-08-08; 2,688 · 2026-11-29 | inspire strongly: subprocess + JSON lines + opaque state is the right wrapper protocol for foreign tools |
| [Nango](https://github.com/NangoHQ/nango) | OAuth, token refresh, syncs for 1,600+ APIs | API | Postgres + Redis | Elastic-style [?] | TS | 13,346 · 2026-11-28 | skip (database servers, product-oriented); inspire for token refresh and sync checkpoints |
| [Composio](https://github.com/ComposioHQ/composio) | Agent tool-calling toolkits with managed auth | API (their cloud) | their cloud | MIT (SDK) | TS | 31,363 · 2026-11-29 | skip: calls, not sync; auth lives on their servers |
| [rclone](https://github.com/rclone/rclone) | Sync to and from ~70 cloud stores | API, own OAuth client | plain files | MIT | Go | 61,374 · 2026-11-27 | **adopt/wrap** for Drive and similar |
| [googleworkspace/cli](https://github.com/googleworkspace/cli) | "Community CLI for Google Workspace APIs" | Gmail, Calendar, Drive API | JSON out | Apache-2.0 | **Rust** | 32,571 · 2026-11-24 (136 open issues) | inspire / possible wrap; young and noisy [?] |
| [gogcli](https://github.com/openclaw/gogcli) | Google Workspace in the terminal | Gmail, Calendar, Drive, ... | JSON out | MIT | Go | 8,624 · 2026-11-29 | inspire |

### Messaging and Apple

| Project | What it does | Method | Licence | Lang | ★ · last push | Maint. | Verdict |
|---|---|---|---|---|---|---|---|
| [imessage-exporter](https://github.com/ReagentX/imessage-exporter) (ReagentX) | Export iMessage to txt/html with attachments; library crate `imessage-database` | local DB (`chat.db`), decodes `attributedBody` | GPL-3.0 (crate GPL-3.0-or-later [p, crates.io]) | Rust | 5,794 · 2026-11-15 | live, 4 open issues | **wrap** (subprocess keeps GPL out of our code) |
| [imsg](https://github.com/openclaw/imsg) | CLI: list, `history --json`, `watch --json`, send | local DB + Messages automation | MIT | Swift | 1,418 · 2026-11-23 | live | wrap as the live tail on the Mac, or inspire |
| [BlueBubbles server](https://github.com/BlueBubblesApp/bluebubbles-server) | Mac server that exposes iMessage to clients | Mac + Private API (SIP off for the full set) | Apache-2.0 | TS | 1,152 · 2026-11-15 | live | skip (needs an always-on Mac, SIP off for full features) |
| [mautrix/imessage](https://github.com/mautrix/imessage) | Matrix bridge | Mac, SIP off for full features | AGPL-3.0 | Go | 462 · 2026-05-14 | slow, 61 issues | skip |
| [mautrix/whatsapp](https://github.com/mautrix/whatsapp) / [whatsmeow](https://github.com/tulir/whatsmeow) | Matrix bridge / Go library for the WhatsApp multi-device protocol | **unofficial protocol** | AGPL-3.0 / MPL-2.0 | Go | 1,943 · 2026-11-29; 7,968 · 2026-11-27 | live | wrap whatsmeow as an **opt-in sidecar** only; ban risk |
| [mautrix/telegram](https://github.com/mautrix/telegram) | Matrix bridge | MTProto user client | AGPL-3.0 | Go | 1,772 · 2026-11-29 | live | skip (needs Matrix) |
| [WhatsApp-Chat-Exporter](https://github.com/KnugiHK/WhatsApp-Chat-Exporter) (KnugiHK) | Parse WhatsApp DBs from Android (incl. crypt12/14/15) and iOS backups to HTML/JSON | local DB, backup | MIT | Python | 1,329 · 2026-11-23 | live, 81 open issues | **wrap** for backfill |
| [tdl](https://github.com/iyear/tdl) | Telegram toolkit: download media, export chats | MTProto user client | AGPL-3.0 | Go | 8,328 · 2026-11-27 | live | **wrap** (subprocess) |
| [telegram-export](https://github.com/tnjd/telegram-export) / [grammers](https://github.com/Lonami/grammers) | Older exporter / Rust MTProto client | MTProto | MPL-2.0 / Apache-2.0 | Python / Rust | 485 · 2019-10-27 (archived); 813 · 2026-02-10 (archived) | **dead** | skip |
| [apple_cloud_notes_parser](https://github.com/threeplanetssoftware/apple_cloud_notes_parser) | Parse `NoteStore.sqlite` (gzip + protobuf) incl. tables, attachments, deleted notes | local DB or backup | MIT | Ruby | 546 · 2026-07-25 | slow | inspire; port the parser to Rust |
| [osxphotos](https://github.com/RhetTbull/osxphotos) | Read and export Apple Photos library DB with metadata, edits, albums | Mac local DB | MIT | Python | 4,037 · 2026-11-29 | live | wrap on the Mac if we need the full Photos graph |
| [icloudpd](https://github.com/icloud-photos-downloader/icloud_photos_downloader) | Download iCloud Photos from a server | unofficial iCloud web API, 2FA session | MIT | Python | 12,532 · 2026-11-28 | live but fragile: 85 open issues, maintainer wanted (#1305) | **wrap**, with a health state for re-auth |
| mbsync ([isync](https://isync.sourceforge.io/)) | Maildir sync over IMAP, UID-based | IMAP | GPL-2.0+ [?] | C | repo on SourceForge, no GitHub stats [?] | stable [?] | **wrap** |
| [offlineimap3](https://github.com/OfflineIMAP/offlineimap3) | Same job in Python | IMAP | license not detected | Python | 639 · 2026-06-15 | slow | skip |
| [himalaya](https://github.com/pimalaya/himalaya) | Email CLI | IMAP/SMTP | Apache-2.0 | Rust | 7,744 · 2026-11-28 | live | inspire (Rust IMAP stack) |
| [vdirsyncer](https://github.com/pimutils/vdirsyncer) | CalDAV/CardDAV to plain `.ics`/`.vcf` folders | DAV | BSD-3 [?] (not detected) | Python | 1,921 · 2026-11-08 | live | wrap |
| [immich-go](https://github.com/simulot/immich-go) | Import Google Takeout photos, merges JSON sidecars | export-parse | AGPL-3.0 | Go | 7,249 · 2026-11-14 | live | inspire (sidecar matching) |

### AI chats, agent logs, browser, other

| Project | What it does | Method | Licence | Lang | ★ · last push | Verdict |
|---|---|---|---|---|---|---|
| [ccusage](https://github.com/ccusage/ccusage) | Usage and cost from Claude Code / Codex logs | local JSONL | MIT | TS + Rust dir | 19,659 · 2026-11-29 | inspire (log paths and formats) |
| [claude-code-log](https://github.com/daaain/claude-code-log) | JSONL transcripts to HTML | local files | MIT | Python | 1,274 · 2026-11-24 | inspire |
| [SpecStory](https://github.com/specstoryai/getspecstory) | Save Claude Code, Cursor and others to Markdown | local files / extension | Apache-2.0 | Go | 1,382 · 2026-11-27 | inspire (multi-tool coverage) |
| [cass](https://github.com/Dicklesworthstone/coding_agent_session_search) | Index and search many agents' sessions | local files | not detected | Rust | 1,238 · 2026-11-29 | inspire (Rust, many agents) |
| [claude-history](https://github.com/raine/claude-history) | Fuzzy search Claude Code history | local files | MIT | Rust | 549 · 2026-11-04 | inspire |
| [chatgpt-exporter](https://github.com/pionxzh/chatgpt-exporter) | Userscript: export ChatGPT conversations from the signed-in page | web page | MIT | TS | 2,916 · 2026-11-29 | skip core; proves the browser route exists |
| [browser-history](https://github.com/browser-history/browser-history) | Read history and bookmarks from many browsers | local SQLite | Apache-2.0 | Python | 224 · 2025-12-28 | inspire; build in Rust |
| [twitter-archive-parser](https://github.com/timhutton/twitter-archive-parser) | Parse the X archive zip | export-parse | GPL-3.0 | Python | 2,433 · 2022-11-29 | **dead**; skip |
| [OwnTracks recorder](https://github.com/owntracks/recorder) | Receive phone location pings (MQTT/HTTP), store as files | phone app push | not detected [?] | C | 1,231 · 2026-11-22 | adopt for a location sense (if we want one) |
| Health export parsers | healthkit-to-sqlite (above) is the only open one found | export-parse | Apache-2.0 | Python | 252 · 2023-01-01 | dead; build |
| Spotify extended-history tools | none significant found [?] | export-parse | n/a | n/a | n/a | build |

**Read of the field.** Everything live and well-starred is either (a) a single-source tool on a Mac, or (b) a SaaS-shaped platform that wants Postgres. The aggregators that cover many personal sources (Timelinize, HPI, Dogsheep, Perkeep) are slow or dead, or AGPL. **Lifestream is the first aggregator with agent-grade freshness**, and it is five days old. The gap is real: nobody has a small, Linux, files-first, checkpointed connector core.

---

## 4. What practitioners say

All quotes are brief and linked. Sources: HN, GitHub issues, READMEs, vendor docs.

**Export formats churn without notice.**
- The Takeout parser's README: "The google takeout output changes all the time. Files change names, products are added/removed, fields on the data change, the types or accuracy of data changes." It also warns that Google "slowly removes your old data over time", so back up periodically. [p, [README](https://github.com/purarue/google_takeout_parser)]
- Open issues there: locale detection breaks (German `Semantic Location History`, #69), the HTML parser takes file time from `mtime` which dies on copy (#97, 2026-08). [p, [issues](https://github.com/purarue/google_takeout_parser/issues)]
- Timelinize's own README: "The schema is still changing, necessitating starting over from a clean slate when updating. Always keep your original source data." [p, [README](https://github.com/timelinize/timelinize)]

**Google Maps Timeline moved on-device.**
- Nov 2024 issue: "my latest takeout doesn't have any of my timeline history. It only contains a single file with: You have encrypted Timeline backups stored on Google servers." [p, [#80](https://github.com/purarue/google_takeout_parser/issues/80)]
- Timeline is now per device. Takeout only helps if cloud backup is on; the phone's "Export Timeline data" is per device [s, [Google help](https://support.google.com/maps/answer/14169818), [9to5google](https://9to5google.com/2025/09/07/google-maps-maimed-timelines-worse-than-abandonment/)]. Google also emailed some users in 2025 that it had deleted Timeline data by mistake [s, [Android Authority](https://www.androidauthority.com/google-accidentally-delete-maps-timeline-data-3537615)].

**Automation of Takeout is fragile; Google is now fixing part of it.**
- A community container, gxodus, exists to schedule exports and "re-authentication alerts", because "Google rotates the session". Gargantuan Takeout Rocket is marked broken, its author says full automation is not possible given anti-automation measures. [s, [gxodus](https://github.com/thinkjk/gxodus), [rocket](https://github.com/nelsonjchen/gargantuan-takeout-rocket)]
- 2026-06-01: Google Photos gets **scheduled incremental Takeout** (every two months for a year, Photos as the only product, not for Advanced Protection users, files up to 50 GB). [s, [9to5google](https://9to5google.com/2026/06/01/google-photos-schedule-export/)]
- Official programmatic route: the **Data Portability API**. Owner grants once, 30 days or 180 days; exports can be repeated with a **24-hour minimum gap**; time filters give incremental exports; one resource group per request is faster. [s, [Google docs](https://developers.google.com/data-portability/user-guide/time-based)]

**Users hate manual export loops.**
- On the Timelinize launch, a user asks: "do I have to run Google takeout every time I want to update the data? ... such a cumbersome process that I don't think I'd use this. But if my timeline could update in near real time this would be a killer app." [s, [HN](https://news.ycombinator.com/item?id=45504973)] This is the case for live senses over exports.

**Data-model and maintenance risk.**
- "I believe all data warehouses are limited by the quality of their data model ... The parts that work become ossified." (jl6) Another HN commenter contrasts SQLite-first Dogsheep with HPI's "dumping the data and parsing-when-needed". [s, [HN](https://news.ycombinator.com/item?id=25090218)] Our answer: keep bytes, parse later.
- On Perkeep: "it never gained enough traction to really take on a full life of its own before the primary author moved on." [s, [HN](https://news.ycombinator.com/item?id=45896130)]
- Dogsheep's author on why SQLite: "importing data from personal sources into SQLite massively reduces the amount of work needed to run further analysis". [s, [HN](https://news.ycombinator.com/item?id=25090218)]

**Apple.**
- icloudpd: maintainer wanted since 2026-01 ([#1305](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1305)); 1.34.0 auth fails with `KeyError: 'salt'` (2026-11-22, [#1499](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1499)); Advanced Data Protection accounts authenticate but downloads fail (2026-11-19, [#1487](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1487)); breaks on an iOS 27 beta account flag ([#1361](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1361)). [p]
- Apple's own export is thin: the Apple Account data request lists notes, contacts, calendars, photos, but one user reports the Notes export had "zero formatting, dropped tables, and stripped links", and Messages are not given as full content. [s, [Apple Community](https://discussions-cn-prz.apple.com/thread/256188501), [Apple support](https://support.apple.com/102208)]
- iMessage tooling had to chase macOS 26 / Tahoe ([#544](https://github.com/ReagentX/imessage-exporter/issues/544), closed). [p]

**WhatsApp.**
- Backup decryption is a recurring failure: "The signature of key file and backup file mismatch" ([#200](https://github.com/KnugiHK/WhatsApp-Chat-Exporter/issues/200), 2026-02); a crypt15 64-digit key case ([#190](https://github.com/KnugiHK/WhatsApp-Chat-Exporter/issues/190)). [p]
- Unofficial clients: libraries disclaim ban risk (whatsapp-web.js: "not guaranteed you will not be blocked"); reports vary from months clean to banned in a week. Vendor-written, treat as opinion. [s, search summary]

**X.**
- Pay-per-use API. **Owned reads** (your own bookmarks, likes, posts, when you own the app): $0.001 per resource. Other post reads $0.005. Pay-per-use capped at 3 million post reads per cycle; spend limit configurable; a resource charged once is not charged again within 24 h UTC. [p, [docs.x.com pricing](https://docs.x.com/x-api/getting-started/pricing.md)] The old free tier is gone; this is the first time personal bookmark sync is cheap and official.

**Spotify.**
- Feb 2026: Development Mode needs a Premium account and caps an app at five test users; search limit cut from 50 to 10; some fields removed. Fine for one owner, bad for a product. [s, [TechCrunch](https://techcrunch.com/2026/02/06/spotify-changes-developer-mode-api-to-require-premium-accounts-limits-test-users/), [changelog](https://developer.spotify.com/documentation/web-api/references/changes/february-2026)]
- Recently played is capped at 50 tracks [s, forum]. Full history needs the "Extended streaming history" export; Lifestream's docs say up to 30 days of waiting. [p]

**Meta.** Export is manual: "up to 30 days" to get a link, "4 days to download it" before it expires, HTML or JSON per export, no schedule option found. [s, [Meta help](https://www.meta.com/en-gb/help/quest/874358036446582/)] [?: check Accounts Center directly.]

**Local AI logs.** Cursor keeps chats in SQLite (`state.vscdb`, newer `~/.cursor/chats/**/store.db`) with no public API; Gemini CLI keeps `~/.gemini/tmp/<hash>/chats/session-*.json`. [s, [SANS ISC](https://isc.sans.edu/diary.html?storyid=31630), [Cursor forum](https://forum.cursor.com/t/how-to-recover-chat-history-from-cursor-files/90272.md)]

---

## 5. Per-service decision table

Method column key: **local** = device file or DB; **proto** = open protocol; **API** = official API; **export** = scheduled or manual export. Freshness is what we can realistically hold, not the best case. ToS risk: none / low / med / high.

| Service | Best method | Freshness | Legal / ToS risk | Best existing tool (licence) | Decision | Reason |
|---|---|---|---|---|---|---|
| **Gmail** | proto: IMAP (app password or XOAUTH2), Maildir; Takeout mbox for backfill | 5 min poll; IDLE for seconds | low: IMAP is supported; app passwords need 2-Step and a Workspace admin may disable them | mbsync/isync (GPL-2.0+ [?]) | **wrap** | UID-based, mature, writes plain `.eml` files, exactly the landing format |
| **Google Calendar** | proto: secret iCal URL (read-only, ETag poll); CalDAV with OAuth for full | 15 min | low: secret URL is a Google feature | vdirsyncer (BSD-3 [?]) | **build** ICS GET first, **wrap** vdirsyncer for CalDAV later | 50 lines of Rust beats a Python dependency for one URL |
| **Google Drive** | API: rclone with the owner's own OAuth client; Takeout for backfill | minutes to hourly (changes API) | low; consent screen "Testing" status expires refresh tokens in 7 days [?], so publish the app as the owner's own | rclone (MIT) | **wrap** | 70 backends, resumable, exports Docs to office formats |
| **YouTube** | export: Takeout / Data Portability `myactivity.youtube` for watch and search history; Data API for playlists and likes | days (export); 24 h gap (Portability API) | low | google_takeout_parser formats (MIT) | **build** parser, add Portability poll later | Watch history is not in the Data API [?]; parser is mostly JSON |
| **Google Maps Timeline** | past: phone's "Export Timeline data", one file per device; future: own location sense (phone node or OwnTracks) | past: once; future: seconds | low | OwnTracks recorder (licence [?]) | **build** parser for the device export; **adopt** OwnTracks or phone node going forward | Takeout is a stub unless cloud backup is on; Google is auto-deleting old data |
| **Google Photos** | export: Takeout, now scheduled and incremental, Photos-only; the Library API no longer reads whole libraries since 2025-03-31 [?] | 2 months | low | immich-go (AGPL-3.0) as reference | **build** sidecar matcher in Rust, keep zips as received | JSON sidecars hold true capture time; phone camera-roll upload is the live path |
| **Apple Photos** | proto-ish: icloudpd on the server; or Mac osxphotos; or phone upload | hours | med: unofficial iCloud web API; ADP accounts fail; 2FA session must be refreshed [p, issues] | icloudpd (MIT) | **wrap**, health state `auth_needed` | Only way to get iCloud Photos on Linux without a Mac in the loop |
| **Apple Notes** | local: Mac relay copies `NoteStore.sqlite` + `-wal` + media, server parses | hourly | low (local read, needs Full Disk Access) | apple_cloud_notes_parser (MIT, Ruby) | **build** Rust parser later; land raw snapshots now | The privacy.apple.com export drops formatting; protobuf format is documented by the Ruby project |
| **Apple Health** | export: Health app share zip (`export.xml`); live needs a phone app (HealthKit) | manual; live later | none | healthkit-to-sqlite (Apache-2.0, dead) | **build** streaming XML parser (`quick-xml`); live via phone node | The XML can be gigabytes; stream it. Nothing maintained exists. |
| **Apple Messages** | local: Mac relay reads `chat.db` (copy DB + WAL, cursor on ROWID); backfill via exporter | 1-5 min | low; reading your own DB | imessage-exporter (GPL-3.0), imsg (MIT) | **wrap** exporter for backfill; **build** Rust tail with ROWID cursor | Decoding `attributedBody` typedstream is the hard part: let the exporter do it first |
| **Apple Contacts** | proto: CardDAV with an app-specific password; or Mac AddressBook | 15 min | low | vdirsyncer | **wrap** (later **build** a shared DAV client) | Same client serves iCloud Calendar and Contacts |
| **iCloud Drive** | local: Mac relay rsync of the CloudDocs folder; no Linux route | minutes | low | rsync, rclone | **wrap** | Placeholders for evicted files must be skipped or downloaded first [?] |
| **WhatsApp** | local: Mac desktop DB (what Lifestream does); backfill from an iOS backup or an Android DB; per-chat "Export chat" zip; unofficial multi-device protocol as opt-in | 5 min (Mac DB) | low (local) / **high** (unofficial protocol: ban risk) | WhatsApp-Chat-Exporter (MIT), whatsmeow (MPL-2.0) | **wrap** exporter for backfill; **build** Mac DB reader; whatsmeow only opt-in | No official personal API exists; stay on local bytes |
| **ChatGPT / Claude.ai / Gemini** | export zip (ChatGPT link lasts 24 h per Lifestream docs); browser route is possible | days | none (export) / med (private web API) | none maintained; chatgpt-exporter (MIT, userscript) | **build** parsers; live route later and opt-in | `conversations.json` is a tree (`mapping`), easy; the formats are small. Gemini via Takeout "Gemini Apps" activity [?] |
| **Claude Code / Codex / Cursor / Gemini CLI logs** | local: tail append-only JSONL (`~/.claude/projects`, `~/.codex/sessions`), Gemini `~/.gemini/tmp/*/chats`, Cursor SQLite | seconds | none | ccusage (MIT), cass (Rust) | **build-in-Rust**, first | Highest signal per byte, zero auth, and **Claude Code deletes sessions at 30 days by default** [p]; every day not ingested is lost |
| **Chrome history + bookmarks** | local: copy `History` + `-wal`, read `urls`/`visits`; `Bookmarks` is JSON | minutes | none | browser-history (Apache-2.0), promnesia (MIT) | **build-in-Rust** | Chrome expires old visits [?: about 90 days], so collect continuously. Cursor = `visits.id` |
| **X bookmarks / likes** | API: owned reads $0.001 per resource; archive zip for backfill | 15 min | low: official, paid | none maintained | **build-in-Rust** | 5,000 items is about $5 once, then cents. Scraping with cookies is ToS-hostile and breaks |
| **Spotify** | API: `recently-played` poll (50 cap) with `after` cursor + extended-history export for the past | poll hourly | low; dev mode needs Premium and five test users, fine for one owner | none | **build-in-Rust** | 50 plays is hours of listening; hourly poll loses nothing. PKCE OAuth is small |
| **Telegram** | official Desktop "Export chat history" JSON; MTProto user client for live | manual / minutes | low-med (own `api_id`, FloodWait limits) | tdl (AGPL-3.0, Go) | **wrap** tdl for backfill and media | Rust MTProto client (grammers) was archived 2026-02; not worth owning |

Extras not in the owner's list but flagged in [../data.md](../data.md): Instagram/Facebook (manual export only, up to 30 days wait [s]), Reddit and GitHub (karlicoss `rexport`, `ghexport` are live: 191★ and 59★, MIT, last push 2026-11-29 [p]), Strava, banks. All are **export-parse**; add after the core is proven.

---

## 6. Recommendations

### 6.1 The frontier

Axes: coverage, freshness, fragility, ToS risk, effort. The frontier is not one tool. It is **a ladder, in this order of preference** (it matches [../data.md §4](../data.md)):

1. **Device-local read** through a small Mac relay (chat.db, Notes, WhatsApp desktop, Chrome, agent logs, iCloud Drive). Fresh in seconds, no auth, no ToS.
2. **Open protocol** (IMAP, DAV, rsync, rclone). Minutes, stable for a decade.
3. **Official API with the owner's own client** (Spotify, X owned reads, Drive). Cheap, bounded, revocable.
4. **Scheduled official export** (Takeout Photos-only incremental, Data Portability API). Weeks, but sanctioned.
5. **Manual export** parsed offline. Backfill only.
6. **Unofficial** (icloudpd, whatsmeow, browser extension). Wrapped, opt-in, loudly health-monitored.

Everything below the line of rung 3 should be treated as likely to break; the framework's job is to make breakage visible and cheap to repair.

### 6.2 Framework shape

```
 ┌── Mac relay (Rust, launchd) ──┐          ┌────────────── server (Linux) ────────────────┐
 │ chat.db  Notes  WA  Chrome    │  PUT     │ connector runner                             │
 │ agent logs  CloudDocs         ├─────────►│  poll() ─► Batch{ items, next_cp, more }     │
 │ asks: "high-water marks?"     │  BLAKE3  │  atomic write: .tmp ─► fsync ─► rename       │
 └───────────────────────────────┘  header  │  then write checkpoint (at-least-once)       │
                                            │  health.json   events ─► kernel              │
 wrapped CLIs: mbsync icloudpd rclone       │  in/<origin>/live/...   in/<origin>/<date> … │
   ─► stdout NDJSON shim (Singer-like)      └──────────────────────────────────────────────┘
```

**Trait (sketch).** Connectors land bytes only. Parsing stays in the store readers.

```rust
trait Connector {
    fn id(&self) -> &str;                 // "gmail-imap", "claude-code-logs"
    fn origin(&self) -> &Origin;          // in/<origin>/
    fn cadence(&self) -> Cadence;         // Poll(Duration) | Watch | Import
    async fn poll(&self, cx: &Cx, cp: Checkpoint) -> Result<Batch, ConnError>;
}
struct Batch { items: Vec<Landing>, next: Checkpoint, more: bool, backfill: Option<Progress> }
struct Landing { rel: PathBuf, body: Body, source_id: String, observed: SystemTime }
enum ConnError { Transient, RateLimited(Duration), AuthNeeded, SchemaDrift(String), Fatal(String) }
```

**Rules.**

| Concern | Design | Why / source |
|---|---|---|
| Checkpoint | Opaque per-connector JSON in `in/<origin>/live/.state/<id>.json`. Two cursors: `head` (new) and `backfill` (history, newest first). | Lifestream's two-cursor pattern [p] |
| Cursor kinds | IMAP `UIDVALIDITY+UID`; DAV `sync-token`; SQLite `ROWID` or `visits.id`; JSONL `(inode, byte offset, hash of first 4 KB)` so rotation and rewrite are detected; API `after` timestamp or page token; Drive change token | Each is a proven idempotent cursor |
| Idempotency | File name from the stable source id (`<uidvalidity>-<uid>.eml`). Write `.tmp`, fsync, rename, **then** advance the checkpoint. Crash replays are safe because same BLAKE3 means no new thing. Changed bytes for the same source id land as a new version, never an overwrite. | at-least-once plus content identity; matches data.md rule 3 and "kept as received" |
| Deletion | A source item missing from a poll is never a delete. A tombstone only when the source states one. | Lifestream rule [p] |
| Health | `health.json` per connector: state `ok / backfilling / auth_needed / rate_limited / schema_drift / paused / broken`, `last_ok`, `last_attempt`, `newest_item_at`, `lag`, counts, last error text. A **watchdog** raises when `lag` exceeds the connector's expected freshness. Events go to the kernel; the face shows one dot per source. | Silence is the failure mode |
| Retry | Classify errors. Transient: exponential backoff with full jitter, cap 1 h. Rate: honour `Retry-After`. Auth: stop, set `auth_needed`, notify once. Schema: land the raw bytes anyway, set `schema_drift`, never drop unknown fields. Circuit breaker after N failures. | Takeout, icloudpd and WhatsApp issues all show format and auth drift |
| Budgets | Per-connector daily bytes, requests, dollars. Backfill runs at idle priority and yields to head. Lifestream's Gmail cap of 2 GB/day is the model; X gets a dollar cap. | Prevents lock-outs and surprise bills |
| Auth storage | Secrets as `age`-encrypted files under the config dir, key in the OS keyring (Mac) or a 0600 key file / `systemd-creds` (server). Owner's own OAuth client (loopback or device-code flow for headless); the framework refreshes tokens. Never in the index, never in logs. | data.md rule 5; Nango does this as a service, we do it in 200 lines |
| Wrapping foreign tools | Run as a subprocess with scratch cwd, env allowlist, timeout, kill on stall. Shim output as NDJSON `LANDED path` / `STATE json` lines (Singer idea). The tool writes into a staging dir; the runner hashes and renames into `in/`. | Isolates AGPL/GPL, Python and Go dependencies |
| Relay protocol | Server owns high-water marks: relay asks "what do you have for source X", sends only newer, `PUT` with BLAKE3 in a header, server verifies and acks. Device stays stateless and reinstall-safe. Transport: Tailscale or ssh + rsync first; HTTP later. | Lifestream `exchange` [p] |
| Testing | Each connector ships fake-data fixtures plus a **spoiled** variant (truncated, garbled, wrong encoding) and a "second run lands nothing" test. A `test` command runs offline with network off. | Lifestream `connectors test` [p] |
| Format knowledge | Keep a `formats/` note per export (date seen, member names, fields). A format change is a dated diff, not a surprise. | Takeout README warning |

### 6.3 Ranked build order

Ranked by value per hour, with a deadline bonus for things that expire.

| # | Build | Kind | Why this slot |
|---|---|---|---|
| 0 | **Core**: `Connector`, landing writer, checkpoints, health, backoff, secrets, relay `PUT` + exchange | build | everything else plugs in; about 1,500 lines of Rust |
| 1 | **Agent logs**: Claude Code, Codex, then Gemini CLI and Cursor | build | zero auth, highest signal, **30-day deletion clock already running** |
| 2 | **Mail**: mbsync into Maildir; Takeout mbox for the past | wrap | biggest "people and receipts" source, mature tool |
| 3 | **Mac relay**: Chrome history, `chat.db` tail, Notes snapshot, WhatsApp desktop, CloudDocs rsync | build, wrap exporter for iMessage backfill | the iPhone/Mac half of a life, seconds-fresh, no ToS |
| 4 | **Photos**: icloudpd wrapper with re-auth health state; Takeout Photos incremental schedule and sidecar matcher; phone upload | wrap + build | largest visual record; icloudpd is fragile so health matters here first |
| 5 | **Calendar and Contacts**: ICS GET, then a shared DAV client | build | tiny, high value for people and time |
| 6 | **Export parsers** in the store readers: ChatGPT, Claude.ai, Gemini, Takeout (YouTube, Chrome, Search, Maps device export), Spotify extended history, X archive, Health XML, Telegram, WhatsApp, Meta | build | one fixture each; keep zips as received |
| 7 | **Live API pollers**: Spotify, X owned reads (with dollar cap), Drive via rclone, YouTube via the Data Portability API | build + wrap | turns exports into feeds |
| 8 | **Opt-in, fragile**: whatsmeow sidecar, browser-extension route for chat sites, phone node for location and Health | wrap / build | only when the owner accepts the ban or break risk |

### 6.4 Not doing

- No Airbyte, Nango or Composio: they bring Postgres, Redis or a cloud account for a one-owner job.
- No screen-scraping with copied cookies by default.
- No parsing at land time, no interpretation of bytes, no model calls in ingestion.
- No AGPL or GPL code linked into entity; GPL tools run as subprocesses only.

### 6.5 Open questions [?]

- Does Chrome really expire visits at about 90 days? (collect continuously either way)
- Does the Data Portability API cover Photos and Gemini activity? Check the resource-group list before building around it.
- Is the Google Photos Library API still unusable for whole-library reads? Re-check before committing to Takeout-only.
- Is mbsync's licence GPL-2.0+ and its upstream still active? Confirm on SourceForge.
- Reddit and X practitioner threads were not reachable; a later pass with a funded key should add them.

---

## 7. Sources

Repos (stars, licences, push dates read via `gh api` on 2026-11-29):
- https://github.com/shlokkhemani/lifestream (README, `docs/contributing/architecture.md`, `docs/user/connectors/*.md`, `docs/user/imports.md`, `docs/user/add-a-connector.md`, `packages/connect/SKILL.md`, issues)
- https://github.com/karlicoss/HPI, https://github.com/karlicoss/promnesia, https://github.com/karlicoss/rexport, https://github.com/karlicoss/ghexport
- https://github.com/purarue/google_takeout_parser (README, issues #69, #80, #97)
- https://github.com/dogsheep/twitter-to-sqlite, https://github.com/dogsheep/google-takeout-to-sqlite, https://github.com/dogsheep/healthkit-to-sqlite, https://github.com/dogsheep/dogsheep-photos, https://github.com/dogsheep/pocket-to-sqlite, https://github.com/simonw/datasette
- https://github.com/timelinize/timelinize, https://github.com/perkeep/perkeep, https://github.com/WorldBrain/Memex, https://github.com/screenpipe/screenpipe, https://github.com/khoj-ai/khoj
- https://github.com/airbytehq/airbyte, https://github.com/singer-io/getting-started, https://github.com/meltano/meltano, https://github.com/NangoHQ/nango, https://github.com/ComposioHQ/composio, https://github.com/rclone/rclone
- https://github.com/googleworkspace/cli, https://github.com/openclaw/gogcli, https://github.com/openclaw/imsg
- https://github.com/ReagentX/imessage-exporter, https://crates.io/crates/imessage-database, https://github.com/BlueBubblesApp/bluebubbles-server, https://github.com/mautrix/imessage, https://github.com/mautrix/whatsapp, https://github.com/mautrix/telegram, https://github.com/tulir/whatsmeow
- https://github.com/KnugiHK/WhatsApp-Chat-Exporter, https://github.com/iyear/tdl, https://github.com/tnjd/telegram-export, https://github.com/Lonami/grammers
- https://github.com/threeplanetssoftware/apple_cloud_notes_parser, https://github.com/RhetTbull/osxphotos, https://github.com/icloud-photos-downloader/icloud_photos_downloader, https://github.com/simulot/immich-go, https://github.com/gilesknap/gphotos-sync (archived)
- https://github.com/OfflineIMAP/offlineimap3, https://github.com/pimalaya/himalaya, https://github.com/pimutils/vdirsyncer, https://isync.sourceforge.io/
- https://github.com/ccusage/ccusage, https://github.com/daaain/claude-code-log, https://github.com/specstoryai/getspecstory, https://github.com/Dicklesworthstone/coding_agent_session_search, https://github.com/raine/claude-history
- https://github.com/pionxzh/chatgpt-exporter, https://github.com/browser-history/browser-history, https://github.com/timhutton/twitter-archive-parser, https://github.com/owntracks/recorder
- https://github.com/ArchiveBox/ArchiveBox, https://github.com/karakeep-app/karakeep, https://github.com/thinkjk/gxodus, https://github.com/nelsonjchen/gargantuan-takeout-rocket

Hacker News (via the free Algolia API):
- Timelinize: https://news.ycombinator.com/item?id=45504973
- Perkeep: https://news.ycombinator.com/item?id=45896130
- Personal data warehouses: https://news.ycombinator.com/item?id=25090218
- Limitless acquired, Rewind shutting down: https://news.ycombinator.com/item?id=46168519
- Screenpipe launch: https://news.ycombinator.com/item?id=49024620

Vendor docs and news:
- X API pricing: https://docs.x.com/x-api/getting-started/pricing.md
- Spotify: https://techcrunch.com/2026/02/06/spotify-changes-developer-mode-api-to-require-premium-accounts-limits-test-users/ and https://developer.spotify.com/documentation/web-api/references/changes/february-2026
- Google Data Portability API: https://developers.google.com/data-portability/user-guide/time-based and https://developers.google.com/data-portability/user-guide/time-filter
- Google Photos scheduled export: https://9to5google.com/2026/06/01/google-photos-schedule-export/ and https://winbuzzer.com/2026/06/07/google-photos-makes-takeout-exports-recurring-backups-xcxwbn/
- Maps Timeline: https://support.google.com/maps/answer/14169818, https://9to5google.com/2025/09/07/google-maps-maimed-timelines-worse-than-abandonment/, https://www.androidauthority.com/google-accidentally-delete-maps-timeline-data-3537615
- Meta export: https://www.meta.com/en-gb/help/quest/874358036446582/ and https://developers.facebook.com/docs/data-portability/changelog
- Apple: https://support.apple.com/102208 and https://discussions-cn-prz.apple.com/thread/256188501
- Cursor and Gemini CLI storage: https://isc.sans.edu/diary.html?storyid=31630 and https://forum.cursor.com/t/how-to-recover-chat-history-from-cursor-files/90272.md
- Lifestream site: https://trylifestream.com (not read; repo docs used instead)

---

## 8. What v1 built from this (2026-11-29)

The framework of §6.2 in `crates/connectors`, minus the Mac relay and auth storage: `Connector` trait (one idempotent `run` per pass), checkpoints, health states and transitions as events, jittered backoff, an `exec` kind for wrapped tools (stderr → `auth_needed` / rate-limited), an append-only mirror for live logs, and parsers for Takeout, Apple exports, ChatGPT, Claude.ai, Claude Code, Codex, Gemini CLI, Cursor, Chrome and WhatsApp. Differences from §6.2, on purpose: connectors also **parse** (records as plain files in `<data>/self/`, rebuildable), because the owner wants a readable repository of self, not only landed bytes; exports already on the disk are read in place instead of copied. Details: [../data.md §7](../data.md).
