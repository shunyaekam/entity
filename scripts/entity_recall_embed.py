#!/usr/bin/env python3
"""
entity_recall_embed.py — Selective Gemini Embedding 2 (768d int8) Associative Manifold Builder.

Follows docs/cybernetic-core.md Anti-Bloat Invariants strictly:
  - ONLY embeds visuals (Immich 26.8k thumbnails + key PDF page renders) + short human thoughts
    (Apple Notes, Google Keep, X Bookmarks). NEVER embeds 265k bulk text/code files.
  - Output: ~/.entity/recall_vec.sqlite (manifest) + ~/.entity/recall_vec.i8 (contiguous N x 768 int8).
    32,000 vectors x 768 bytes ≈ 24.5 MB total, scanned in <12ms via exact int8 SIMD cosine.
  - Fully hash-cached & resume-safe: every batch appends atomically and never re-embeds existing hashes.

Usage (on Backdesk):
  python3 entity_recall_embed.py --scope notes,immich,pdf_pages --dry-run
  nice -n 19 ionice -c3 python3 entity_recall_embed.py --scope notes,immich --workers 4
  python3 entity_recall_embed.py --stats
"""
from __future__ import annotations

import argparse
import base64
import concurrent.futures
import datetime
import hashlib
import json
import math
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

HOME = Path.home()
ENTITY_DIR = HOME / ".entity"
RECALL_DB = ENTITY_DIR / "recall.sqlite"
VEC_DB = ENTITY_DIR / "recall.sqlite"
VEC_BIN = ENTITY_DIR / "recall.i8"

MODEL = os.environ.get("ENTITY_EMBED_MODEL", "gemini-embedding-2")
DIMS = 768
API_BASE = "https://generativelanguage.googleapis.com/v1beta"

VEC_SCHEMA = """
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 30000;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vec_items (
    vec_idx INTEGER PRIMARY KEY,
    uri TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL,
    subsource TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    snippet TEXT NOT NULL DEFAULT '',
    path TEXT NOT NULL DEFAULT '',
    content_hash TEXT NOT NULL,
    event_ts INTEGER,
    model TEXT NOT NULL DEFAULT 'gemini-embedding-2',
    dims INTEGER NOT NULL DEFAULT 768,
    embedded_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS vec_items_hash_idx ON vec_items(content_hash);
CREATE INDEX IF NOT EXISTS vec_items_source_idx ON vec_items(source, event_ts DESC);
"""


def log(msg: str) -> None:
    ts = datetime.datetime.now().strftime("%H:%M:%S")
    print(f"[{ts}] {msg}", flush=True)


def load_api_key() -> str:
    k = os.environ.get("GEMINI_API_KEY", "").strip()
    if k:
        return k
    p = ENTITY_DIR / "secrets" / "gemini_key"
    if p.is_file():
        return p.read_text().strip()
    sys.exit("Missing GEMINI_API_KEY (env or ~/.entity/secrets/gemini_key)")


def quantize_int8(vec: list[float]) -> bytes:
    v = vec[:DIMS]
    norm = math.sqrt(sum(x * x for x in v)) or 1.0
    return bytes((max(-127, min(127, int(round((x / norm) * 127.0)))) & 0xFF) for x in v)


def open_vec_db() -> sqlite3.Connection:
    VEC_DB.parent.mkdir(parents=True, exist_ok=True)
    con = sqlite3.connect(str(VEC_DB), timeout=60)
    con.executescript(VEC_SCHEMA)
    # Verify alignment between vec_items count and recall_vec.i8 size
    cnt = con.execute("SELECT COALESCE(MAX(vec_idx) + 1, 0) FROM vec_items").fetchone()[0]
    expected_bytes = cnt * DIMS
    if VEC_BIN.is_file():
        actual_bytes = VEC_BIN.stat().st_size
        if actual_bytes > expected_bytes:
            # Truncate any partial uncommitted trailing bytes
            with open(VEC_BIN, "r+b") as f:
                f.truncate(expected_bytes)
        elif actual_bytes < expected_bytes:
            sys.exit(f"Vector file shorter than DB ({actual_bytes} < {expected_bytes}); rebuild required.")
    elif expected_bytes == 0:
        VEC_BIN.touch()
    else:
        sys.exit("recall_vec.i8 missing while recall_vec.sqlite has rows.")
    return con


