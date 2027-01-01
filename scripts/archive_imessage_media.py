#!/usr/bin/env python3
"""
Archive unique iMessage photos, videos, and large files from Mac
(~/Library/Messages/Attachments) to backdesk:~/Media/ with 100% SHA-256
deduplication against all existing files in backdesk:~/Media/.

Non-destructive: NEVER deletes or modifies anything in ~/Library/Messages/.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections import defaultdict
from datetime import datetime
from pathlib import Path

PHOTO_VIDEO_EXTS = {
    ".jpg", ".jpeg", ".heic", ".heif", ".png", ".gif", ".webp",
    ".tif", ".tiff", ".dng", ".bmp",
    ".mov", ".mp4", ".m4v", ".3gp", ".mkv", ".avi", ".hevc",
}
OTHER_ARCHIVE_EXTS = {
    ".pdf", ".m4a", ".caf", ".mp3", ".wav", ".aac", ".amr",
    ".zip", ".docx", ".xlsx", ".pptx", ".pages", ".numbers", ".key",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def ssh_python(host: str, script: str, stdin_data: str = "") -> str:
    r = subprocess.run(
        ["ssh", "-o", "BatchMode=yes", host, "python3", "-"],
        input=script if not stdin_data else None,
        text=True,
        capture_output=True,
    )
    if stdin_data:
        # Pass script via -c or temp file when stdin carries payload
        raise RuntimeError("Use ssh_python_payload when passing stdin_data")
    if r.returncode != 0:
        raise RuntimeError(f"SSH error ({r.returncode}): {r.stderr.strip()}")
    return r.stdout


def ssh_python_json(host: str, remote_code: str, payload) -> object:
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as tf:
        json.dump(payload, tf)
        local_tmp = tf.name
    remote_tmp = f"/tmp/imsg_payload_{os.getpid()}.json"
    try:
        subprocess.run(["scp", "-q", local_tmp, f"{host}:{remote_tmp}"], check=True)
        code = remote_code.replace("__PAYLOAD_PATH__", remote_tmp)
        r = subprocess.run(
            ["ssh", "-o", "BatchMode=yes", host, "python3", "-"],
            input=code,
            text=True,
            capture_output=True,
            check=True,
        )
        return json.loads(r.stdout)
    finally:
        try:
            os.unlink(local_tmp)
        except OSError:
            pass
        subprocess.run(
            ["ssh", "-o", "BatchMode=yes", host, f"rm -f {remote_tmp}"],
            capture_output=True,
        )


def main() -> int:
    ap = argparse.ArgumentParser(description="Archive unique iMessage media to backdesk:~/Media/")
    ap.add_argument("--host", default="backdesk", help="SSH host (default: backdesk)")
    ap.add_argument("--min-kb", type=int, default=15, help="Skip media smaller than N KB (default: 15)")
    ap.add_argument("--min-other-kb", type=int, default=100, help="Skip non-media files smaller than N KB (default: 100)")
    ap.add_argument("--dry-run", action="store_true", help="Audit & dedupe only, do not copy files")
    args = ap.parse_args()

    att_root = Path.home() / "Library/Messages/Attachments"
    try:
        next(att_root.iterdir(), None)
    except PermissionError:
        print("BLOCKED BY macOS FULL DISK ACCESS (TCC).", file=sys.stderr)
        print("Run this script from Terminal.app (with Full Disk Access enabled in", file=sys.stderr)
        print("System Settings -> Privacy & Security -> Full Disk Access).", file=sys.stderr)
        return 2

    print(f"[1/5] Scanning {att_root} ...", flush=True)
    min_media_b = args.min_kb * 1024
    min_other_b = args.min_other_kb * 1024

    scanned = 0
    skipped_junk = 0
    candidates = []  # (path, size, mtime, category)
    for dp, _, fns in os.walk(att_root):
        for fn in fns:
            if fn.startswith(".") or "pluginPayloadAttachment" in fn:
                skipped_junk += 1
                continue
            p = Path(dp) / fn
            if p.is_symlink():
                continue
            try:
                st = p.stat()
            except OSError:
                continue
            scanned += 1
            ext = p.suffix.lower()
            if ext in PHOTO_VIDEO_EXTS and st.st_size >= min_media_b:
                candidates.append((p, st.st_size, st.st_mtime, "media"))
            elif ext in OTHER_ARCHIVE_EXTS and st.st_size >= min_other_b:
                candidates.append((p, st.st_size, st.st_mtime, "other"))
            else:
                skipped_junk += 1

    tot_cand_bytes = sum(c[1] for c in candidates)
    print(f"  Found {len(candidates)} qualifying attachments ({tot_cand_bytes/1e9:.3f} GB); skipped {skipped_junk} tiny/junk items.", flush=True)
    if not candidates:
        print("Nothing to archive.")
        return 0

    print("[2/5] Hashing & deduplicating within Messages ...", flush=True)
    unique_by_sha = {}  # sha -> (path, size, mtime, category)
    intra_dupes = 0
    intra_dupe_bytes = 0
    for idx, (p, sz, mt, cat) in enumerate(candidates, 1):
        h = sha256_file(p)
        if h in unique_by_sha:
            intra_dupes += 1
            intra_dupe_bytes += sz
            # Keep earliest mtime for cleaner YYYY/MM sorting
            prev = unique_by_sha[h]
            if mt < prev[2]:
                unique_by_sha[h] = (p, sz, mt, cat)
        else:
            unique_by_sha[h] = (p, sz, mt, cat)
        if idx % 500 == 0:
            print(f"  hashed {idx}/{len(candidates)} ...", flush=True)

    print(f"  Unique within Messages: {len(unique_by_sha)} files ({sum(v[1] for v in unique_by_sha.values())/1e9:.3f} GB); "
          f"intra-Messages dupes skipped: {intra_dupes} ({intra_dupe_bytes/1e9:.3f} GB).", flush=True)

    print(f"[3/5] Checking SHA-256 duplicates against {args.host}:~/Media/ ...", flush=True)
    needed_sizes = sorted({v[1] for v in unique_by_sha.values()})
    remote_check = """
