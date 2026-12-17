#!/usr/bin/env python3
"""
entity_recall_index.py — Hash-cached incremental symbolic indexer for Backdesk (~/.entity/recall.sqlite).

Bitter-Lesson Pareto-frontier memory index (docs/cybernetic-core.md):
  - Single rebuildable SQLite FTS5 + SQL database (~/.entity/recall.sqlite)
  - Bi-temporal columns (valid_from, superseded_at) + provenance URIs + shared flag
  - Hash-cached per file so Backdesk's spinning HDD is never re-thrashed
  - Streaming parsers for multi-GB .mbox and 943 MB ChatGPT conversations.json (low RAM)
  - Gentle concurrency (nice -n 19 ionice -c3, max 2 pdftotext workers)

Usage (on Backdesk):
  nice -n 19 ionice -c3 python3 entity_recall_index.py --stage all
  nice -n 19 ionice -c3 python3 entity_recall_index.py --stage scan,pdfs,office,notes,chats,mail
  python3 entity_recall_index.py --stats
"""
from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import email
import email.header
import email.policy
import email.utils
import hashlib
import html
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

HOME = Path.home()
HOME_STR = str(HOME)
ENTITY_DIR = HOME / ".entity"
DB_PATH = ENTITY_DIR / "recall.sqlite"
TSV_PATH = ENTITY_DIR / "vault-files.tsv"

PRUNE_DIRS = {
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".cache",
    ".pytest_cache",
    ".mypy_cache",
    "dist",
    "build",
    ".Trash",
}

SCAN_ROOTS = [
    HOME / "Vault-Inbox",
    HOME / "Mac-Live" / "Documents",
    HOME / "Mac-Live" / "Desktop",
]

TEXT_EXTS_RICH = {".md", ".txt", ".tex", ".org", ".rst", ".csv", ".tsv", ".rtf", ".log"}
TEXT_EXTS_CODE_DOCS = {".md", ".txt", ".rst"}
OFFICE_EXTS = {".docx", ".xlsx", ".pptx", ".epub", ".odt", ".rtf", ".pages", ".key", ".numbers"}

HTML_TAG_RE = re.compile(r"<[^>]+>")
SCRIPT_STYLE_RE = re.compile(r"(?is)<(script|style|head)[^>]*>.*?</\1>")
WS_RE = re.compile(r"[ \t\r\f\v]+")
NL_RE = re.compile(r"\n{3,}")

SCHEMA_SQL = """
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -65536;
PRAGMA busy_timeout = 30000;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ingest_cache (
    source_path TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    size INTEGER NOT NULL,
    mtime REAL NOT NULL,
    extractor TEXT NOT NULL,
    chunk_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'ok',
    extracted_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ingest_cache_hash_idx ON ingest_cache(content_hash, extractor);

CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    uri TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL,
    subsource TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    path TEXT NOT NULL DEFAULT '',
    content_hash TEXT NOT NULL DEFAULT '',
    size INTEGER NOT NULL DEFAULT 0,
    event_ts INTEGER,
    valid_from INTEGER NOT NULL,
    superseded_at INTEGER,
    shared INTEGER NOT NULL DEFAULT 0,
    meta_json TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS items_source_idx ON items(source, superseded_at, event_ts DESC);
CREATE INDEX IF NOT EXISTS items_path_idx ON items(path);
CREATE INDEX IF NOT EXISTS items_hash_idx ON items(content_hash);
CREATE INDEX IF NOT EXISTS items_shared_idx ON items(shared, source);
CREATE INDEX IF NOT EXISTS items_meta_cover_idx ON items(id, superseded_at, source, shared, event_ts, valid_from);

CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
    title,
    body,
    author,
    path,
    subsource,
    content='items',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS items_ai AFTER INSERT ON items BEGIN
    INSERT INTO items_fts(rowid, title, body, author, path, subsource)
    VALUES (new.id, new.title, new.body, new.author, new.path, new.subsource);
END;
CREATE TRIGGER IF NOT EXISTS items_ad AFTER DELETE ON items BEGIN
    INSERT INTO items_fts(items_fts, rowid, title, body, author, path, subsource)
    VALUES ('delete', old.id, old.title, old.body, old.author, old.path, old.subsource);
END;
CREATE TRIGGER IF NOT EXISTS items_au AFTER UPDATE ON items BEGIN
    INSERT INTO items_fts(items_fts, rowid, title, body, author, path, subsource)
    VALUES ('delete', old.id, old.title, old.body, old.author, old.path, old.subsource);
    INSERT INTO items_fts(rowid, title, body, author, path, subsource)
    VALUES (new.id, new.title, new.body, new.author, new.path, new.subsource);
END;
"""


def log(msg: str) -> None:
    ts = datetime.datetime.now().strftime("%H:%M:%S")
    print(f"[{ts}] {msg}", flush=True)


def rel_path(p: str) -> str:
    if p.startswith(HOME_STR + "/"):
        return "~/" + p[len(HOME_STR) + 1 :]
    return p


def bucket_for_path(rp: str) -> str:
    m = re.match(r"~/Mac-Live/Documents/([^/]+)", rp)
    if m:
        return m.group(1)
    if rp.startswith("~/Vault-Inbox/"):
        return "Vault-Inbox"
    if rp.startswith("~/Mac-Live/Desktop/"):
        return "Desktop"
    return "other"


def clean_text(s: str, max_chars: int = 24000) -> str:
    if not s:
        return ""
    s = s.replace("\x00", "")
    s = WS_RE.sub(" ", s)
    s = NL_RE.sub("\n\n", s)
    s = s.strip()
    if len(s) > max_chars:
        return s[:max_chars]
    return s


def strip_html(raw_html: str, max_chars: int = 20000) -> str:
    if not raw_html:
        return ""
    s = SCRIPT_STYLE_RE.sub(" ", raw_html)
    s = HTML_TAG_RE.sub(" ", s)
    s = html.unescape(s)
    return clean_text(s, max_chars=max_chars)


def strip_rtf(raw: bytes, max_chars: int = 32000) -> str:
    txt = raw.decode("latin-1", errors="replace")
    txt = re.sub(r"\{\\[^{}]*\}", "", txt)
    txt = re.sub(r"\\[a-z]+-?\d* ?", "", txt)
    txt = re.sub(r"[{}]", "", txt)
    return clean_text(txt, max_chars=max_chars)