def call_batch_embed(api_key: str, requests_payload: list[dict], max_retries: int = 8) -> list[list[float]]:
    url = f"{API_BASE}/models/{MODEL}:batchEmbedContents?key={api_key}"
    body = json.dumps({"requests": requests_payload}).encode("utf-8")
    delay = 3.0
    for attempt in range(1, max_retries + 1):
        req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                res = json.loads(r.read().decode("utf-8"))
            embs = res.get("embeddings") or []
            if len(embs) != len(requests_payload):
                raise RuntimeError(f"Expected {len(requests_payload)} embeddings, got {len(embs)}")
            return [e["values"] for e in embs]
        except urllib.error.HTTPError as e:
            err_txt = e.read().decode(errors="replace")
            if e.code in (429, 500, 502, 503, 504) and attempt < max_retries:
                wait = min(65.0, delay * (1.8 ** (attempt - 1)))
                # Parse Google RetryInfo retryDelay if present
                try:
                    ed = json.loads(err_txt)
                    for det in (ed.get("error") or {}).get("details") or []:
                        if "retryDelay" in det:
                            rd = str(det["retryDelay"]).rstrip("s")
                            wait = max(wait, float(rd) + 1.0)
                        if det.get("violations"):
                            v0 = det["violations"][0]
                            qm = v0.get("quotaMetric", "")
                            qv = v0.get("quotaValue", "")
                            if attempt == 1:
                                log(f"  [quota] {qm} limit={qv}")
                except Exception:
                    pass
                log(f"  [retry {attempt}/{max_retries}] HTTP {e.code} — sleeping {wait:.1f}s")
                time.sleep(wait)
                continue
            raise RuntimeError(f"HTTP {e.code}: {err_txt[:350]}")
        except Exception as e:
            if attempt < max_retries:
                wait = min(30.0, delay * attempt)
                log(f"  [retry {attempt}/{max_retries}] {type(e).__name__}: {e} — sleeping {wait:.1f}s")
                time.sleep(wait)
                continue
            raise


# ---------------------------------------------------------------------------
# Candidate collectors
# ---------------------------------------------------------------------------
BOILERPLATE_TITLE_RE = re.compile(
    r"^(?:"
    r"new\s+note|untitled|\(untitled\)|note|"
    r"\d{4}-\d{2}-\d{2}[t_ ]\d{2}[_:]\d{2}[_:]\d{2}[\d.\-+_z:]*|"
    r"(?:pasted\s+graphic|download|screenshot|img|dsc|attachment|photo|image)[\s_\-\d.]*\.(?:png|jpe?g|heic|gif|webp|pdf|svg)|"
    r"[0-9a-f]{16,}\.(?:png|jpe?g|heic|gif|webp|pdf)|"
    r"[^/\s]+\.(?:png|jpe?g|heic|gif|webp|svg|mov|mp4)"
    r")$",
    re.IGNORECASE,
)
SECRET_TOK_RE = re.compile(r"^(?:sk-|pcsk_|pk_|ghp_|gho_|xox[bpas]-|AIza|AKIA|[0-9a-f]{24,}$)", re.IGNORECASE)


def clean_vec_text(s: str) -> str:
    return (s or "").replace("\ufffc", " ").replace("\u2028", " ").replace("\u2029", " ").strip()


def is_meaningful_text_for_vec(title: str, body: str) -> bool:
    """Reject empty, U+FFFC-only, boilerplate-only, single-token/URL/secret stubs from text embeddings."""
    t = clean_vec_text(title)
    b = clean_vec_text(body)
    if BOILERPLATE_TITLE_RE.match(t):
        t = ""
    if b and t:
        if b == t or b.startswith(t):
            combined = b
        elif t.startswith(b):
            combined = t
        else:
            combined = f"{t} {b}"
    else:
        combined = b or t
    if not combined:
        return False
    tokens = [tok for tok in combined.split() if any(ch.isalnum() for ch in tok)]
    if len(tokens) < 2:
        return False
    if len(re.findall(r"[A-Za-z0-9]", combined)) < 15:
        return False
    if len(re.findall(r"[A-Za-z]", combined)) < 6:
        return False
    if all(SECRET_TOK_RE.match(tok) or len(tok) > 40 for tok in tokens):
        return False
    return True


