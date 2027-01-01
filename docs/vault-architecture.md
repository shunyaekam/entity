# Entity Vault — First-Principles Artifact Engine & Truffle-Grade Design System

**Core Premise (Physical First Principles):**
There is no fundamental difference between a photo, a 4K video, a PDF paper, a medical DICOM, a voice memo, a Markdown note, a code repo, or an iPad drop. Physically, **every item in your life is an Artifact: immutable bytes on disk (`BLAKE3` hash) with Time, Origin/Place, and Intrinsic Form.**

- **Zero chat features here:** T3 Code owns all chat & coding work right now. Vault has **zero** chat tabs, **zero** chat bubbles, **zero** overlap with T3 — only a 1-tap **"Send / Copy for T3"** handle on every artifact.
- **Not a "photo app":** Replacing slow Immich (`~4 GiB` RAM) is simply one natural **lens** (`Visual`) over a **universal Artifact Engine** where photos, videos, PDFs, papers, notes, audio, and folders all live as first-class physical objects in the exact same pipeline.
- **Design Language:** **Truffle¹ (`truffle.net` / Cinema Desk) warm industrial-editorial modernism** fused with **Lifestream's pure neutral discipline & liquid-glass mobile navigation** — refined, tactile, physically intuitive, zero prototype sci-fi clutter, zero SaaS chrome.

---

## 1. The Universal Artifact Primitive (100% DRY)

Every file across your Backdesk 1.8 TB spine (`~/Media/`, `~/Mac-Live/`, `~/Projects/`, `~/Vault-Inbox/`) compiles into **one uniform record** in `entity-store` (`~/.entity/index.sqlite`):

```
Artifact {
  hash:        "b3:…"          // content identity (automatic cross-source dedupe)
  form:        image | video | pdf | note | doc | audio | archive | code
  sort_time:   i64             // true creation time (EXIF / MP4 mvhd / CSV / mtime)
  origin:      iphone | mac | ipad_inbox | icloud_archive | takeout
  path:        "~/Media/2026/04/..."
  size:        u64
  aspect:      (w, h)          // intrinsic dimensions (photo, video, or PDF page-1!)
  duration_ms: Option<u64>     // video / audio
  gps:         Option<(lat, lng)>
  thumbhash:   [u8; 25]        // 0ms inline placeholder — zero layout shift
  excerpt:     Option<String>  // for notes/docs/PDFs (searchable via FTS5)
}
```

### Universal Visual Preview Pipeline (Same Engine for EVERY File Type)
One bounded low-priority Rust worker (`Semaphore(2)` + `ionice -c3` — never chokes your spinning HDD) generates a sharded 2-tier WebP pyramid at `~/.entity/cache/thumbs/<aa>/<bb>/<hash>_{sm,md}.webp`:
- **Photos (`HEIC`/`JPG`/`PNG`/`RAW`/`WebP`):** `libvips` / `libheif` → `320px` + `1440px` WebP + 25B `thumbhash`.
- **Videos (`MOV`/`MP4`):** `ffmpegthumbnailer` poster frame → same WebP pyramid + zero-copy **`HTTP 206 Partial Content`** streaming (native Safari/iOS hardware HEVC scrubbing, zero server transcoding).
- **PDFs & Papers:** `pdftoppm` Page-1 render → **actual printed paper sheet preview** in the exact same WebP pyramid + `pdftotext` full-text FTS5 indexing!
- **Markdown / Notes / Code:** Clean warm-parchment / obsidian editorial excerpt card + live FTS5 content indexing.
- **Audio / Voice Memos:** Waveform amplitude fingerprint + `HTTP 206` instant scrub playback.

---

## 2. Backend Architecture (Zero Docker · ~60 MB RAM · 4 Endpoints Total)

Built strictly by extending existing `crates/store` + `crates/mind/src/bridge.rs` (zero new daemons, zero Postgres, zero Redis):

1. **`GET /api/artifacts`** — *One unified query powering every view*
   - Keyset-paginated (`before_time`, `before_hash`), filterable by `form` (`all | visual | pdf | doc | audio`), `origin` (`all | inbox | mac | iphone | archive`), `year/month`, or `q` (instant FTS5 over filenames, paths, EXIF, PDF text, and notes).