import os, json, hashlib
from pathlib import Path
media = Path.home() / "Media"
sizes = set(json.loads(Path("__PAYLOAD_PATH__").read_text()))
hits = {}
for dp, _, fns in os.walk(media):
    for fn in fns:
        p = os.path.join(dp, fn)
        try:
            st = os.lstat(p)
        except OSError:
            continue
        if (st.st_mode & 0o170000) == 0o100000 and st.st_size in sizes:
            h = hashlib.sha256()
            with open(p, "rb") as f:
                for chunk in iter(lambda: f.read(1024*1024), b""):
                    h.update(chunk)
            hits[h.hexdigest()] = os.path.relpath(p, media)
print(json.dumps(hits))
"""
    existing_sha_map = ssh_python_json(args.host, remote_check, needed_sizes)

    already_in_media = []
    to_archive = []  # (sha, path, size, mtime, category)
    for h, (p, sz, mt, cat) in unique_by_sha.items():
        if h in existing_sha_map:
            already_in_media.append((p, sz, existing_sha_map[h]))
        else:
            to_archive.append((h, p, sz, mt, cat))

    media_new = [x for x in to_archive if x[4] == "media"]
    other_new = [x for x in to_archive if x[4] == "other"]
    print(f"  Already in {args.host}:~/Media/: {len(already_in_media)} files ({sum(x[1] for x in already_in_media)/1e9:.3f} GB) -> SKIPPED", flush=True)
    print(f"  NEW photos/videos to archive: {len(media_new)} files ({sum(x[2] for x in media_new)/1e9:.3f} GB)", flush=True)
    print(f"  NEW PDFs/audio to Extras/iMessage-Files/: {len(other_new)} files ({sum(x[2] for x in other_new)/1e9:.3f} GB)", flush=True)

    if args.dry_run or not to_archive:
        if args.dry_run:
            print("\n[DRY RUN] No files copied.")
        return 0

    print(f"[4/5] Staging & transferring {len(to_archive)} unique files to {args.host}:~/Media/ ...", flush=True)
    # Ask backdesk which relative paths already exist so we never collide/overwrite
    planned = []  # (sha, src_path, sz, rel_dest)
    used_rels = set()
    for h, p, sz, mt, cat in to_archive:
        dt = datetime.fromtimestamp(mt)
        ym = f"{dt.year:04d}/{dt.month:02d}"
        safe_name = p.name.replace("/", "_")
        base_dir = ym if cat == "media" else f"Extras/iMessage-Files/{ym}"
        rel = f"{base_dir}/{safe_name}"
        if rel in used_rels:
            rel = f"{base_dir}/{p.stem}_{h[:8]}{p.suffix}"
        used_rels.add(rel)
        planned.append((h, p, sz, rel))

    check_exists_code = """