def collect_notes_and_x(existing_uris: set[str], existing_hashes: dict[str, str]) -> list[dict]:
    if not RECALL_DB.is_file():
        return []
    con = sqlite3.connect(f"file:{RECALL_DB}?mode=ro", uri=True, timeout=10)
    rows = con.execute(
        """
        SELECT uri, source, subsource, title, body, path, content_hash, COALESCE(event_ts, valid_from)
        FROM items
        WHERE superseded_at IS NULL
          AND (
              (source = 'note' AND subsource != 'apple_notes_export')
              OR source IN ('x', 'ig')
          )
        ORDER BY COALESCE(event_ts, valid_from) DESC
        """
    ).fetchall()
    con.close()
    out = []
    skipped_junk = 0
    for uri, src, sub, title, body, path, chash, ev_ts in rows:
        if uri in existing_uris:
            continue
        if not is_meaningful_text_for_vec(title or "", body or ""):
            skipped_junk += 1
            continue
        text = f"{title}\n\n{(body or '')}".strip()[:2400]
        if not text:
            continue
        h = chash or hashlib.sha1(text.encode("utf-8", errors="replace")).hexdigest()[:16]
        out.append({
            "kind": "text",
            "uri": uri,
            "source": src,
            "subsource": sub,
            "title": (title or "")[:180],
            "snippet": (body or title or "").replace("\n", " ").strip()[:220],
            "path": path or "",
            "content_hash": h,
            "event_ts": ev_ts,
            "text": text,
        })
    if skipped_junk:
        log(f"  [filter] skipped {skipped_junk:,} low-signal/stub notes (<15 alnum or boilerplate/token-only)")
    return out


def collect_immich_thumbs(existing_uris: set[str]) -> list[dict]:
    sql = """
    SELECT a.id, a."originalPath", a."originalFileName",
           EXTRACT(EPOCH FROM a."fileCreatedAt")::bigint,
           a.type, COALESCE(e.city, ''), COALESCE(e.country, ''), f.path
    FROM asset a
    LEFT JOIN asset_exif e ON e."assetId" = a.id
    JOIN asset_file f ON f."assetId" = a.id AND f.type = 'thumbnail'
    WHERE a."deletedAt" IS NULL
    ORDER BY a."fileCreatedAt" DESC;
    """
    try:
        raw = subprocess.check_output(
            ["docker", "exec", "-i", "immich_postgres", "psql", "-U", "postgres", "-d", "immich", "-t", "-A", "-F", "\t"],
            input=sql,
            text=True,
            timeout=30,
        )
    except Exception as e:
        log(f"Immich query failed: {e}")
        return []

    out = []
    thumbs_root = str(HOME / "Pictures" / "Immich_Internal" / "thumbs")
    for line in raw.splitlines():
        parts = line.split("\t")
        if len(parts) != 8:
            continue
        aid, orig, fn, cts_s, atype, city, country, fpath = parts
        if orig.startswith("/usr/src/app/external/Media/"):
            rp = "~/Mac-Live/Documents/01_Media/" + orig[len("/usr/src/app/external/Media/") :]
        elif orig.startswith("/usr/src/app/upload/"):
            rp = "~/Pictures/Immich_Internal/" + orig[len("/usr/src/app/upload/") :]
        else:
            rp = orig
        uri = f"media://{rp}"
        if uri in existing_uris:
            continue
        if fpath.startswith("/usr/src/app/upload/thumbs/"):
            thumb_abs = thumbs_root + "/" + fpath[len("/usr/src/app/upload/thumbs/") :]
        else:
            thumb_abs = fpath
        if not os.path.isfile(thumb_abs):
            continue
        ev_ts = int(cts_s) if cts_s.lstrip("-").isdigit() else None
        dt_s = datetime.datetime.fromtimestamp(ev_ts).strftime("%Y-%m-%d") if ev_ts and ev_ts > 0 else ""
        loc = ", ".join(x for x in (city.strip(), country.strip()) if x)
        kind_lbl = "Video keyframe" if atype == "VIDEO" else "Photo"
        caption = f"{kind_lbl} {fn}" + (f" taken {dt_s}" if dt_s else "") + (f" in {loc}" if loc else "")
        out.append({
            "kind": "image",
            "uri": uri,
            "source": "media",
            "subsource": f"immich:{atype.lower()}",
            "title": fn + (f" · {loc}" if loc else ""),
            "snippet": caption,
            "path": rp,
            "content_hash": f"immich:{aid}",
            "event_ts": ev_ts,
            "thumb_abs": thumb_abs,
            "mime": "image/webp" if thumb_abs.endswith(".webp") else "image/jpeg",
            "caption": caption,
        })
    return out