def fast_file_hash(path: str, size: int) -> str:
    """Fast deterministic blake2b hash. Full read <= 32MB; head+mid+tail+size for huge archives."""
    h = hashlib.blake2b(digest_size=16)
    h.update(str(size).encode())
    try:
        with open(path, "rb") as f:
            if size <= 32 * 1024 * 1024:
                while True:
                    chunk = f.read(1024 * 1024)
                    if not chunk:
                        break
                    h.update(chunk)
            else:
                h.update(f.read(1024 * 1024))
                f.seek(size // 2)
                h.update(f.read(1024 * 1024))
                f.seek(max(0, size - 1024 * 1024))
                h.update(f.read(1024 * 1024))
    except OSError:
        h.update(path.encode("utf-8", errors="replace"))
    return h.hexdigest()


def open_db(db_path: Path = DB_PATH) -> sqlite3.Connection:
    db_path.parent.mkdir(parents=True, exist_ok=True)
    con = sqlite3.connect(str(db_path), timeout=60)
    con.executescript(SCHEMA_SQL)
    return con


UPSERT_ITEM_SQL = """
INSERT INTO items (uri, source, subsource, title, body, author, path, content_hash, size, event_ts, valid_from, superseded_at, shared, meta_json)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)
ON CONFLICT(uri) DO UPDATE SET
    source = excluded.source,
    subsource = excluded.subsource,
    title = excluded.title,
    body = excluded.body,
    author = excluded.author,
    path = excluded.path,
    content_hash = excluded.content_hash,
    size = excluded.size,
    event_ts = excluded.event_ts,
    valid_from = excluded.valid_from,
    superseded_at = NULL,
    shared = excluded.shared,
    meta_json = excluded.meta_json
"""

UPSERT_CACHE_SQL = """
INSERT INTO ingest_cache (source_path, content_hash, size, mtime, extractor, chunk_count, status, extracted_at)
VALUES (?, ?, ?, ?, ?, ?, ?, ?)
ON CONFLICT(source_path) DO UPDATE SET
    content_hash = excluded.content_hash,
    size = excluded.size,
    mtime = excluded.mtime,
    extractor = excluded.extractor,
    chunk_count = excluded.chunk_count,
    status = excluded.status,
    extracted_at = excluded.extracted_at
"""


def cache_hit(cache_map: dict[str, tuple[int, float, str, str]], key: str, size: int, mtime: float, extractor: str) -> bool:
    prev = cache_map.get(key)
    if not prev:
        return False
    p_sz, p_mt, p_ext, p_st = prev
    return p_st == "ok" and p_ext == extractor and p_sz == size and abs(p_mt - mtime) < 1.0


def load_cache(con: sqlite3.Connection, extractor: str | None = None) -> dict[str, tuple[int, float, str, str]]:
    if extractor:
        rows = con.execute(
            "SELECT source_path, size, mtime, extractor, status FROM ingest_cache WHERE extractor = ?",
            (extractor,),
        ).fetchall()
    else:
        rows = con.execute("SELECT source_path, size, mtime, extractor, status FROM ingest_cache").fetchall()
    return {r[0]: (r[1], r[2], r[3], r[4]) for r in rows}


def load_tsv_files() -> list[tuple[int, float, str]]:
    files: list[tuple[int, float, str]] = []
    if not TSV_PATH.is_file():
        return files
    with open(TSV_PATH, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t", 2)
            if len(parts) != 3:
                continue
            try:
                files.append((int(parts[0]), float(parts[1]), parts[2]))
            except ValueError:
                continue
    return files


# ---------------------------------------------------------------------------
# Stage 1: Clean post-reorg filesystem scan + readable plain text files
# ---------------------------------------------------------------------------
def stage_scan(con: sqlite3.Connection) -> dict:
    t0 = time.time()
    now = int(t0)
    log("Stage [scan]: walking ~/Mac-Live/Documents, Desktop, ~/Vault-Inbox...")
    cache = load_cache(con, "scan")
    tsv_tmp = TSV_PATH.with_name(f"vault-files.tsv.tmp.{os.getpid()}")

    seen_uris: set[str] = set()
    batch_items = []
    batch_cache = []
    total_files = 0
    updated_files = 0
    text_extracted = 0

    with open(tsv_tmp, "w", encoding="utf-8") as tf:
        for root in SCAN_ROOTS:
            if not root.is_dir():
                continue
            for cur, dirs, files in os.walk(root, followlinks=False):
                dirs[:] = [d for d in dirs if d not in PRUNE_DIRS and not d.startswith("._")]
                for fn in files:
                    if fn.startswith("._") or fn == ".DS_Store":
                        continue
                    abs_p = os.path.join(cur, fn)
                    try:
                        st = os.lstat(abs_p)
                        if not os.path.isfile(abs_p):
                            continue
                    except OSError:
                        continue
                    sz = st.st_size
                    mt = st.st_mtime
                    tf.write(f"{sz}\t{mt:.3f}\t{abs_p}\n")
                    total_files += 1

                    rp = rel_path(abs_p)
                    uri = f"file://{rp}"
                    seen_uris.add(uri)

                    ext = os.path.splitext(fn)[1].lower()
                    # PDFs and Office docs get enriched by their own stages; still register metadata here if not cached
                    if cache_hit(cache, rp, sz, mt, "scan"):
                        continue

                    bkt = bucket_for_path(rp)
                    body = ""
                    # Extract plain text selectively (skip AI-Chats/Mail/Devices huge dumps; skip 02_Code non-docs)
                    is_rich_bucket = bkt in ("00_Inbox", "03_Research", "04_Creative", "05_Personal", "Vault-Inbox", "Desktop", "_state") or (
                        rp.startswith("~/Mac-Live/Documents/06_Memory/Notes/") and "/Apple-Notes-Export/" not in rp
                    ) or rp.startswith("~/Mac-Live/Documents/06_Memory/Google-Drive/")
                    is_code_doc = bkt == "02_Code" and (ext in TEXT_EXTS_CODE_DOCS or fn.upper().startswith("README"))

                    if sz > 0 and sz <= 512 * 1024 and ((is_rich_bucket and ext in TEXT_EXTS_RICH) or is_code_doc):
                        try:
                            raw = open(abs_p, "rb").read(128 * 1024)
                            if ext == ".rtf":
                                body = strip_rtf(raw, max_chars=32000)
                            else:
                                body = clean_text(raw.decode("utf-8", errors="replace"), max_chars=48000 if is_rich_bucket else 24000)
                            if body:
                                text_extracted += 1
                        except OSError:
                            pass

                    chash = f"stat:{sz}:{int(mt)}"
                    meta = json.dumps({"ext": ext.lstrip(".")})
                    batch_items.append((uri, "file", bkt, fn, body, "", rp, chash, sz, int(mt), now, 0, meta))
                    batch_cache.append((rp, chash, sz, mt, "scan", 1, "ok", now))
                    updated_files += 1

                    if len(batch_items) >= 2000:
                        with con:
                            con.executemany(UPSERT_ITEM_SQL, batch_items)
                            con.executemany(UPSERT_CACHE_SQL, batch_cache)
                        batch_items.clear()
                        batch_cache.clear()

    if batch_items:
        with con:
            con.executemany(UPSERT_ITEM_SQL, batch_items)
            con.executemany(UPSERT_CACHE_SQL, batch_cache)

    os.replace(tsv_tmp, TSV_PATH)

    # Bi-temporal supersede any file items whose path no longer exists on disk
    stale_ids = []
    for (rid, uri) in con.execute("SELECT id, uri FROM items WHERE source = 'file' AND superseded_at IS NULL"):
        if uri.split("#")[0] not in seen_uris:
            stale_ids.append((now, rid))
    if stale_ids:
        with con:
            con.executemany("UPDATE items SET superseded_at = ? WHERE id = ?", stale_ids)

    dt = time.time() - t0
    log(f"Stage [scan] done in {dt:.1f}s: {total_files} live files, {updated_files} upserted, {text_extracted} text extracted, {len(stale_ids)} superseded")
    return {"total_files": total_files, "updated": updated_files, "text_extracted": text_extracted, "superseded": len(stale_ids)}


# ---------------------------------------------------------------------------
# Stage 2: 3,222 PDFs via pdftotext (per-page chunks, hash-cached, gentle 2 workers)
# ---------------------------------------------------------------------------
def _extract_one_pdf(args: tuple[str, int, float]) -> dict:
    abs_p, sz, mt = args
    rp = rel_path(abs_p)
    chash = fast_file_hash(abs_p, sz)
    try:
        proc = subprocess.run(
            ["/usr/bin/pdftotext", "-enc", "UTF-8", abs_p, "-"],
            capture_output=True,
            timeout=25,
        )
        raw = proc.stdout.decode("utf-8", errors="replace") if proc.returncode == 0 else ""
        status = "ok" if proc.returncode == 0 else f"rc={proc.returncode}"
    except subprocess.TimeoutExpired:
        raw = ""
        status = "timeout"
    except Exception as e:
        raw = ""
        status = f"err:{type(e).__name__}"

    pages_raw = raw.split("\x0c")
    # pdftotext emits trailing form-feed after last page
    if pages_raw and not pages_raw[-1].strip():
        pages_raw = pages_raw[:-1]
    pages: list[tuple[int, str]] = []
    for idx, pg in enumerate(pages_raw, start=1):
        txt = clean_text(pg, max_chars=20000)
        if txt:
            pages.append((idx, txt))
    return {
        "abs_p": abs_p,
        "rp": rp,
        "sz": sz,
        "mt": mt,
        "chash": chash,
        "total_pages": len(pages_raw),
        "pages": pages,
        "status": status,
    }


def stage_pdfs(con: sqlite3.Connection, workers: int = 2) -> dict:
    t0 = time.time()
    now = int(t0)
    files = [(sz, mt, p) for sz, mt, p in load_tsv_files() if p.lower().endswith(".pdf") and os.path.isfile(p)]
    cache = load_cache(con, "pdf")
    todo = []
    skipped = 0
    live_paths = set()
    for sz, mt, p in files:
        rp = rel_path(p)
        live_paths.add(rp)
        if cache_hit(cache, rp, sz, mt, "pdf"):
            skipped += 1
        else:
            todo.append((p, sz, mt))

    log(f"Stage [pdfs]: {len(files)} total PDFs, {skipped} cached, {len(todo)} to extract (workers={workers})")

    # Map already-extracted content_hash -> existing pages so duplicate PDFs skip pdftotext
    hash_seen: dict[str, str] = {}
    for ch, sp in con.execute("SELECT content_hash, source_path FROM ingest_cache WHERE extractor='pdf' AND status='ok'"):
        hash_seen.setdefault(ch, sp)

    extracted = 0
    total_pages_indexed = 0
    scanned_pdfs = 0
    deduped = 0

    batch_items = []
    batch_cache = []
    batch_del_paths = []

    def flush():
        if not batch_items and not batch_cache and not batch_del_paths:
            return
        with con:
            if batch_del_paths:
                con.executemany("DELETE FROM items WHERE source = 'pdf' AND path = ?", batch_del_paths)
            if batch_items:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
            if batch_cache:
                con.executemany(UPSERT_CACHE_SQL, batch_cache)
        batch_del_paths.clear()
        batch_items.clear()
        batch_cache.clear()

    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
        for i, res in enumerate(ex.map(_extract_one_pdf, todo), start=1):
            rp = res["rp"]
            fn = os.path.basename(rp)
            bkt = bucket_for_path(rp)
            pages = res["pages"]
            total_pg = res["total_pages"]
            chash = res["chash"]
            sz = res["sz"]
            mt = res["mt"]
            batch_del_paths.append((rp,))
            if pages:
                for pno, txt in pages:
                    uri = f"pdf://{rp}#p{pno}"
                    title = f"{fn} (p.{pno}/{total_pg})" if total_pg else f"{fn} (p.{pno})"
                    meta = json.dumps({"page": pno, "pages": total_pg})
                    batch_items.append((uri, "pdf", bkt, title, txt, "", rp, chash, sz, int(mt), now, 0, meta))
                total_pages_indexed += len(pages)
            else:
                uri = f"pdf://{rp}#p0"
                meta = json.dumps({"scanned": True, "pages": total_pg, "status": res["status"]})
                batch_items.append((uri, "pdf", bkt, fn, "", "", rp, chash, sz, int(mt), now, 0, meta))
                scanned_pdfs += 1
            batch_cache.append((rp, chash, sz, mt, "pdf", max(1, len(pages)), "ok", now))
            extracted += 1
            if i % 50 == 0:
                flush()
                if i % 250 == 0:
                    log(f"  [pdfs] {i}/{len(todo)} extracted ({total_pages_indexed} pages, {scanned_pdfs} scanned)")

    flush()
    # Supersede removed PDFs
    stale = [(now, rid) for (rid, p) in con.execute("SELECT id, path FROM items WHERE source='pdf' AND superseded_at IS NULL") if p not in live_paths]
    if stale:
        with con:
            con.executemany("UPDATE items SET superseded_at = ? WHERE id = ?", stale)

    dt = time.time() - t0
    log(f"Stage [pdfs] done in {dt:.1f}s: {extracted} extracted, {total_pages_indexed} pages indexed, {scanned_pdfs} scanned/empty, {deduped} deduped")
    return {"total": len(files), "extracted": extracted, "pages": total_pages_indexed, "scanned": scanned_pdfs}


# ---------------------------------------------------------------------------
# Stage 3: Office / iWork / EPUB / RTF docs via stdlib zipfile/xml.etree
# ---------------------------------------------------------------------------
def extract_office_text(abs_p: str) -> str:
    ext = os.path.splitext(abs_p)[1].lower()
    if ext == ".rtf":
        try:
            return strip_rtf(open(abs_p, "rb").read(1024 * 1024), max_chars=64000)
        except OSError:
            return ""
    if ext in (".pages", ".key", ".numbers"):
        # iWork archives sometimes contain QuickLook/Preview.pdf or preview.pdf
        if zipfile.is_zipfile(abs_p):
            try:
                with zipfile.ZipFile(abs_p) as z:
                    for cand in ("QuickLook/Preview.pdf", "preview.pdf"):
                        if cand in z.namelist():
                            pdf_bytes = z.read(cand)
                            proc = subprocess.run(["/usr/bin/pdftotext", "-enc", "UTF-8", "-", "-"], input=pdf_bytes, capture_output=True, timeout=15)
                            if proc.returncode == 0 and proc.stdout:
                                return clean_text(proc.stdout.decode("utf-8", errors="replace"), max_chars=64000)
            except Exception:
                return ""
        return ""

    if not zipfile.is_zipfile(abs_p):
        return ""
    chunks: list[str] = []
    total_len = 0
    try:
        with zipfile.ZipFile(abs_p) as z:
            names = z.namelist()
            if ext == ".docx":
                targets = [n for n in names if n.startswith("word/") and n.endswith(".xml") and any(k in n for k in ("document", "header", "footer", "footnote"))]
            elif ext == ".pptx":
                targets = sorted(n for n in names if n.startswith("ppt/slides/slide") and n.endswith(".xml"))
            elif ext == ".xlsx":
                targets = [n for n in ("xl/sharedStrings.xml",) if n in names] + sorted(n for n in names if n.startswith("xl/worksheets/sheet") and n.endswith(".xml"))
            elif ext == ".epub":
                targets = sorted(n for n in names if n.lower().endswith((".xhtml", ".html", ".htm")))
            elif ext == ".odt":
                targets = [n for n in ("content.xml",) if n in names]
            else:
                targets = []

            for name in targets:
                try:
                    data = z.read(name)
                except Exception:
                    continue
                try:
                    root = ET.fromstring(data)
                    txt = " ".join(t.strip() for t in root.itertext() if t and t.strip())
                except Exception:
                    txt = strip_html(data.decode("utf-8", errors="replace"), max_chars=32000)
                txt = clean_text(txt, max_chars=48000)
                if txt:
                    chunks.append(txt)
                    total_len += len(txt)
                    if total_len >= 120000:
                        break
    except Exception:
        return ""
    return "\n\n".join(chunks)


def chunk_text(text: str, chunk_size: int = 20000) -> list[str]:
    if len(text) <= chunk_size:
        return [text]
    out = []
    i = 0
    while i < len(text):
        end = min(len(text), i + chunk_size)
        if end < len(text):
            nl = text.rfind("\n", i + chunk_size // 2, end)
            if nl > i:
                end = nl
        out.append(text[i:end].strip())
        i = end
    return [c for c in out if c]


def stage_office(con: sqlite3.Connection) -> dict:
    t0 = time.time()
    now = int(t0)
    files = [(sz, mt, p) for sz, mt, p in load_tsv_files() if os.path.splitext(p)[1].lower() in OFFICE_EXTS and os.path.isfile(p)]
    cache = load_cache(con, "office")
    todo = []
    skipped = 0
    for sz, mt, p in files:
        rp = rel_path(p)
        if cache_hit(cache, rp, sz, mt, "office"):
            skipped += 1
        else:
            todo.append((sz, mt, p))

    log(f"Stage [office]: {len(files)} total docs, {skipped} cached, {len(todo)} to extract")
    extracted = 0
    chunks_indexed = 0
    batch_items = []
    batch_cache = []

    for i, (sz, mt, abs_p) in enumerate(todo, start=1):
        rp = rel_path(abs_p)
        fn = os.path.basename(rp)
        ext = os.path.splitext(fn)[1].lower().lstrip(".")
        chash = fast_file_hash(abs_p, sz)
        txt = extract_office_text(abs_p)
        parts = chunk_text(txt, 24000) if txt else [""]
        for idx, part in enumerate(parts, start=1):
            uri = f"file://{rp}" if idx == 1 else f"file://{rp}#c{idx}"
            title = fn if len(parts) == 1 else f"{fn} (part {idx}/{len(parts)})"
            meta = json.dumps({"ext": ext, "bucket": bucket_for_path(rp), "chunk": idx, "chunks": len(parts)})
            batch_items.append((uri, "file", f"office:{ext}", title, part, "", rp, chash, sz, int(mt), now, 0, meta))
        batch_cache.append((rp, chash, sz, mt, "office", len(parts), "ok", now))
        extracted += 1
        chunks_indexed += len(parts)
        if i % 100 == 0:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)
            batch_items.clear()
            batch_cache.clear()

    if batch_items or batch_cache:
        with con:
            con.executemany(UPSERT_ITEM_SQL, batch_items)
            con.executemany(UPSERT_CACHE_SQL, batch_cache)

    dt = time.time() - t0
    log(f"Stage [office] done in {dt:.1f}s: {extracted} extracted, {chunks_indexed} chunks")
    return {"total": len(files), "extracted": extracted, "chunks": chunks_indexed}


# ---------------------------------------------------------------------------
# Stage 4: Notes (Google Keep JSONs + Apple Notes Export)
# ---------------------------------------------------------------------------
def stage_notes(con: sqlite3.Connection) -> dict:
    t0 = time.time()
    now = int(t0)
    cache = load_cache(con, "note")
    batch_items = []
    batch_cache = []
    keep_count = 0
    export_count = 0

    # 1. Google Keep JSONs
    keep_dir = HOME / "Mac-Live/Documents/06_Memory/Notes/Google-Keep"
    if keep_dir.is_dir():
        for root, _, files in os.walk(keep_dir):
            for fn in files:
                if not fn.endswith(".json") or fn.startswith("._"):
                    continue
                abs_p = os.path.join(root, fn)
                try:
                    st = os.stat(abs_p)
                except OSError:
                    continue
                rp = rel_path(abs_p)
                if cache_hit(cache, rp, st.st_size, st.st_mtime, "note"):
                    continue
                try:
                    d = json.load(open(abs_p, "r", encoding="utf-8", errors="replace"))
                except Exception:
                    continue
                if d.get("isTrashed"):
                    batch_cache.append((rp, "trashed", st.st_size, st.st_mtime, "note", 0, "ok", now))
                    continue
                title = (d.get("title") or Path(fn).stem).strip()
                parts = []
                if d.get("textContent"):
                    parts.append(d["textContent"])
                if d.get("listContent"):
                    for li in d["listContent"]:
                        mark = "[x]" if li.get("isChecked") else "[ ]"
                        parts.append(f"{mark} {li.get('text', '')}")
                if d.get("annotations"):
                    for ann in d["annotations"]:
                        if ann.get("title") or ann.get("url"):
                            parts.append(f"{ann.get('title','')} {ann.get('url','')}".strip())
                body = clean_text("\n".join(parts), max_chars=32000)
                ts_usec = d.get("userEditedTimestampUsec") or d.get("createdTimestampUsec")
                ev_ts = int(ts_usec / 1_000_000) if ts_usec else int(st.st_mtime)
                labels = [lb.get("name", "") for lb in d.get("labels", []) if isinstance(lb, dict)]
                uri = f"note://keep/{hashlib.sha1(rp.encode()).hexdigest()[:14]}"
                meta = json.dumps({"labels": labels, "archived": bool(d.get("isArchived")), "pinned": bool(d.get("isPinned"))})
                batch_items.append((uri, "note", "google_keep", title, body, "", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, ev_ts, now, 0, meta))
                batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "note", 1, "ok", now))
                keep_count += 1

    # 2. Apple Notes Export .txt (archived snapshot; live Mac notes use note://apple/<id>)
    exp_dir = HOME / "Mac-Live/Documents/06_Memory/Notes/Apple-Notes-Export"
    if exp_dir.is_dir():
        for root, _, files in os.walk(exp_dir):
            if "Recently Deleted" in root:
                continue
            for fn in files:
                if not fn.endswith(".txt") or fn.startswith("._"):
                    continue
                abs_p = os.path.join(root, fn)
                try:
                    st = os.stat(abs_p)
                except OSError:
                    continue
                rp = rel_path(abs_p)
                if cache_hit(cache, rp, st.st_size, st.st_mtime, "note"):
                    continue
                try:
                    txt = clean_text(open(abs_p, "r", encoding="utf-8", errors="replace").read(64000), max_chars=32000)
                except OSError:
                    continue
                title = Path(fn).stem
                uri = f"note://export/{hashlib.sha1(rp.encode()).hexdigest()[:14]}"
                batch_items.append((uri, "note", "apple_notes_export", title, txt, "", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, int(st.st_mtime), now, 0, "{}"))
                batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "note", 1, "ok", now))
                export_count += 1

    if batch_items or batch_cache:
        with con:
            con.executemany(UPSERT_ITEM_SQL, batch_items)
            con.executemany(UPSERT_CACHE_SQL, batch_cache)

    dt = time.time() - t0
    log(f"Stage [notes] done in {dt:.1f}s: {keep_count} Google Keep, {export_count} Apple Notes export")
    return {"keep": keep_count, "export": export_count}


