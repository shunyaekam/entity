#!/usr/bin/env python3
"""
entity_recall_ocr.py — Mac M4 Pro Vision ANE OCR pipeline feeding Backdesk ~/.entity/recall.sqlite.

Hash-cached (extractor='ocr_vision'): every screenshot or scanned PDF is OCR'd ONCE on Mac M4 Pro ANE
via ~/.local/bin/entity-vision-ocr (VNRecognizeTextRequest + PDFKit) and written straight into Backdesk
recall.sqlite FTS5. Temp batches are streamed over SSH tar and deleted immediately after each batch.

Usage:
  python3 scripts/entity_recall_ocr.py --scope screenshots,scanned_pdfs [--max-pdf-mb 60] [--max-pages 20]
  python3 scripts/entity_recall_ocr.py --scope ios_screenshots --limit 500
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

OCR_BIN = Path.home() / ".local/bin/entity-vision-ocr"
SSH_CMD = [
    "/usr/bin/ssh",
    "-oBatchMode=yes",
    "-oStrictHostKeyChecking=yes",
    "-oConnectTimeout=8",
    "-oForwardAgent=no",
    "-oControlMaster=auto",
    "-oControlPath=/tmp/entity-recall-ssh-%C",
    "-oControlPersist=300",
    "backdesk",
]

REMOTE_LIST_CANDIDATES_PY = r"""
import json, os, sqlite3, sys

scopes = set(sys.argv[1].split(","))
max_pdf_bytes = int(sys.argv[2])
limit = int(sys.argv[3])
home = os.path.expanduser("~")
db = os.path.join(home, ".entity", "recall.sqlite")
con = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=10)

cached = {
    r[0]: (r[1], r[2])
    for r in con.execute("SELECT source_path, size, mtime FROM ingest_cache WHERE extractor='ocr_vision' AND status='ok'")
}

def is_cached(rp, sz, mt):
    prev = cached.get(rp)
    return bool(prev and prev[0] == sz and abs(prev[1] - mt) < 1.0)

candidates = []

# 1. Strict screenshots from vault-files.tsv
if "screenshots" in scopes:
    img_exts = (".png", ".jpg", ".jpeg", ".heic", ".webp")
    for line in open(os.path.join(home, ".entity", "vault-files.tsv"), errors="replace"):
        parts = line.rstrip("\n").split("\t", 2)
        if len(parts) != 3:
            continue
        sz, mt, abs_p = int(parts[0]), float(parts[1]), parts[2]
        if sz == 0 or sz > 25 * 1024 * 1024:
            continue
        pl = abs_p.lower()
        bn = os.path.basename(pl)
        if not bn.endswith(img_exts):
            continue
        if "screenshot" in bn or "screen shot" in bn or "/screenshots/" in pl:
            rp = "~/" + abs_p[len(home) + 1 :] if abs_p.startswith(home + "/") else abs_p
            if not is_cached(rp, sz, mt) and os.path.isfile(abs_p):
                candidates.append({"kind": "screenshot", "rp": rp, "fetch_abs": abs_p, "size": sz, "mtime": mt, "title": os.path.basename(abs_p)})

# 2. Scanned/empty PDFs (#p0) in recall.sqlite
if "scanned_pdfs" in scopes:
    for path, sz, ev_ts in con.execute("SELECT path, size, COALESCE(event_ts, valid_from) FROM items WHERE source='pdf' AND superseded_at IS NULL AND uri LIKE '%#p0' ORDER BY size ASC"):
        if sz <= 0 or sz > max_pdf_bytes:
            continue
        abs_p = os.path.join(home, path[2:]) if path.startswith("~/") else path
        if not os.path.isfile(abs_p):
            continue
        st = os.stat(abs_p)
        if is_cached(path, st.st_size, st.st_mtime):
            continue
        candidates.append({"kind": "scanned_pdf", "rp": path, "fetch_abs": abs_p, "size": st.st_size, "mtime": st.st_mtime, "title": os.path.basename(abs_p)})

# 3. iOS IMG_*.png screenshots mapped to Immich 1440px _preview.jpeg (10x smaller transfer!)
if "ios_screenshots" in scopes:
    import subprocess
    out = subprocess.check_output(
        [
            "docker", "exec", "immich_postgres", "psql", "-U", "postgres", "-d", "immich", "-t", "-A", "-F", "\t", "-c",
            "SELECT a.\"originalPath\", a.\"originalFileName\", EXTRACT(EPOCH FROM a.\"fileCreatedAt\")::bigint, f.path "
            "FROM asset a JOIN asset_file f ON f.\"assetId\" = a.id AND f.type = 'preview' "
            "WHERE a.\"deletedAt\" IS NULL AND lower(a.\"originalFileName\") LIKE 'img_%.png' "
            "ORDER BY a.\"fileCreatedAt\" DESC;"
        ],
        text=True,
    )
    for line in out.splitlines():
        parts = line.split("\t")
        if len(parts) != 4:
            continue
        orig, fn, cts, fpath = parts
        # Map container paths to Backdesk host paths
        if orig.startswith("/usr/src/app/external/Media/"):
            rp = "~/Mac-Live/Documents/01_Media/" + orig[len("/usr/src/app/external/Media/"):]
        else:
            continue
        host_prev = fpath.replace("upload/thumbs/", os.path.join(home, "Pictures/Immich_Internal/thumbs/"))
        if not host_prev.startswith("/"):
            host_prev = os.path.join(home, "Pictures/Immich_Internal", host_prev.lstrip("/"))
        if not os.path.isfile(host_prev):
            continue
        abs_orig = os.path.join(home, rp[2:])
        if not os.path.isfile(abs_orig):
            continue
        st = os.stat(abs_orig)
        if is_cached(rp, st.st_size, st.st_mtime):
            continue
        candidates.append({"kind": "ios_screenshot", "rp": rp, "fetch_abs": host_prev, "size": st.st_size, "mtime": st.st_mtime, "title": fn})