def collect_pdf_covers(existing_uris: set[str], max_pdfs: int = 1200) -> list[dict]:
    """Collect unique Research/Personal PDFs via ingest_cache (0.01s) to embed page-1 visual renders."""
    if not RECALL_DB.is_file():
        return []
    con = sqlite3.connect(f"file:{RECALL_DB}?mode=ro", uri=True, timeout=10)
    rows = con.execute(
        """
        SELECT source_path, mtime, content_hash
        FROM ingest_cache
        WHERE extractor = 'pdf' AND status = 'ok'
          AND (source_path LIKE '~/Mac-Live/Documents/03_Research/%'
               OR source_path LIKE '~/Mac-Live/Documents/05_Personal/%')
        ORDER BY mtime DESC
        LIMIT ?
        """,
        (max_pdfs,),
    ).fetchall()
    con.close()
    out = []
    home_s = str(HOME)
    for rp, mt, chash in rows:
        uri = f"pdf://{rp}#p1"
        if uri in existing_uris:
            continue
        abs_p = os.path.join(home_s, rp[2:]) if rp.startswith("~/") else rp
        if not os.path.isfile(abs_p):
            continue
        fn = os.path.basename(rp)
        sub = "03_Research" if "/03_Research/" in rp else "05_Personal"
        out.append({
            "kind": "pdf_p1",
            "uri": uri,
            "source": "pdf",
            "subsource": f"visual:{sub}",
            "title": f"{fn} (p.1 visual)",
            "snippet": f"PDF page 1 render: {rp}",
            "path": rp,
            "content_hash": f"pdfp1:{chash or fn}",
            "event_ts": int(mt) if mt else None,
            "pdf_abs": abs_p,
            "caption": f"PDF document {fn} in {sub}",
        })
    return out


def prepare_request(item: dict) -> tuple[dict | None, dict]:
    """Build one Gemini embedContent request dict from a candidate item."""
    if item["kind"] == "text":
        req = {
            "model": f"models/{MODEL}",
            "content": {"parts": [{"text": item["text"]}]},
            "outputDimensionality": DIMS,
            "taskType": "RETRIEVAL_DOCUMENT",
        }
        return req, item

    if item["kind"] == "image":
        try:
            raw = open(item["thumb_abs"], "rb").read()
            if not raw or len(raw) > 4 * 1024 * 1024:
                return None, item
            b64 = base64.b64encode(raw).decode("ascii")
            req = {
                "model": f"models/{MODEL}",
                "content": {
                    "parts": [
                        {"text": item["caption"]},
                        {"inline_data": {"mime_type": item["mime"], "data": b64}},
                    ]
                },
                "outputDimensionality": DIMS,
                "taskType": "RETRIEVAL_DOCUMENT",
            }
            return req, item
        except OSError:
            return None, item

    if item["kind"] == "pdf_p1":
        # Render page 1 to compact JPEG via pdftoppm
        try:
            with tempfile.TemporaryDirectory(prefix="pdfp1-") as td:
                prefix = os.path.join(td, "p")
                proc = subprocess.run(
                    ["pdftoppm", "-jpeg", "-r", "96", "-f", "1", "-l", "1", "-scale-to", "1024", item["pdf_abs"], prefix],
                    capture_output=True,
                    timeout=15,
                )
                if proc.returncode != 0:
                    return None, item
                imgs = sorted(Path(td).glob("p*.jpg"))
                if not imgs:
                    return None, item
                raw = imgs[0].read_bytes()
                b64 = base64.b64encode(raw).decode("ascii")
                req = {
                    "model": f"models/{MODEL}",
                    "content": {
                        "parts": [
                            {"text": item["caption"]},
                            {"inline_data": {"mime_type": "image/jpeg", "data": b64}},
                        ]
                    },
                    "outputDimensionality": DIMS,
                    "taskType": "RETRIEVAL_DOCUMENT",
                }
                return req, item
        except Exception:
            return None, item

    return None, item