2. **`GET /api/artifacts/buckets`** — Monthly/yearly counts for an instant tactile timeline scrubber across 2007–2026.
3. **`GET /blob/{hash}[?tier=sm|md]`** — Shared RO SQLite pool, zero-copy `tokio::fs` streaming, **`HTTP 206 Range`**, `ETag`, `Cache-Control: private, max-age=31536000, immutable`, no 50 MB wall.
4. **`POST /api/upload/check` + `PUT /api/upload`** — BLAKE3 batch deduplication + streaming disk write straight to `~/Media/YYYY/MM/` (for photos/videos) or `~/Vault-Inbox/` (for PDFs/docs/notes), emitting `file.new` over WebSocket immediately.
5. **`PUT /api/notes/{path}`** — Optional inline edit for Markdown notes in `~/Vault-Inbox/` (re-indexes instantly).

---

## 3. Truffle-Grade Visual Language & Spatial Architecture

No neon buttons. No cluttered sidebars. No unrefined sci-fi particle clouds. **Truffle's warm industrial-editorial modernism** meets **physical object intuition**:

### Palette (Warm Obsidian + Soft Parchment + Earned Glass)
- **Ground:** `#121114` warm matte obsidian (subtle atmospheric radial warmth, never flat SaaS grey, never loud gradients)
- **Recessed Well:** `#0A0A0C` (media stage, inputs)
- **Object Surface:** `#1B1A1F` (`1px solid rgba(245, 240, 234, 0.08)` hairline — structure via subtle luminance step, never chunky borders)
- **Warm Ink:** `#F4F0EA` primary (soft alabaster-parchment, easier on eyes than harsh `#FFFFFF`), `#A39E99` secondary, `#6B6763` muted
- **Paper / Document Accent:** Warm ivory sheet `#ECE7DF` (for PDFs & paper artifacts so they physically *look* like real printed papers on a dark desk!)
- **Liquid Glass HUD:** `rgba(24, 23, 27, 0.72)` + `backdrop-filter: blur(24px) saturate(140%)`
- **Signals (only when earned):** `#7EC8A4` live/synced, `#E0B472` warm amber attention, `#DF7A82` fault.
- **Typography:** Editorial neo-grotesque / SF Pro Display (`-0.025em` tight display tracking) + refined serif accents for document/editorial titles + `ui-monospace` (`tabular-nums`) for physical measurements (dates, durations, byte sizes, EXIF).

### Three Physically Intuitive Surfaces (Zero Chat, Zero Clutter)

1. **Desk (Home — Truffle Living Artifact Table):**
   - Asymmetric editorial layout of your **most alive real objects right now**: freshest captures, newest PDFs/papers (rendered as real paper sheets), latest iPad `Inbox` drops, recently edited Mac docs — **no rigid fake card slots, no status widgets**.
   - Direct spatial manipulation on desktop/iPad (grab, pin, stack/group, flick-to-dismiss) and effortless card flow on iPhone.
2. **Field (The Continuous Time-Space Stream):**
   - One 120fps virtualized masonry/justified canvas across **all** artifacts (`2007 → Today`) with a tactile right-edge timeline scrubber.
   - Every object renders in its **true physical form** (edge-to-edge photos/videos, crisp ivory Page-1 PDF sheets, clean editorial note cards, audio waveform tiles).
   - Instant single-tap **Lens pills** at the top/floating glass bar: **`All`** · **`Visual`** *(replaces Immich)* · **`Papers & PDFs`** · **`Docs & Notes`** · **`Inbox`** · **`⌘K Search`**.
3. **Stage (Full-Fidelity Object Inspection):**
   - Tap any artifact → smooth physical zoom into an edge-to-edge, zero-chrome Stage:
     - Photo: 120fps pinch-zoom + EXIF/location whisper bar on tap.
     - Video: native hardware-accelerated `HTTP 206` scrubbable playback.
     - PDF: full native scrollable paper reader.
     - Markdown/Note: clean editorial reader + inline edit toggle.
   - Single translucent bottom action pill: **`Copy for T3`** *(copies exact path / `entity-files` reference)* · **`Download / Share`** · **`Move / Archive`**.

---

## 4. Phased Build & Immich Cutover

- **Wave 1 (Rust Engine on Backdesk):** `entity-store` universal `artifacts` metadata + `pdftoppm`/`libvips`/`ffmpegthumbnailer` sharded WebP pyramid + `bridge.rs` `HTTP 206` streaming + unified `/api/artifacts` + BLAKE3 upload endpoints.
- **Wave 2 (Truffle-Grade `/vault` Surface):** Single `design/tokens.json` driving the warm obsidian Desk + 120fps Field + full-fidelity Stage (Mac, iPad, iPhone Home-Screen PWA).
- **Wave 3 (Delete Immich):** Verify photo/video scrub speed + iPhone Shortcut/PWA BLAKE3 upload → shut down & remove `immich_server`, `immich_postgres`, `immich_redis` (reclaiming ~15+ GB disk & 4 GiB RAM).