# ---------------------------------------------------------------------------
# Stage 5: Mail (7 Gmail .mbox = 5.71 GB streaming + 1,492 Apple Mail .eml)
# ---------------------------------------------------------------------------
def decode_header_str(val) -> str:
    if not val:
        return ""
    try:
        return str(val).replace("\r", " ").replace("\n", " ").strip()
    except Exception:
        return ""


def parse_email_date(date_val) -> int | None:
    if not date_val:
        return None
    try:
        dt = email.utils.parsedate_to_datetime(str(date_val))
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=datetime.timezone.utc)
        return int(dt.timestamp())
    except Exception:
        return None


def extract_email_body(msg: email.message.Message, max_chars: int = 16000) -> str:
    plain_parts = []
    html_parts = []
    if msg.is_multipart():
        for part in msg.walk():
            ctype = (part.get_content_type() or "").lower()
            cdisp = (part.get_content_disposition() or "").lower()
            if cdisp == "attachment":
                continue
            if ctype not in ("text/plain", "text/html"):
                continue
            try:
                payload = part.get_payload(decode=True)
                if not payload:
                    continue
                charset = part.get_content_charset() or "utf-8"
                text = payload.decode(charset, errors="replace")
            except Exception:
                continue
            if ctype == "text/plain":
                plain_parts.append(text)
            elif not plain_parts:
                html_parts.append(text)
    else:
        ctype = (msg.get_content_type() or "").lower()
        try:
            payload = msg.get_payload(decode=True)
            if payload:
                charset = msg.get_content_charset() or "utf-8"
                text = payload.decode(charset, errors="replace")
                if ctype == "text/html":
                    html_parts.append(text)
                else:
                    plain_parts.append(text)
        except Exception:
            pass

    if plain_parts:
        return clean_text("\n".join(plain_parts), max_chars=max_chars)
    if html_parts:
        return strip_html("\n".join(html_parts), max_chars=max_chars)
    return ""


