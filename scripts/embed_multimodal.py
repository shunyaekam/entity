#!/usr/bin/env python3
"""Multimodal L1 Vector Indexer (`Gemini Embedding 2` 768d int8 Matryoshka, throwaway over L2 vault).
Indexes opaque media (images, screenshots, scanned PDFs, audio) from `index.sqlite` into
`forage.sqlite` table `media_vectors(hash, kind, name, provenance_w, dims, vec BLOB, updated_at)`.

Storage: 768 bytes / file (40,000 photos ≈ 30 MB).
Cost: ~$0.00012/image standard (~$0.00006/image batch -> ~$2.40 for 40,000 photos).
Requires GEMINI_API_KEY in env or ~/.entity/secrets/gemini_key.
"""
from __future__ import annotations

import base64
import json
import math
import os
import sqlite3
import sys
import time
import urllib.request
from pathlib import Path

DIMS = 768
MODEL = os.environ.get("ENTITY_EMBED_MODEL", "gemini-embedding-exp-03-07")
MIME_MAP = {
    ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".png": "image/png",
    ".webp": "image/webp", ".pdf": "application/pdf",
    ".mp3": "audio/mpeg", ".wav": "audio/wav", ".m4a": "audio/mp4",
}


def load_key(data_dir: Path) -> str:
    k = os.environ.get("GEMINI_API_KEY", "").strip()
    if k:
        return k
    p = data_dir / "secrets/gemini_key"
    return p.read_text().strip() if p.exists() else ""


def provenance_weight(path: str) -> float:
    low = path.lower()
    if any(x in low for x in ("downloads", "cache", "tmp", "takeout/chrome")):
        return 0.1
    if any(x in low for x in ("mail", "messages", "whatsapp", "telegram", "shared")):
        return 0.6
    return 1.0


def quantize_int8(vec: list[float]) -> bytes:
    norm = math.sqrt(sum(x * x for x in vec)) or 1.0
    return bytes(((max(-127, min(127, int(round((x / norm) * 127.0)))) & 0xFF) for x in vec[:DIMS]))


def embed_file(api_key: str, path: Path, name: str) -> list[float] | None:
    ext = path.suffix.lower()
    mime = MIME_MAP.get(ext)
    if not mime or not path.exists() or path.stat().st_size > 12 * 1024 * 1024:
        return None
    b64 = base64.b64encode(path.read_bytes()).decode("ascii")
    payload = {
        "model": f"models/{MODEL}",
        "content": {
            "parts": [
                {"text": f"Filename: {name}"},
                {"inline_data": {"mime_type": mime, "data": b64}},
            ]
        },
        "outputDimensionality": DIMS,
    }
    url = f"https://generativelanguage.googleapis.com/v1beta/models/{MODEL}:embedContent?key={api_key}"
    req = urllib.request.Request(url, data=json.dumps(payload).encode(), headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        res = json.loads(r.read().decode("utf-8"))
    return (res.get("embedding") or {}).get("values")


def init_db(db_path: Path) -> sqlite3.Connection:
    con = sqlite3.connect(db_path)
    con.execute(
        """CREATE TABLE IF NOT EXISTS media_vectors (
            hash TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            provenance_w REAL NOT NULL,
            dims INTEGER NOT NULL,
            vec BLOB NOT NULL,
            updated_at INTEGER NOT NULL
        )"""
    )
    con.commit()
    return con


def main() -> None:
    data = Path(os.environ.get("ENTITY_DATA", str(Path.home() / ".entity")))
    limit = int(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1].isdigit() else 50
    forage = init_db(data / "forage.sqlite")
    key = load_key(data)
    if not key:
        print("media_vectors table initialized; set GEMINI_API_KEY or ~/.entity/secrets/gemini_key to embed media.")
        return
    idx_db = data / "index.sqlite"
    if not idx_db.exists():
        print("index.sqlite not found")
        return
    idx = sqlite3.connect(f"file:{idx_db}?mode=ro", uri=True)
    done = {r[0] for r in forage.execute("SELECT hash FROM media_vectors")}
    rows = idx.execute(
        "SELECT hash, kind, path, name FROM things WHERE kind IN ('photo','pdf','audio') LIMIT ?",
        (limit * 4,),
    ).fetchall()
    embedded = 0
    for h, kind, path_s, name in rows:
        if h in done or embedded >= limit:
            continue
        p = Path(path_s)
        try:
            vec = embed_file(key, p, name)
            if not vec:
                continue
            forage.execute(
                "INSERT OR REPLACE INTO media_vectors VALUES (?,?,?,?,?,?,?)",
                (h, kind, name, provenance_weight(path_s), len(vec[:DIMS]), quantize_int8(vec), int(time.time())),
            )
            forage.commit()
            embedded += 1
        except Exception as e:
            print(f"[skip] {name}: {e}", file=sys.stderr)
    print(f"embedded {embedded} new media items into forage.sqlite (768d int8)")


if __name__ == "__main__":
    main()