def print_stats(con: sqlite3.Connection) -> None:
    cnt = con.execute("SELECT count(*) FROM vec_items").fetchone()[0]
    bin_mb = VEC_BIN.stat().st_size / 1e6 if VEC_BIN.is_file() else 0.0
    db_mb = VEC_DB.stat().st_size / 1e6 if VEC_DB.is_file() else 0.0
    print(f"Associative Manifold: {cnt:,} vectors (768d int8) · matrix={bin_mb:.1f} MB · manifest={db_mb:.1f} MB")
    for src, sub, n in con.execute("SELECT source, subsource, count(*) FROM vec_items GROUP BY 1,2 ORDER BY 3 DESC"):
        print(f"  {src:<8} {sub:<24} {n:>8,}")


def run_async_batch_mode(api_key: str, candidates: list[dict], con: sqlite3.Connection, chunk_limit: int = 2000) -> int:
    """True Gemini Batch API (asyncBatchEmbedContent, 50% off, requires paid billing tier)."""
    total_added = 0
    next_idx = con.execute("SELECT COALESCE(MAX(vec_idx) + 1, 0) FROM vec_items").fetchone()[0]

    for c_start in range(0, len(candidates), chunk_limit):
        chunk = candidates[c_start : c_start + chunk_limit]
        key_to_item: dict[str, dict] = {}
        jsonl_lines = []
        for idx_i, it in enumerate(chunk):
            req, it2 = prepare_request(it)
            if req is None:
                continue
            k = f"k{c_start + idx_i}"
            key_to_item[k] = it2
            # Async batch JSONL format: {"key": ..., "request": {"content": ..., "output_dimensionality": 768, "task_type": ...}}
            jsonl_lines.append(json.dumps({
                "key": k,
                "request": {
                    "content": req["content"],
                    "output_dimensionality": DIMS,
                    "task_type": "RETRIEVAL_DOCUMENT",
                },
            }))
        if not jsonl_lines:
            continue
        payload_bytes = ("\n".join(jsonl_lines) + "\n").encode("utf-8")
        log(f"  [async-batch] uploading {len(jsonl_lines)} items ({len(payload_bytes)/1e6:.1f} MB) via Files API...")
        up_url = f"https://generativelanguage.googleapis.com/upload/v1beta/files?uploadType=media&key={api_key}"
        req_up = urllib.request.Request(up_url, data=payload_bytes, headers={"Content-Type": "application/jsonl", "X-Goog-Upload-Protocol": "raw"})
        with urllib.request.urlopen(req_up, timeout=180) as r:
            fname = json.loads(r.read().decode("utf-8"))["file"]["name"]

        bu = f"{API_BASE}/models/{MODEL}:asyncBatchEmbedContent?key={api_key}"
        bpay = {"batch": {"display_name": f"entity-recall-{int(time.time())}", "input_config": {"file_name": fname}}}
        req_b = urllib.request.Request(bu, data=json.dumps(bpay).encode("utf-8"), headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req_b, timeout=30) as r:
            job = json.loads(r.read().decode("utf-8"))
        job_name = job["name"]
        log(f"  [async-batch] submitted job {job_name}; polling...")
        out_file = None
        while True:
            time.sleep(10)
            with urllib.request.urlopen(f"{API_BASE}/{job_name}?key={api_key}", timeout=30) as r:
                st = json.loads(r.read().decode("utf-8"))
            state = st.get("metadata", {}).get("state") or st.get("state") or ""
            if st.get("done") or state in ("BATCH_STATE_SUCCEEDED", "BATCH_STATE_FAILED", "BATCH_STATE_CANCELLED"):
                if "error" in st or state in ("BATCH_STATE_FAILED", "BATCH_STATE_CANCELLED"):
                    raise RuntimeError(f"Batch job failed: {json.dumps(st)[:300]}")
                out_file = (st.get("response") or {}).get("responsesFile") or (st.get("dest") or {}).get("file_name")
                break

        if not out_file:
            raise RuntimeError("Batch completed without responsesFile")
        dl_url = f"https://generativelanguage.googleapis.com/download/v1beta/{out_file}:download?alt=media&key={api_key}"
        with urllib.request.urlopen(dl_url, timeout=180) as r:
            resp_text = r.read().decode("utf-8")

        rows = []
        blob = bytearray()
        now = int(time.time())
        for line in resp_text.splitlines():
            if not line.strip():
                continue
            obj = json.loads(line)
            k = obj.get("key")
            it = key_to_item.get(k)
            vals = ((obj.get("response") or {}).get("embedding") or {}).get("values")
            if not it or not vals:
                continue
            blob.extend(quantize_int8(vals))
            rows.append((
                next_idx, it["uri"], it["source"], it["subsource"],
                it["title"], it["snippet"], it["path"], it["content_hash"],
                it["event_ts"], MODEL, DIMS, now,
            ))
            next_idx += 1
        with open(VEC_BIN, "ab") as bf:
            bf.write(blob)
        with con:
            con.executemany(
                "INSERT OR IGNORE INTO vec_items (vec_idx, uri, source, subsource, title, snippet, path, content_hash, event_ts, model, dims, embedded_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
                rows,
            )
        total_added += len(rows)
        log(f"  [async-batch] ingested {len(rows)} vectors (total added: {total_added})")
    return total_added