def stream_mbox(abs_p: str, account: str, con: sqlite3.Connection, now: int) -> tuple[int, int]:
    """Stream .mbox line-by-line, skipping huge binary attachments, recording byte offsets."""
    rp = rel_path(abs_p)
    indexed = 0
    skipped_spam = 0
    batch = []
    MAX_MSG_BYTES = 1_500_000  # 1.5 MB cap per raw email (drops huge base64 attachments!)

    def process_raw(raw_bytes: bytes, offset: int, length: int):
        nonlocal indexed, skipped_spam
        if not raw_bytes:
            return
        try:
            msg = email.message_from_bytes(raw_bytes, policy=email.policy.default)
        except Exception:
            return
        labels = decode_header_str(msg.get("X-Gmail-Labels", ""))
        if "Spam" in labels.split(","):
            skipped_spam += 1
            return
        subj = decode_header_str(msg.get("Subject", ""))[:300] or "(no subject)"
        sender = decode_header_str(msg.get("From", ""))[:200]
        to_hdr = decode_header_str(msg.get("To", ""))[:200]
        msgid = decode_header_str(msg.get("Message-ID", ""))
        ev_ts = parse_email_date(msg.get("Date"))
        body = extract_email_body(msg, max_chars=12000)

        # Deduplicate across overlapping Takeouts (e.g., aryan@dafdef.com & aryan@dafdef.com-20261113)
        acct_base = re.sub(r"-\d{8}$", "", account)
        uid_seed = f"{acct_base}:{msgid}" if msgid else f"{acct_base}:{rp}:{offset}"
        uid = hashlib.sha1(uid_seed.encode("utf-8", errors="replace")).hexdigest()[:16]
        uri = f"mail://{acct_base}/{uid}"
        meta = json.dumps({"offset": offset, "length": length, "to": to_hdr, "labels": labels, "msgid": msgid[:120]})
        batch.append((uri, "mail", f"gmail:{acct_base}", subj, body, sender, rp, uid, length, ev_ts, now, 0, meta))
        indexed += 1
        if len(batch) >= 500:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch)
            batch.clear()

    with open(abs_p, "rb") as f:
        cur_offset = 0
        cur_len = 0
        buf = bytearray()
        in_msg = False
        while True:
            pos = f.tell()
            line = f.readline()
            if not line:
                if in_msg and buf:
                    process_raw(bytes(buf), cur_offset, cur_len)
                break
            if line.startswith(b"From ") and (not in_msg or b"@" in line or b"20" in line or b"19" in line or b"xxx" in line):
                if in_msg and buf:
                    process_raw(bytes(buf), cur_offset, cur_len)
                cur_offset = pos
                cur_len = len(line)
                buf = bytearray()
                in_msg = True
                continue
            if in_msg:
                cur_len += len(line)
                if len(buf) < MAX_MSG_BYTES:
                    buf.extend(line)

    if batch:
        with con:
            con.executemany(UPSERT_ITEM_SQL, batch)
    return indexed, skipped_spam