import json
from pathlib import Path
media = Path.home() / "Media"
rels = json.loads(Path("__PAYLOAD_PATH__").read_text())
print(json.dumps([r for r in rels if (media / r).exists()]))
"""
    existing_rels = set(ssh_python_json(args.host, check_exists_code, [x[3] for x in planned]))

    final_plan = []
    for h, p, sz, rel in planned:
        if rel in existing_rels:
            pp = Path(rel)
            rel = str(pp.parent / f"{pp.stem}_imsg_{h[:8]}{pp.suffix}")
        final_plan.append((h, p, sz, rel))

    with tempfile.TemporaryDirectory(prefix="imsg_stage_") as td:
        stage = Path(td)
        for h, p, sz, rel in final_plan:
            dst = stage / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(p, dst)
        subprocess.run(
            ["rsync", "-a", "--ignore-existing", "--progress", f"{stage}/", f"{args.host}:~/Media/"],
            check=True,
        )

    print(f"[5/5] Verifying SHA-256 on {args.host}:~/Media/ for all {len(final_plan)} archived files ...", flush=True)
    verify_code = """
import json, hashlib
from pathlib import Path
media = Path.home() / "Media"
rels = json.loads(Path("__PAYLOAD_PATH__").read_text())
out = {}
for r in rels:
    p = media / r
    if not p.is_file():
        out[r] = None
    else:
        h = hashlib.sha256()
        with open(p, "rb") as f:
            for chunk in iter(lambda: f.read(1024*1024), b""):
                h.update(chunk)
        out[r] = [p.stat().st_size, h.hexdigest()]
print(json.dumps(out))
"""
    remote_ver = ssh_python_json(args.host, verify_code, [x[3] for x in final_plan])
    bad = []
    ok_bytes = 0
    for h, p, sz, rel in final_plan:
        rv = remote_ver.get(rel)
        if not rv or rv[0] != sz or rv[1] != h:
            bad.append(rel)
        else:
            ok_bytes += sz

    print("\n================ ARCHIVE RECEIPT ================")
    print(f"Verified on {args.host}:~/Media/: {len(final_plan)-len(bad)}/{len(final_plan)} files ({ok_bytes/1e9:.3f} GB), errors={len(bad)}")
    print(f"Duplicates already in ~/Media/ (skipped): {len(already_in_media)} ({sum(x[1] for x in already_in_media)/1e9:.3f} GB)")
    print(f"Duplicates within Messages (skipped):     {intra_dupes} ({intra_dupe_bytes/1e9:.3f} GB)")
    if bad:
        print("ERRORS:", bad[:10], file=sys.stderr)
        return 1

    # Show top 10 largest archived files (safe to delete from iCloud Messages)
    all_safe_gb = (ok_bytes + sum(x[1] for x in already_in_media) + intra_dupe_bytes) / 1e9
    print(f"\nTotal Messages media now safely on {args.host}:~/Media/: {all_safe_gb:.3f} GB")
    print("Top 10 largest attachments now verified on backdesk:")
    all_backed = [(sz, p.name, rel) for _, p, sz, rel in final_plan] + [(sz, p.name, rel) for p, sz, rel in already_in_media]
    for sz, nm, rel in sorted(all_backed, reverse=True)[:10]:
        print(f"  {sz/1e6:7.1f} MB  {nm}  -> ~/Media/{rel}")
    print("=================================================")
    print("Next: Immich will auto-pick up ~/Media/YYYY/MM/ on its next external library scan.")
    print("You can now safely delete large videos in iPhone -> Settings -> iCloud -> Storage -> Messages.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