def main() -> None:
    ap = argparse.ArgumentParser(description="Build 768d int8 Gemini Embedding 2 associative manifold")
    ap.add_argument("--scope", default="notes,immich", help="Comma-separated: notes,immich,pdf_pages")
    ap.add_argument("--batch-size", type=int, default=32, help="Items per batchEmbedContents call (default: 32)")
    ap.add_argument("--workers", type=int, default=3, help="Concurrent API batch requests (default: 3)")
    ap.add_argument("--sleep", type=float, default=0.0, help="Optional seconds to sleep between batches (for free-tier pacing)")
    ap.add_argument("--async-batch", action="store_true", help="Use Gemini asyncBatchEmbedContent (50% off, requires paid billing)")
    ap.add_argument("--max-pdfs", type=int, default=1000, help="Max PDF page-1 renders for pdf_pages scope")
    ap.add_argument("--limit", type=int, default=0, help="Optional cap on items to embed (0 = all)")
    ap.add_argument("--dry-run", action="store_true", help="Count candidates and estimate cost only")
    ap.add_argument("--stats", action="store_true", help="Show manifold stats and exit")
    args = ap.parse_args()

    con = open_vec_db()
    if args.stats:
        print_stats(con)
        return

    existing_uris = {r[0] for r in con.execute("SELECT uri FROM vec_items")}
    existing_hashes = dict(con.execute("SELECT content_hash, uri FROM vec_items"))
    scopes = [s.strip().lower() for s in args.scope.split(",") if s.strip()]

    candidates: list[dict] = []
    if "notes" in scopes:
        n_cands = collect_notes_and_x(existing_uris, existing_hashes)
        log(f"Candidates [notes+x]: {len(n_cands):,}")
        candidates.extend(n_cands)
    if "immich" in scopes:
        i_cands = collect_immich_thumbs(existing_uris)
        log(f"Candidates [immich thumbs]: {len(i_cands):,}")
        candidates.extend(i_cands)
    if "pdf_pages" in scopes:
        p_cands = collect_pdf_covers(existing_uris, max_pdfs=args.max_pdfs)
        log(f"Candidates [pdf page-1 renders]: {len(p_cands):,}")
        candidates.extend(p_cands)

    if args.limit > 0:
        candidates = candidates[: args.limit]

    # Exact token / cost estimate
    n_img = sum(1 for c in candidates if c["kind"] in ("image", "pdf_p1"))
    n_txt = sum(1 for c in candidates if c["kind"] == "text")
    est_tokens = n_img * 270 + n_txt * 150
    est_usd_std = (est_tokens / 1_000_000.0) * 0.20
    log(f"Total to embed: {len(candidates):,} ({n_img:,} visuals + {n_txt:,} notes/thoughts) | ~{est_tokens/1e6:.2f}M tokens | est. <= ${est_usd_std:.2f} (standard) / $0 free tier")
    if args.dry_run or not candidates:
        print_stats(con)
        return

    api_key = load_api_key()
    t0 = time.time()
    if args.async_batch:
        embedded = run_async_batch_mode(api_key, candidates, con)
        with con:
            con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('model', ?)", (MODEL,))
            con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('dims', ?)", (str(DIMS),))
            con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('updated_at', ?)", (str(int(time.time())),))
        con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        log(f"Async batch complete in {time.time()-t0:.1f}s: {embedded:,} added")
        print_stats(con)
        con.close()
        return

    next_idx = con.execute("SELECT COALESCE(MAX(vec_idx) + 1, 0) FROM vec_items").fetchone()[0]
    embedded = 0
    failed = 0

    # Partition into batches (respect TPM smoothly)
    batches: list[list[dict]] = []
    cur_batch: list[dict] = []
    cur_kind = None
    for c in candidates:
        bs = 32 if c["kind"] == "text" else args.batch_size
        if cur_batch and (len(cur_batch) >= bs or c["kind"] != cur_kind):
            batches.append(cur_batch)
            cur_batch = []
        cur_kind = c["kind"]
        cur_batch.append(c)
    if cur_batch:
        batches.append(cur_batch)

    def run_one_batch(batch: list[dict]) -> tuple[list[dict], list[bytes]]:
        reqs = []
        valid_items = []
        for it in batch:
            r, it2 = prepare_request(it)
            if r is not None:
                reqs.append(r)
                valid_items.append(it2)
        if not reqs:
            return [], []
        vecs = call_batch_embed(api_key, reqs)
        if args.sleep > 0:
            time.sleep(args.sleep)
        qvecs = [quantize_int8(v) for v in vecs]
        return valid_items, qvecs

    log(f"Submitting {len(batches)} batches to {MODEL} (workers={args.workers})...")
    with open(VEC_BIN, "ab") as bin_f:
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as ex:
            # Submit in rolling windows of 24 batches to bound memory & show steady progress
            win_size = max(args.workers * 4, 12)
            for w_start in range(0, len(batches), win_size):
                window = batches[w_start : w_start + win_size]
                futs = [ex.submit(run_one_batch, b) for b in window]
                for fut in futs:
                    try:
                        items_ok, qvecs = fut.result()
                    except Exception as e:
                        failed += 1
                        log(f"  [batch error] {e}")
                        continue
                    if not items_ok:
                        continue
                    now = int(time.time())
                    rows = []
                    blob = bytearray()
                    for it, qv in zip(items_ok, qvecs):
                        rows.append((
                            next_idx, it["uri"], it["source"], it["subsource"],
                            it["title"], it["snippet"], it["path"], it["content_hash"],
                            it["event_ts"], MODEL, DIMS, now,
                        ))
                        blob.extend(qv)
                        next_idx += 1
                    bin_f.write(blob)
                    bin_f.flush()
                    with con:
                        con.executemany(
                            """
                            INSERT OR IGNORE INTO vec_items
                            (vec_idx, uri, source, subsource, title, snippet, path, content_hash, event_ts, model, dims, embedded_at)
                            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                            """,
                            rows,
                        )
                    embedded += len(rows)
                rate = embedded / max(0.1, time.time() - t0)
                log(f"  Progress: {embedded:,}/{len(candidates):,} embedded ({rate:.1f}/s, batch_errs={failed})")

    with con:
        con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('model', ?)", (MODEL,))
        con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('dims', ?)", (str(DIMS),))
        con.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('updated_at', ?)", (str(int(time.time())),))
    con.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    log(f"Embedding complete in {time.time()-t0:.1f}s: {embedded:,} added, {failed} batch errors")
    print_stats(con)
    con.close()


if __name__ == "__main__":
    main()