def stage_mail(con: sqlite3.Connection) -> dict:
    t0 = time.time()
    now = int(t0)
    cache = load_cache(con, "mail")
    mbox_total = 0
    eml_total = 0
    spam_skipped = 0

    # 1. Gmail .mbox files
    mail_root = HOME / "Mac-Live/Documents/06_Memory/Mail"
    if mail_root.is_dir():
        mboxes = sorted(p for p in mail_root.rglob("*.mbox") if not p.name.startswith("._") and p.is_file())
        # Process smaller/older first, newer Takeouts last so newer overwrites cleanly
        for mp in mboxes:
            st = mp.stat()
            rp = rel_path(str(mp))
            account = mp.parent.name
            if cache_hit(cache, rp, st.st_size, st.st_mtime, "mail"):
                log(f"  [mail] cached mbox: {account} ({st.st_size/1e6:.1f} MB)")
                continue
            log(f"  [mail] streaming mbox: {account} ({st.st_size/1e6:.1f} MB)...")
            mt0 = time.time()
            chash = fast_file_hash(str(mp), st.st_size)
            cnt, spm = stream_mbox(str(mp), account, con, now)
            with con:
                con.execute(UPSERT_CACHE_SQL, (rp, chash, st.st_size, st.st_mtime, "mail", cnt, "ok", now))
            mbox_total += cnt
            spam_skipped += spm
            log(f"    -> {cnt} msgs indexed ({spm} spam skipped) in {time.time()-mt0:.1f}s")

        # 2. Apple Mail .eml files
        emls = [p for p in mail_root.rglob("*.eml") if not p.name.startswith("._") and p.is_file()]
        todo_emls = []
        for ep in emls:
            st = ep.stat()
            rp = rel_path(str(ep))
            if not cache_hit(cache, rp, st.st_size, st.st_mtime, "mail"):
                todo_emls.append((ep, st, rp))
        log(f"  [mail] .eml files: {len(emls)} total, {len(todo_emls)} to extract")
        batch_items = []
        batch_cache = []
        for idx, (ep, st, rp) in enumerate(todo_emls, start=1):
            try:
                raw = open(ep, "rb").read(1_500_000)
                msg = email.message_from_bytes(raw, policy=email.policy.default)
                subj = decode_header_str(msg.get("Subject", ""))[:300] or ep.stem
                sender = decode_header_str(msg.get("From", ""))[:200]
                to_hdr = decode_header_str(msg.get("To", ""))[:200]
                ev_ts = parse_email_date(msg.get("Date")) or int(st.st_mtime)
                body = extract_email_body(msg, max_chars=12000)
                uid = hashlib.sha1(rp.encode()).hexdigest()[:16]
                folder = ep.parent.name
                uri = f"mail://apple-mail/{uid}"
                meta = json.dumps({"folder": folder, "to": to_hdr})
                batch_items.append((uri, "mail", f"apple_mail:{folder}", subj, body, sender, rp, uid, st.st_size, ev_ts, now, 0, meta))
                batch_cache.append((rp, uid, st.st_size, st.st_mtime, "mail", 1, "ok", now))
                eml_total += 1
            except Exception:
                pass
            if idx % 250 == 0:
                with con:
                    con.executemany(UPSERT_ITEM_SQL, batch_items)
                    con.executemany(UPSERT_CACHE_SQL, batch_cache)
                batch_items.clear()
                batch_cache.clear()
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    dt = time.time() - t0
    log(f"Stage [mail] done in {dt:.1f}s: {mbox_total} mbox msgs ({spam_skipped} spam skipped), {eml_total} .eml msgs")
    return {"mbox": mbox_total, "eml": eml_total, "spam_skipped": spam_skipped}