con.close()
if limit > 0:
    candidates = candidates[:limit]
print(json.dumps(candidates))
"""

REMOTE_UPSERT_OCR_PY = r"""
import json, os, re, sqlite3, sys, time

records = json.loads(sys.stdin.read())
home = os.path.expanduser("~")
db = os.path.join(home, ".entity", "recall.sqlite")
con = sqlite3.connect(db, timeout=60)
con.execute("PRAGMA busy_timeout = 60000")
now = int(time.time())

UPSERT_ITEM = '''
INSERT INTO items (uri, source, subsource, title, body, author, path, content_hash, size, event_ts, valid_from, superseded_at, shared, meta_json)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 0, ?)
ON CONFLICT(uri) DO UPDATE SET
    subsource = excluded.subsource,
    title = excluded.title,
    body = excluded.body,
    content_hash = excluded.content_hash,
    size = excluded.size,
    event_ts = excluded.event_ts,
    valid_from = excluded.valid_from,
    superseded_at = NULL,
    meta_json = excluded.meta_json
'''

UPSERT_CACHE = '''
INSERT INTO ingest_cache (source_path, content_hash, size, mtime, extractor, chunk_count, status, extracted_at)
VALUES (?, ?, ?, ?, 'ocr_vision', ?, 'ok', ?)
ON CONFLICT(source_path) DO UPDATE SET
    content_hash = excluded.content_hash,
    size = excluded.size,
    mtime = excluded.mtime,
    chunk_count = excluded.chunk_count,
    status = 'ok',
    extracted_at = excluded.extracted_at
'''

def bucket(rp):
    m = re.match(r"~/Mac-Live/Documents/([^/]+)", rp)
    return m.group(1) if m else "other"

item_rows = []
cache_rows = []
del_stubs = []
with_text = 0

for rec in records:
    rp = rec["rp"]
    kind = rec["kind"]
    sz = rec["size"]
    mt = rec["mtime"]
    fn = rec["title"]
    pages = rec.get("pages") or []
    total_pg = rec.get("total_pages") or len(pages)
    chash = f"ocr:{sz}:{int(mt)}"

    if kind == "scanned_pdf":
        if pages:
            del_stubs.append((f"pdf://{rp}#p0",))
            for pg in pages:
                pno = pg["page"]
                txt = (pg["text"] or "").strip()[:20000]
                if not txt:
                    continue
                uri = f"pdf://{rp}#p{pno}"
                title = f"{fn} (p.{pno}/{total_pg} · OCR)"
                meta = json.dumps({"page": pno, "pages": total_pg, "ocr": "apple_vision"})
                item_rows.append((uri, "pdf", bucket(rp), title, txt, "", rp, chash, sz, int(mt), now, meta))
            with_text += 1
        cache_rows.append((rp, chash, sz, mt, max(1, len(pages)), now))
    else:
        full_txt = "\n\n".join((pg.get("text") or "").strip() for pg in pages if (pg.get("text") or "").strip())[:24000]
        if full_txt:
            uri = f"file://{rp}"
            meta = json.dumps({"ocr": "apple_vision", "kind": kind, "bucket": bucket(rp)})
            item_rows.append((uri, "file", f"ocr:{kind}", fn, full_txt, "", rp, chash, sz, int(mt), now, meta))
            with_text += 1
        cache_rows.append((rp, chash, sz, mt, 1 if full_txt else 0, now))

with con:
    if del_stubs:
        con.executemany("DELETE FROM items WHERE uri = ?", del_stubs)
    if item_rows:
        con.executemany(UPSERT_ITEM, item_rows)
    if cache_rows:
        con.executemany(UPSERT_CACHE, cache_rows)
