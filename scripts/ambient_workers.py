#!/usr/bin/env python3
"""Modular `bg` Ambient Diff Workers (Truffle BackgroundWorkerApp pattern, open-source & dataless-safe).
Fingerprints real local signals on Mac (disk pressure, real project status changes, care action plans,
Quantivex archive freshness) and emits `POST /ambient/diff` to entity's bridge ONLY when a fingerprint
actually changes — keeping the main channel quiet while preserving lossless L2 history.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import stat
import sys
import time
import urllib.request
from pathlib import Path

HOME = Path.home()
DOCS = HOME / "Documents"
STATE_PATH = HOME / ".entity/ambient_fingerprints.json"
SF_DATALESS = 0x40000000


def is_materialized(p: Path) -> bool:
    try:
        st = os.lstat(p)
        if getattr(st, "st_flags", 0) & SF_DATALESS:
            return False
        return stat.S_ISREG(st.st_mode)
    except OSError:
        return False


def sha_short(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8", errors="replace")).hexdigest()[:16]


def load_state() -> dict:
    if STATE_PATH.exists():
        try:
            return json.loads(STATE_PATH.read_text())
        except Exception:
            pass
    return {}


def save_state(st: dict) -> None:
    STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE_PATH.with_suffix(".tmp")
    tmp.write_text(json.dumps(st, indent=2))
    tmp.replace(STATE_PATH)


def collect_signals() -> list[dict]:
    signals: list[dict] = []

    # 1. MacBook disk space sentinel (high priority only if < 25 GiB free)
    du = shutil.disk_usage("/")
    free_gb = round(du.free / (1024**3), 1)
    bucket = "critical" if free_gb < 20 else "warn" if free_gb < 35 else "ok"
    signals.append({
        "id": "mac.disk",
        "source": "ambient.disk",
        "fingerprint": f"{bucket}:{int(free_gb // 5)}",
        "priority": "high" if bucket == "critical" else "normal",
        "wake": bucket == "critical",
        "summary": f"MacBook free space: {free_gb} GiB ({bucket})",
        "uris": ["file:///"],
    })

    # 2. Key active project docs watcher (Dad Health, Thyroid, Secondly, Physics, Redshift, Quantivex)
    watch_docs = [
        ("dad-health", "Dad health /ACTION_PLAN_NOW.md", "high"),
        ("dad-health-case", "Dad health /CASE_SUMMARY.md", "normal"),
        ("thyroid-plan", "Thyroid/plan/daily-plan.md", "normal"),
        ("secondly-overview", "Interfaces Inc/code/ecom-mgmt/context/current/overview.md", "normal"),
        ("physics-readme", "Physics-Workbench/README.md", "normal"),
        ("redshift-audit", "Redshift Curvature Theory/Documentation/REPRODUCIBILITY_AUDIT.md", "normal"),
        ("quantivex-status", "Quantivex/CURRENT_STATUS.md", "normal"),
    ]
    for wid, rel, prio in watch_docs:
        p = DOCS / rel
        if not is_materialized(p):
            continue
        try:
            st = os.lstat(p)
            fp = f"{int(st.st_mtime)}:{st.st_size}"
            head = p.read_text(errors="replace")[:260].replace("\n", " ").strip()
            signals.append({
                "id": f"doc.{wid}",
                "source": f"ambient.{wid}",
                "fingerprint": fp,
                "priority": prio,
                "wake": False,  # Quiet by default unless explicitly escalated
                "summary": f"Updated {rel}: {head[:160]}",
                "uris": [f"file://{p}"],
            })
        except OSError:
            continue

    # 3. Active Codex/Claude burst detector
    db = HOME / ".codex/state_5.sqlite"
    if is_materialized(db):
        try:
            st = os.lstat(db)
            signals.append({
                "id": "mac.codex_activity",
                "source": "ambient.codex",
                "fingerprint": str(int(st.st_mtime // 300)),
                "priority": "low",
                "wake": False,
                "summary": f"Codex local thread store updated at {time.strftime('%H:%M', time.localtime(st.st_mtime))}",
                "uris": [f"file://{db}"],
            })
        except OSError:
            pass

    return signals


def push_diff(sig: dict) -> bool:
    url = os.environ.get("ENTITY_BRIDGE_HTTP", "https://backdesk.taild5e967.ts.net:7878").rstrip("/")
    tok = os.environ.get("ENTITY_BRIDGE_TOKEN", "").strip()
    if not tok:
        tp = HOME / ".entity/secrets/bridge_token"
        if tp.exists():
            tok = tp.read_text().strip()
    body = json.dumps(sig).encode("utf-8")
    req = urllib.request.Request(
        f"{url}/ambient/diff",
        data=body,
        method="POST",
        headers={
            "Content-Type": "application/json",
            **({"Authorization": f"Bearer {tok}"} if tok else {}),
        },
    )
    with urllib.request.urlopen(req, timeout=10) as r:
        return r.status == 200


def main() -> None:
    dry = "--dry-run" in sys.argv
    prev = load_state()
    sigs = collect_signals()
    changed = 0
    for sig in sigs:
        sid = sig["id"]
        fp = sig["fingerprint"]
        if prev.get(sid) == fp:
            continue
        changed += 1
        if dry:
            print(f"[DRY DIFF] {sid} ({sig['priority']}): {sig['summary']}")
        else:
            try:
                if push_diff(sig):
                    prev[sid] = fp
                    print(f"[PUSHED] {sid}: {sig['summary']}")
            except Exception as e:
                print(f"[ERR] {sid}: {e}", file=sys.stderr)
    if not dry:
        save_state(prev)
    print(f"ambient scan complete: {len(sigs)} watched, {changed} changed")


if __name__ == "__main__":
    main()