# ---------------------------------------------------------------------------
# Stage 6: Archived AI Chats + Google Chat + ~/.entity/Conversations
# ---------------------------------------------------------------------------
def stream_json_array(filepath: str):
    """Stream top-level JSON objects from a giant JSON array (e.g., 943 MB conversations.json) in constant RAM."""
    dec = json.JSONDecoder()
    buf = ""
    started = False
    with open(filepath, "r", encoding="utf-8", errors="replace") as f:
        while True:
            chunk = f.read(4 * 1024 * 1024)
            if not chunk and not buf:
                break
            buf += chunk
            pos = 0
            n = len(buf)
            if not started:
                while pos < n and buf[pos] in " \t\r\n":
                    pos += 1
                if pos < n and buf[pos] == "[":
                    pos += 1
                    started = True
                elif not chunk:
                    break
            while started:
                while pos < n and buf[pos] in " \t\r\n,":
                    pos += 1
                if pos >= n:
                    buf = ""
                    break
                if buf[pos] == "]":
                    return
                try:
                    obj, end = dec.raw_decode(buf, pos)
                    yield obj
                    pos = end
                except json.JSONDecodeError:
                    buf = buf[pos:]
                    break
            if not chunk:
                break


def extract_chatgpt_conv(conv: dict) -> tuple[str, str, int | None, str]:
    cid = str(conv.get("id") or conv.get("conversation_id") or "")
    title = (conv.get("title") or "(untitled ChatGPT)").strip()
    ts = conv.get("update_time") or conv.get("create_time")
    ev_ts = int(ts) if isinstance(ts, (int, float)) and ts > 0 else None
    mapping = conv.get("mapping") or {}
    msgs = []
    for node in mapping.values():
        if not isinstance(node, dict):
            continue
        m = node.get("message")
        if not isinstance(m, dict):
            continue
        role = (m.get("author") or {}).get("role", "")
        if role not in ("user", "assistant"):
            continue
        meta = m.get("metadata") or {}
        if meta.get("is_visually_hidden_from_conversation"):
            continue
        content = m.get("content") or {}
        parts = content.get("parts") or []
        texts = [p for p in parts if isinstance(p, str) and p.strip()]
        if not texts:
            continue
        ct = m.get("create_time") or 0
        msgs.append((ct if isinstance(ct, (int, float)) else 0, role, "\n".join(texts)))
    msgs.sort(key=lambda x: x[0])
    lines = [f"[{r}] {t}" for _, r, t in msgs]
    body = clean_text("\n\n".join(lines), max_chars=240000)
    if not cid:
        cid = hashlib.sha1(f"{title}:{ev_ts}:{body[:120]}".encode()).hexdigest()[:16]
    return cid, title, ev_ts, body


def parse_iso_ts(val) -> int | None:
    if not val:
        return None
    if isinstance(val, (int, float)):
        return int(val / 1000) if val > 1e12 else int(val)
    try:
        s = str(val).replace("Z", "+00:00")
        return int(datetime.datetime.fromisoformat(s).timestamp())
    except Exception:
        return None


def extract_text_from_content_blocks(content) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        out = []
        for item in content:
            if isinstance(item, str):
                out.append(item)
            elif isinstance(item, dict):
                t = item.get("type", "")
                if t in ("text", "input_text", "output_text"):
                    txt = item.get("text") or ""
                    if txt and "<recommended_plugins>" not in txt[:200]:
                        out.append(txt)
        return "\n".join(out)
    return ""