con.close()
print(json.dumps({"upserted_items": len(item_rows), "cached_files": len(cache_rows), "with_text": with_text}))
"""


def ssh_py(script: str, args: list[str], stdin_data: str | None = None, timeout: int = 120) -> str:
    remote = "python3 -c " + shlex.quote(script) + " " + " ".join(shlex.quote(a) for a in args)
    return subprocess.check_output(SSH_CMD + [remote], input=stdin_data, text=True, timeout=timeout)


def fetch_batch(batch: list[dict], dest_dir: Path) -> dict[str, dict]:
    """Stream a batch of files from Backdesk via a single SSH tar stream into dest_dir."""
    # Map fetch_abs -> local temp path
    abs_list = [b["fetch_abs"] for b in batch]
    # Use tar --null -T - on Backdesk and extract into dest_dir
    remote_tar = "nice -n 19 ionice -c3 tar -cf - --null -T - 2>/dev/null"
    p_ssh = subprocess.Popen(SSH_CMD + [remote_tar], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    p_tar = subprocess.Popen(["tar", "-xf", "-", "-C", str(dest_dir)], stdin=p_ssh.stdout, stderr=subprocess.DEVNULL)
    assert p_ssh.stdin is not None and p_ssh.stdout is not None
    p_ssh.stdout.close()
    p_ssh.stdin.write(("\x00".join(abs_list) + "\x00").encode("utf-8"))
    p_ssh.stdin.close()
    p_tar.wait(timeout=180)
    p_ssh.wait(timeout=180)

    local_map: dict[str, dict] = {}
    for b in batch:
        rel = b["fetch_abs"].lstrip("/")
        lp = dest_dir / rel
        if lp.is_file():
            local_map[str(lp)] = b
    return local_map


def main() -> None:
    ap = argparse.ArgumentParser(description="Mac M4 Pro Vision ANE OCR -> Backdesk recall.sqlite")
    ap.add_argument("--scope", default="screenshots,scanned_pdfs", help="Comma-separated: screenshots,scanned_pdfs,ios_screenshots")
    ap.add_argument("--max-pdf-mb", type=int, default=60, help="Max scanned PDF size in MB (default: 60)")
    ap.add_argument("--max-pages", type=int, default=20, help="Max pages per scanned PDF (default: 20)")
    ap.add_argument("--batch-size", type=int, default=60, help="Files per SSH tar batch (default: 60)")
    ap.add_argument("--workers", type=int, default=4, help="ANE Vision workers on Mac (default: 4)")
    ap.add_argument("--limit", type=int, default=0, help="Optional cap on total files (0 = all)")
    args = ap.parse_args()

    if not OCR_BIN.is_file():
        sys.exit(f"Missing {OCR_BIN}. Compile scripts/vision_ocr.swift first.")

    t0 = time.time()
    cands = json.loads(ssh_py(REMOTE_LIST_CANDIDATES_PY, [args.scope, str(args.max_pdf_mb * 1024 * 1024), str(args.limit)]))
    print(f"Found {len(cands)} uncached OCR candidates for scope={args.scope}", flush=True)
    if not cands:
        return

    # Smaller batches for PDFs, larger for images
    tot_items = 0
    tot_with_text = 0
    tot_done = 0

    i = 0
    while i < len(cands):
        # Cap batch at batch_size items OR ~60 MB transfer
        batch = []
        batch_bytes = 0
        while i < len(cands) and len(batch) < args.batch_size:
            c = cands[i]
            est = 150_000 if c["kind"] == "ios_screenshot" else c["size"]
            if batch and batch_bytes + est > 65 * 1024 * 1024:
                break
            batch.append(c)
            batch_bytes += est
            i += 1

        bt0 = time.time()
        with tempfile.TemporaryDirectory(prefix="entity-ocr-") as td:
            local_map = fetch_batch(batch, Path(td))
            if not local_map:
                continue
            proc = subprocess.run(
                [str(OCR_BIN), "--stdin", "--workers", str(args.workers), "--max-pages", str(args.max_pages)],
                input="\n".join(local_map.keys()) + "\n",
                capture_output=True,
                text=True,
                timeout=300,
            )
            records = []
            for line in proc.stdout.splitlines():
                if not line.strip():
                    continue
                try:
                    res = json.loads(line)
                except Exception:
                    continue
                meta = local_map.get(res.get("path", ""))
                if not meta:
                    continue
                records.append({
                    "kind": meta["kind"],
                    "rp": meta["rp"],
                    "size": meta["size"],
                    "mtime": meta["mtime"],
                    "title": meta["title"],
                    "total_pages": res.get("total_pages", 0),
                    "pages": res.get("pages", []),
                })

            if records:
                up = json.loads(ssh_py(REMOTE_UPSERT_OCR_PY, [], stdin_data=json.dumps(records), timeout=120))
                tot_items += up["upserted_items"]
                tot_with_text += up["with_text"]
                tot_done += up["cached_files"]
                print(
                    f"  [{tot_done}/{len(cands)}] batch={len(records)} text={up['with_text']} chunks={up['upserted_items']} ({time.time()-bt0:.1f}s)",
                    flush=True,
                )

    print(f"OCR complete in {time.time()-t0:.1f}s: {tot_done} files cached, {tot_with_text} with text, {tot_items} FTS5 chunks upserted.")


if __name__ == "__main__":
    main()