def stage_chats(con: sqlite3.Connection) -> dict:
    t0 = time.time()
    now = int(t0)
    cache = load_cache(con, "chat")
    counts = {"chatgpt_shared": 0, "codex": 0, "claude": 0, "gemini": 0, "gchat": 0, "conversations": 0}

    # 1. ChatGPT shared archive (943 MB streaming, shared=1!)
    cg_path = HOME / "Mac-Live/Documents/06_Memory/AI-Chats/_Shared-Account-Unfiltered/zoramehmichatgptdataexport/conversations.json"
    if cg_path.is_file():
        st = cg_path.stat()
        rp = rel_path(str(cg_path))
        if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
            log("  [chats] cached ChatGPT conversations.json")
        else:
            log(f"  [chats] streaming ChatGPT conversations.json ({st.st_size/1e6:.1f} MB, shared=1)...")
            ct0 = time.time()
            chash = fast_file_hash(str(cg_path), st.st_size)
            batch = []
            conv_n = 0
            chunk_n = 0
            for conv in stream_json_array(str(cg_path)):
                if not isinstance(conv, dict):
                    continue
                cid, title, ev_ts, body = extract_chatgpt_conv(conv)
                if not body and not title:
                    continue
                parts = chunk_text(body, 20000) if body else [""]
                for idx, part in enumerate(parts, start=1):
                    uri = f"chat://chatgpt/{cid}" if idx == 1 else f"chat://chatgpt/{cid}#c{idx}"
                    t_label = title if len(parts) == 1 else f"{title} (part {idx}/{len(parts)})"
                    meta = json.dumps({"conv_id": cid, "chunk": idx, "chunks": len(parts), "shared_warning": "Shared ChatGPT export"})
                    batch.append((uri, "chat", "chatgpt_shared", t_label, part, "chatgpt", rp, chash, len(part), ev_ts, now, 1, meta))
                    chunk_n += 1
                conv_n += 1
                if len(batch) >= 500:
                    with con:
                        con.executemany(UPSERT_ITEM_SQL, batch)
                    batch.clear()
                    if conv_n % 2000 == 0:
                        log(f"    [chatgpt] {conv_n} convs ({chunk_n} chunks)...")
            if batch:
                with con:
                    con.executemany(UPSERT_ITEM_SQL, batch)
            with con:
                con.execute(UPSERT_CACHE_SQL, (rp, chash, st.st_size, st.st_mtime, "chat", chunk_n, "ok", now))
            counts["chatgpt_shared"] = conv_n
            log(f"    -> ChatGPT: {conv_n} convs ({chunk_n} chunks) in {time.time()-ct0:.1f}s")

    # 2. Codex-20261129 (.jsonl.zst + .jsonl)
    codex_dir = HOME / "Mac-Live/Documents/06_Memory/AI-Chats/Codex-20261129"
    if codex_dir.is_dir():
        cfiles = sorted(p for p in codex_dir.rglob("*") if p.is_file() and (p.name.endswith(".jsonl.zst") or p.name.endswith(".jsonl")) and not p.name.startswith("._"))
        batch_items = []
        batch_cache = []
        for fp in cfiles:
            st = fp.stat()
            rp = rel_path(str(fp))
            if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
                continue
            sid = fp.stem.replace(".jsonl", "")
            cwd = ""
            ev_ts = int(st.st_mtime)
            lines_out = []
            try:
                if fp.name.endswith(".zst"):
                    proc = subprocess.Popen(["/usr/bin/zstd", "-dc", str(fp)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, errors="replace")
                    stream = proc.stdout
                else:
                    proc = None
                    stream = open(fp, "r", encoding="utf-8", errors="replace")
                for line in stream:
                    if not line.strip():
                        continue
                    try:
                        o = json.loads(line)
                    except Exception:
                        continue
                    typ = o.get("type")
                    ts_i = parse_iso_ts(o.get("timestamp"))
                    if ts_i:
                        ev_ts = ts_i
                    pl = o.get("payload")
                    if typ == "session_meta" and isinstance(pl, dict):
                        sid = str(pl.get("id") or pl.get("session_id") or sid)
                        cwd = str(pl.get("cwd") or "")
                    elif typ == "response_item" and isinstance(pl, dict):
                        role = pl.get("role")
                        if role in ("user", "assistant"):
                            txt = extract_text_from_content_blocks(pl.get("content"))
                            if txt.strip():
                                lines_out.append(f"[{role}] {txt.strip()}")
                if proc:
                    proc.stdout.close()
                    proc.wait(timeout=10)
                else:
                    stream.close()
            except Exception:
                continue
            body = clean_text("\n\n".join(lines_out), max_chars=160000)
            if body:
                first_user = next((l[7:150] for l in lines_out if l.startswith("[user] ")), sid)
                title = f"{Path(cwd).name}: {first_user}" if cwd else first_user
                parts = chunk_text(body, 20000)
                for idx, part in enumerate(parts, start=1):
                    uri = f"chat://codex/{sid}" if idx == 1 else f"chat://codex/{sid}#c{idx}"
                    meta = json.dumps({"cwd": cwd, "chunk": idx, "chunks": len(parts)})
                    batch_items.append((uri, "chat", "codex_archive", title[:220], part, "codex", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, ev_ts, now, 0, meta))
                counts["codex"] += 1
            batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "chat", 1, "ok", now))
            if len(batch_items) >= 200:
                with con:
                    con.executemany(UPSERT_ITEM_SQL, batch_items)
                    con.executemany(UPSERT_CACHE_SQL, batch_cache)
                batch_items.clear()
                batch_cache.clear()
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    # 3. Claude Conversation Archive (.jsonl) + Mac-Downloads-Misc claude-chats-*.json
    claude_dir = HOME / "Mac-Live/Documents/06_Memory/AI-Chats/Claude Conversation Archive"
    if claude_dir.is_dir():
        jfiles = [p for p in claude_dir.rglob("*.jsonl") if p.is_file() and p.name != "history.jsonl" and not p.name.startswith("._")]
        batch_items = []
        batch_cache = []
        for fp in jfiles:
            st = fp.stat()
            rp = rel_path(str(fp))
            if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
                continue
            sid = fp.stem
            ev_ts = int(st.st_mtime)
            lines_out = []
            try:
                with open(fp, "r", encoding="utf-8", errors="replace") as fh:
                    for line in fh:
                        if not line.strip():
                            continue
                        try:
                            o = json.loads(line)
                        except Exception:
                            continue
                        typ = o.get("type")
                        if typ not in ("user", "assistant"):
                            continue
                        ts_i = parse_iso_ts(o.get("timestamp"))
                        if ts_i:
                            ev_ts = ts_i
                        msg = o.get("message")
                        if isinstance(msg, dict):
                            txt = extract_text_from_content_blocks(msg.get("content"))
                            if txt.strip():
                                lines_out.append(f"[{typ}] {txt.strip()}")
            except Exception:
                continue
            body = clean_text("\n\n".join(lines_out), max_chars=160000)
            if body:
                first_user = next((l[7:150] for l in lines_out if l.startswith("[user] ")), sid)
                proj = fp.parent.name.replace("-Users-shunyaekam-Documents-", "")[:40]
                title = f"{proj}: {first_user}" if proj and proj != "-" else first_user
                parts = chunk_text(body, 20000)
                for idx, part in enumerate(parts, start=1):
                    uri = f"chat://claude/{sid}" if idx == 1 else f"chat://claude/{sid}#c{idx}"
                    meta = json.dumps({"project": proj, "chunk": idx, "chunks": len(parts)})
                    batch_items.append((uri, "chat", "claude_archive", title[:220], part, "claude", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, ev_ts, now, 0, meta))
                counts["claude"] += 1
            batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "chat", 1, "ok", now))
            if len(batch_items) >= 250:
                with con:
                    con.executemany(UPSERT_ITEM_SQL, batch_items)
                    con.executemany(UPSERT_CACHE_SQL, batch_cache)
                batch_items.clear()
                batch_cache.clear()
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    # Claude web export JSON if present (either in AI-Chats or legacy Downloads-Misc)
    claude_web_files = list((HOME / "Mac-Live/Documents/06_Memory/AI-Chats").rglob("claude-chats-*.json")) + list(
        (HOME / "Mac-Live/Documents/06_Memory/Devices/Mac-Downloads-Misc").glob("claude-chats-*.json")
    )
    for cj in claude_web_files:
        st = cj.stat()
        rp = rel_path(str(cj))
        if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
            continue
        try:
            arr = json.load(open(cj, "r", encoding="utf-8", errors="replace"))
            batch = []
            for conv in arr:
                cid = str(conv.get("id") or hashlib.sha1(str(conv.get("title")).encode()).hexdigest()[:14])
                title = (conv.get("title") or "(untitled Claude)").strip()
                ev_ts = parse_iso_ts(conv.get("updated_at") or conv.get("created_at"))
                msgs = [f"[{m.get('sender','?')}] {m.get('text','')}" for m in (conv.get("messages") or []) if m.get("text")]
                body = clean_text("\n\n".join(msgs), max_chars=120000)
                if body:
                    batch.append((f"chat://claude-web/{cid}", "chat", "claude_web", title[:220], body, "claude", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", len(body), ev_ts, now, 0, "{}"))
                    counts["claude"] += 1
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch)
                con.execute(UPSERT_CACHE_SQL, (rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "chat", len(batch), "ok", now))
        except Exception:
            pass

    # 4. Gemini Workspace chat exports
    gem_dir = HOME / "Mac-Live/Documents/06_Memory/AI-Chats/Gemini"
    if gem_dir.is_dir():
        batch_items = []
        batch_cache = []
        for fp in gem_dir.rglob("*.txt"):
            if not fp.is_file() or fp.name.startswith("._"):
                continue
            st = fp.stat()
            rp = rel_path(str(fp))
            if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
                continue
            body = clean_text(open(fp, "r", encoding="utf-8", errors="replace").read(128000), max_chars=64000)
            if body:
                uid = hashlib.sha1(rp.encode()).hexdigest()[:14]
                batch_items.append((f"chat://gemini/{uid}", "chat", "gemini_archive", fp.stem, body, "gemini", rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, int(st.st_mtime), now, 0, "{}"))
                counts["gemini"] += 1
            batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "chat", 1, "ok", now))
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    # 5. Google Chat messages.json (39 rooms/DMs)
    gchat_dir = HOME / "Mac-Live/Documents/06_Memory/Messages/Google-Chat"
    if gchat_dir.is_dir():
        batch_items = []
        batch_cache = []
        for fp in gchat_dir.rglob("messages.json"):
            st = fp.stat()
            rp = rel_path(str(fp))
            if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
                continue
            try:
                d = json.load(open(fp, "r", encoding="utf-8", errors="replace"))
            except Exception:
                continue
            msgs = d.get("messages") or []
            room = fp.parent.name
            account = fp.parent.parent.parent.name if fp.parent.parent.name == "Groups" else fp.parent.parent.name
            # Try group_info.json for nicer room name
            gi = fp.parent / "group_info.json"
            members = []
            if gi.is_file():
                try:
                    gid = json.load(open(gi, "r", encoding="utf-8", errors="replace"))
                    if gid.get("name"):
                        room = gid["name"]
                    members = [m.get("name") or m.get("email", "") for m in (gid.get("members") or [])]
                except Exception:
                    pass
            # Group into blocks of 40 messages for rich context
            room_hash = hashlib.sha1(rp.encode()).hexdigest()[:12]
            block = []
            block_idx = 0
            last_ts = int(st.st_mtime)
            for m in msgs:
                txt = (m.get("text") or "").strip()
                if not txt:
                    continue
                who = (m.get("creator") or {}).get("name") or (m.get("creator") or {}).get("email") or "?"
                dt_s = (m.get("created_date") or "").replace("\u202f", " ")
                block.append(f"{who} ({dt_s}): {txt}")
                if len(block) >= 40:
                    block_idx += 1
                    uri = f"chat://gchat/{room_hash}#c{block_idx}"
                    title = f"Google Chat: {room} ({', '.join(members[:4])})" if members else f"Google Chat: {room}"
                    body = clean_text("\n".join(block), max_chars=24000)
                    batch_items.append((uri, "chat", f"gchat:{account}", title[:220], body, ", ".join(members[:5]), rp, room_hash, len(body), last_ts, now, 0, json.dumps({"room": room, "chunk": block_idx})))
                    block.clear()
                    counts["gchat"] += 1
            if block:
                block_idx += 1
                uri = f"chat://gchat/{room_hash}#c{block_idx}"
                title = f"Google Chat: {room} ({', '.join(members[:4])})" if members else f"Google Chat: {room}"
                body = clean_text("\n".join(block), max_chars=24000)
                batch_items.append((uri, "chat", f"gchat:{account}", title[:220], body, ", ".join(members[:5]), rp, room_hash, len(body), last_ts, now, 0, json.dumps({"room": room, "chunk": block_idx})))
                counts["gchat"] += 1
            batch_cache.append((rp, room_hash, st.st_size, st.st_mtime, "chat", block_idx, "ok", now))
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    # 6. ~/.entity/Conversations (Conversations + Prompt logs — skip automated Background noise)
    conv_root = ENTITY_DIR / "Conversations"
    if conv_root.is_dir():
        batch_items = []
        batch_cache = []
        for sub_name in ("Conversations", "Prompt logs"):
            sd = conv_root / sub_name
            if not sd.is_dir():
                continue
            for fp in sd.rglob("*.txt"):
                if not fp.is_file() or fp.name.startswith("._"):
                    continue
                st = fp.stat()
                rp = rel_path(str(fp))
                if cache_hit(cache, rp, st.st_size, st.st_mtime, "chat"):
                    continue
                body = clean_text(open(fp, "r", encoding="utf-8", errors="replace").read(128000), max_chars=32000)
                if body:
                    uid = hashlib.sha1(rp.encode()).hexdigest()[:14]
                    title = fp.stem
                    batch_items.append((f"chat://entity-conv/{uid}", "chat", "entity_conversations", title[:220], body, fp.parent.parent.name, rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, int(st.st_mtime), now, 0, "{}"))
                    counts["conversations"] += 1
                batch_cache.append((rp, f"stat:{st.st_size}:{int(st.st_mtime)}", st.st_size, st.st_mtime, "chat", 1, "ok", now))
                if len(batch_items) >= 250:
                    with con:
                        con.executemany(UPSERT_ITEM_SQL, batch_items)
                        con.executemany(UPSERT_CACHE_SQL, batch_cache)
                    batch_items.clear()
                    batch_cache.clear()
        if batch_items or batch_cache:
            with con:
                con.executemany(UPSERT_ITEM_SQL, batch_items)
                con.executemany(UPSERT_CACHE_SQL, batch_cache)

    dt = time.time() - t0
    log(f"Stage [chats] done in {dt:.1f}s: {counts}")
    return counts


def optimize_db(con: sqlite3.Connection) -> None:
    t0 = time.time()
    log("Optimizing FTS5 index & SQLite stats...")
    with con:
        con.execute("INSERT INTO items_fts(items_fts) VALUES('optimize')")
        con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('last_indexed_at', ?)", (str(int(time.time())),))
    con.execute("PRAGMA optimize")
    con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    log(f"Optimize done in {time.time()-t0:.1f}s")


def print_stats(con: sqlite3.Connection) -> None:
    print(f"DB: {DB_PATH} ({DB_PATH.stat().st_size / 1e6:.1f} MB)" if DB_PATH.is_file() else "DB missing")
    total = con.execute("SELECT count(*) FROM items WHERE superseded_at IS NULL").fetchone()[0]
    sup = con.execute("SELECT count(*) FROM items WHERE superseded_at IS NOT NULL").fetchone()[0]
    print(f"Active items: {total:,}  |  Superseded: {sup:,}")
    print("\nBy source (active):")
    for src, cnt, sh in con.execute(
        "SELECT source, count(*), sum(shared) FROM items WHERE superseded_at IS NULL GROUP BY source ORDER BY count(*) DESC"
    ):
        print(f"  {src:<10} {cnt:>9,}  (shared={sh or 0:,})")
    print("\nTop subsources:")
    for src, sub, cnt in con.execute(
        "SELECT source, subsource, count(*) FROM items WHERE superseded_at IS NULL GROUP BY source, subsource ORDER BY count(*) DESC LIMIT 25"
    ):
        print(f"  {src:<8} {sub:<28} {cnt:>9,}")
    print("\nIngest cache:")
    for ext, cnt in con.execute("SELECT extractor, count(*) FROM ingest_cache GROUP BY extractor ORDER BY count(*) DESC"):
        print(f"  {ext:<12} {cnt:>9,}")


def main() -> None:
    ap = argparse.ArgumentParser(description="Backdesk hash-cached symbolic recall indexer")
    ap.add_argument("--stage", default="all", help="Comma-separated: all | scan,pdfs,office,notes,chats,mail,optimize")
    ap.add_argument("--workers", type=int, default=2, help="PDF worker threads (default: 2 for gentle Backdesk load)")
    ap.add_argument("--stats", action="store_true", help="Show index stats and exit")
    args = ap.parse_args()

    con = open_db()
    if args.stats:
        print_stats(con)
        return

    stages = [s.strip().lower() for s in args.stage.split(",") if s.strip()]
    if "all" in stages:
        stages = ["scan", "notes", "office", "pdfs", "chats", "mail", "optimize"]

    summary = {}
    for st in stages:
        if st == "scan":
            summary["scan"] = stage_scan(con)
        elif st == "notes":
            summary["notes"] = stage_notes(con)
        elif st == "office":
            summary["office"] = stage_office(con)
        elif st == "pdfs":
            summary["pdfs"] = stage_pdfs(con, workers=args.workers)
        elif st == "chats":
            summary["chats"] = stage_chats(con)
        elif st == "mail":
            summary["mail"] = stage_mail(con)
        elif st == "optimize":
            optimize_db(con)
        else:
            log(f"Unknown stage: {st}")

    print_stats(con)
    con.close()


if __name__ == "__main__":
    main()
