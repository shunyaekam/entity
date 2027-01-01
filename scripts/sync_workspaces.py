#!/usr/bin/env python3
"""Intelligent World-State Collector & Synthesizer for entity (Mac -> backdesk).
Replaces dumb hardcoded folder lists, regex bullet scraping, and raw no-reply email dumps with:
  1. Dynamic activity-ranked project discovery (includes Opportunity Profile / Grad Apps, Physics-Workbench / Toorus,
     Dad Health, Redshift, Secondly, Entity OS, etc. — ranked by REAL Codex/Claude/file recency).
  2. Smart Gmail triage: drops `no-reply@` / marketing / recruiter noise; classifies real alerts vs human replies.
  3. Fingerprint-cached LLM synthesis (`claude -p` -> fallback `codex exec`): actually reads your last 7 days of
     real coding/research sessions + git state + filtered inbox to produce ONE coherent World Model (`world_model`):
       - 1-sentence unified situational awareness (`briefing`)
       - 4-6 REAL active living threads (`threads[]`) with honest reality, smart next action, and causal links!
  4. 100% macOS iCloud `UF_DATALESS`-safe and never overwrites backdesk with an empty snapshot.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

HOME = Path.home()
DOCS = HOME / "Documents"
SF_DATALESS = 0x40000000
CLAUDE_BIN = "/Users/shunyaekam/.local/bin/claude"
CODEX_BIN = "/Users/shunyaekam/.nvm/versions/node/v22.17.1/bin/codex"
WORLD_CACHE = HOME / ".entity/world_model_cache.json"

PROJECT_SPECS = [
    {
        "id": "physics-workbench",
        "name": "Physics · Toorus",
        "rel": "Physics-Workbench",
        "domain": "science",
        "status_files": ["PROJECT-HANDOFF.md", "OPERATIONS.md", "README.md"],
        "thread_match": ["Physics-Workbench"],
    },
    {
        "id": "grad-apps",
        "name": "2027 Grad Apps & OpenU",
        "rel": "Opportunity Profile",
        "domain": "career",
        "status_files": ["2027 Graduate Admissions Research/README.md", "README.md"],
        "thread_match": ["Opportunity Profile", "OpenU"],
    },
    {
        "id": "dad-health",
        "name": "Dad Health",
        "rel": "Dad health ",
        "domain": "care",
        "status_files": ["ACTION_PLAN_NOW.md", "CASE_SUMMARY.md", "QUESTIONS_FOR_TEAM.md"],
        "thread_match": ["Dad health"],
    },
    {
        "id": "entity",
        "name": "Entity OS",
        "rel": "entity",
        "domain": "os",
        "status_files": ["docs/status.md", "docs/vision.md", "README.md"],
        "thread_match": ["/entity"],
    },
    {
        "id": "ecom-mgmt",
        "name": "Secondly · Store & Ads",
        "rel": "Interfaces Inc/code/ecom-mgmt",
        "domain": "commerce",
        "status_files": ["context/current/overview.md", "AGENTS.md", "README.md"],
        "thread_match": ["ecom-mgmt", "Interfaces Inc/code", "secondly"],
    },
    {
        "id": "redshift",
        "name": "Redshift Curvature",
        "rel": "Redshift Curvature Theory",
        "domain": "science",
        "status_files": ["Documentation/REPRODUCIBILITY_AUDIT.md", "README.md"],
        "thread_match": ["Redshift Curvature Theory"],
    },
    {
        "id": "thyroid",
        "name": "Thyroid Plan",
        "rel": "Thyroid",
        "domain": "care",
        "status_files": ["plan/daily-plan.md", "README.md"],
        "thread_match": ["Thyroid"],
    },
    {
        "id": "quantivex",
        "name": "Quantivex",
        "rel": "Quantivex",
        "domain": "data",
        "status_files": ["CURRENT_STATUS.md", "README.md"],
        "thread_match": ["Quantivex"],
    },
    {
        "id": "reel-cinema",
        "name": "3D Reel Cinema",
        "rel": "3d-reel-cinema-lab",
        "domain": "media",
        "status_files": ["README.md"],
        "thread_match": ["3d-reel-cinema-lab", "How Power Lasts"],
    },
    {
        "id": "object-zero",
        "name": "Bottleneck Atlas",
        "rel": "Object Zero Lab",
        "domain": "atlas",
        "status_files": ["README.md"],
        "thread_match": ["Object Zero Lab"],
    },
    {
        "id": "living-lamp",
        "name": "Living Lamp",
        "rel": "living-lamp",
        "domain": "hardware",
        "status_files": ["README.md"],
        "thread_match": ["living-lamp"],
    },
]

NOISE_MAIL_RE = re.compile(
    r"(no-?reply|noreply|newsletter|marketing|unsubscribe|earlycareers|outlier|scalis|conference|altsci|digest|promo|donotreply|substack|post\+|myq|terms of service|indiamart|feedback|medium daily|open mic|notificat|investopedia|forms response|google forms|thanks for filling out|mailing|survey|cd rates)",
    re.IGNORECASE,
)
ALERT_MAIL_RE = re.compile(
    r"(etma-admin|open\.ac\.uk|marked assignment|grade|uoft|utoronto|waterloo|appointment|mychart|lab result|security alert|\[Okidoki9903/|PR run|workflow failed|action required)",
    re.IGNORECASE,
)


def is_materialized(p: Path) -> bool:
    try:
        st = os.lstat(p)
        return stat.S_ISREG(st.st_mode) and not (getattr(st, "st_flags", 0) & SF_DATALESS)
    except OSError:
        return False


def safe_read_text(p: Path, max_bytes: int = 8192) -> str:
    if not is_materialized(p):
        return ""
    try:
        with p.open("rb") as f:
            return f.read(max_bytes).decode("utf-8", errors="replace")
    except OSError:
        return ""


def rel_age(ts: float, now: float) -> str:
    sec = max(0, int(now - ts))
    if sec < 90:
        return f"{sec}s"
    mins = sec // 60
    if mins < 60:
        return f"{mins}m"
    hrs = mins // 60
    if hrs < 48:
        return f"{hrs}h"
    return f"{hrs // 24}d"


def match_project_id(text: str) -> str:
    low = text.lower()
    for spec in PROJECT_SPECS:
        for needle in spec["thread_match"]:
            if needle.lower() in low:
                return spec["id"]
    if "backdesk" in low or "entity" in low:
        return "entity"
    if "master" in low or "physics" in low and "admission" in low:
        return "grad-apps"
    return "entity"


def project_name_for(proj_id: str, fallback: str) -> str:
    for spec in PROJECT_SPECS:
        if spec["id"] == proj_id:
            return spec["name"]
    return Path(fallback).name or "Workspace"


def safe_git_info(p: Path) -> tuple[str, list[str], str]:
    git_marker = p / ".git"
    if git_marker.is_file():
        if not is_materialized(git_marker):
            return "", [], ""
    else:
        git_head = git_marker / "HEAD"
        if not git_head.exists() or not is_materialized(git_head):
            return "", [], ""
    try:
        br = subprocess.run(["/usr/bin/git", "-C", str(p), "rev-parse", "--abbrev-ref", "HEAD"], capture_output=True, text=True, timeout=1.5)
        st = subprocess.run(["/usr/bin/git", "-C", str(p), "status", "--short"], capture_output=True, text=True, timeout=1.5)
        df = subprocess.run(["/usr/bin/git", "-C", str(p), "diff", "--no-color"], capture_output=True, text=True, timeout=1.8)
        branch = br.stdout.strip() if br.returncode == 0 else ""
        dirty = [l.strip() for l in st.stdout.splitlines() if l.strip()][:20] if st.returncode == 0 else []
        diff = df.stdout[:4500] if df.returncode == 0 else ""
        return branch, dirty, diff
    except Exception:
        return "", [], ""


def collect_codex_hands(now: float) -> tuple[list[dict], dict[str, int]]:
    db = HOME / ".codex/state_5.sqlite"
    hands: list[dict] = []
    counts_by_cwd: dict[str, int] = {}
    if not is_materialized(db):
        return hands, counts_by_cwd
    try:
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        cur = con.cursor()
        for cwd, cnt in cur.execute("SELECT cwd, count(*) FROM threads GROUP BY cwd"):
            counts_by_cwd[cwd or ""] = int(cnt)
        rows = cur.execute(
            "SELECT id, cwd, title, updated_at FROM threads WHERE trim(coalesce(title,'')) != '' ORDER BY updated_at DESC LIMIT 28"
        ).fetchall()
        con.close()
    except Exception:
        return hands, counts_by_cwd

    for tid, cwd, title, updated_at in rows:
        cwd = cwd or ""
        ts = float(updated_at or 0)
        clean_title = re.sub(r"\s+", " ", (title or "")).strip()
        if any(s.casefold() in clean_title.casefold() for s in (
            "You are the conscious executive", "Fix 4 concrete issues", "Apply 2 surgical fixes"
        )):
            continue
        proj_id = match_project_id(cwd + " " + clean_title[:120])
        hands.append({
            "id": f"codex:{tid}",
            "engine": "codex",
            "machine": "mac",
            "project_id": proj_id,
            "project_name": project_name_for(proj_id, cwd),
            "title": clean_title[:110],
            "status": "working" if (now - ts) < 1200 else "idle",
            "updated_at": int(ts),
            "age": rel_age(ts, now),
            "cwd": cwd.replace(str(HOME), "~"),
            "preview": [clean_title[:180]],
        })
    return hands, counts_by_cwd


def collect_smart_gmail() -> list[dict]:
    """Filter out no-reply/marketing noise; classify real actionable alerts vs human replies."""
    cache = HOME / ".entity/inbox_cache.json"
    raw_items: list[dict] = []
    gbin = shutil.which("gmail")
    if gbin:
        try:
            res = subprocess.run(
                [gbin, "readonly", "search", "in:inbox is:unread -category:promotions -category:social", "--max", "10"],
                capture_output=True, text=True, timeout=8,
            )
            for line in res.stdout.splitlines():
                m = re.match(r"^([0-9a-f]{12,20})\s+(.{18,34}?)\s{2,}(.{8,48}?)\s{2,}(.+)$", line.strip())
                if m:
                    raw_items.append({
                        "id": m.group(1).strip(),
                        "from": m.group(2).strip(),
                        "subject": m.group(3).strip(),
                        "date": m.group(4).strip(),
                        "source": "gmail",
                    })
            if raw_items:
                cache.parent.mkdir(parents=True, exist_ok=True)
                cache.write_text(json.dumps(raw_items, indent=2))
        except Exception:
            pass
    if not raw_items and cache.exists():
        try:
            raw_items = json.loads(cache.read_text())
        except Exception:
            raw_items = []

    triaged: list[dict] = []
    seen_subjects: set[str] = set()
    for item in raw_items:
        subj_key = re.sub(r"\s+", " ", item["subject"]).strip().lower()[:42]
        if subj_key in seen_subjects:
            continue
        blob = f"{item['from']} {item['subject']}"
        if ALERT_MAIL_RE.search(blob):
            seen_subjects.add(subj_key)
            low = blob.lower()
            item["kind"] = "alert"
            item["can_reply"] = False
            if "open.ac.uk" in low or "uoft" in low or "waterloo" in low or "assignment" in low:
                item["linked_project"] = "grad-apps"
                item["action_label"] = "Check grade / portal"
            elif "mychart" in low or "appointment" in low or "lab result" in low:
                item["linked_project"] = "dad-health"
                item["action_label"] = "Review medical alert"
            elif "okidoki9903" in low or "pr run" in low:
                item["linked_project"] = "physics-workbench"
                item["action_label"] = "Inspect GitHub PR"
            else:
                item["linked_project"] = ""
                item["action_label"] = "Inspect alert"
            triaged.append(item)
        elif NOISE_MAIL_RE.search(blob):
            # Automated spam / newsletter / ToS / survey blast — stay silent!
            continue
        else:
            seen_subjects.add(subj_key)
            item["kind"] = "human"
            item["can_reply"] = True
            item["linked_project"] = ""
            item["action_label"] = "Draft reply"
            triaged.append(item)
    return triaged[:6]


def synthesize_world_model(projects: list[dict], hands: list[dict], inbox: list[dict]) -> dict:
    """Use an actual frontier LLM (cached by state fingerprint) to comprehend how Aryan's real work fits together.
    Produces 1 unified briefing + 4-6 REAL active threads (no dead folders, no regex intro bullets!)."""
    # Build compact real-evidence dossier (last 7 days)
    now = time.time()
    recent_hands = [h for h in hands if (now - h["updated_at"]) < 7 * 86400][:18]
    dossier_obj = {
        "recent_sessions_7d": [
            {"project": h["project_id"], "age": h["age"], "title": h["title"]}
            for h in recent_hands
        ],
        "projects": [
            {
                "id": p["id"], "name": p["name"], "age": p["age"], "branch": p["git_branch"],
                "dirty": len(p["git_dirty"]), "doc": p["status_doc"], "doc_head": p["doc_full"][:360]
            }
            for p in projects
        ],
        "filtered_inbox": [
            {"id": m["id"], "kind": m["kind"], "from": m["from"], "subject": m["subject"], "linked": m.get("linked_project", "")}
            for m in inbox
        ],
    }
    fp = hashlib.sha256(json.dumps(dossier_obj, sort_keys=True).encode()).hexdigest()[:16]

    if WORLD_CACHE.exists():
        try:
            cached = json.loads(WORLD_CACHE.read_text())
            if cached.get("fingerprint") == fp and cached.get("model", {}).get("threads"):
                return cached["model"]
        except Exception:
            pass

    prompt = (
        "You are the conscious executive mind of Aryan's personal OS (`entity`).\n"
        "Read his REAL last-7-days activity below and synthesize ONE coherent, non-bullshit world model.\n"
        "Rules:\n"
        "1. Pick ONLY the 4 to 6 genuinely ACTIVE life/work threads right now (ignore dormant folders untouched for weeks!).\n"
        "2. Speak directly in crisp, terse operational telemetry — NEVER refer to 'Aryan' in the third person (write 'Expanding provider adapters on feat/toorus-platform...', NOT 'Aryan is expanding...').\n"
        "3. For each thread, output:\n"
        "   - `id`: unique slug\n"
        "   - `project_id`: MUST match one of the exact `projects[].id` values from the input (e.g. 'physics-workbench', 'grad-apps', 'entity', 'dad-health', 'redshift', 'ecom-mgmt') so clicking opens that real Mac workspace\n"
        "   - `title`: crisp 2-4 word name reflecting what he is ACTUALLY doing (e.g. 'Toorus 0.3.0', '2027 Grad Apps', 'Entity OS', 'Dad Care Plan')\n"
        "   - `tier`: 'live_now' (active today/tonight), 'needs_you' (real actionable alert or pending decision), or 'active_week'\n"
        "   - `reality`: ONE sharp factual sentence describing the exact live state (never copy README boilerplate!)\n"
        "   - `next_action`: ONE concrete next step (never say 'Draft reply' to an automated notification!)\n"
        "   - `links`: list of other thread `id`s that causally connect to this thread\n"
        "4. Triage `filtered_inbox` into `keep_inbox`: ONLY keep genuine human correspondence directed personally to him OR genuinely actionable alerts (drop newsletters/Substack/essays/blogs like 'God's Film'!). For each kept email return: {\"id\", \"kind\": \"alert\"|\"human\", \"can_reply\": bool, \"linked_thread\": \"<thread id>\", \"action_label\": \"...\"}. It is GOOD and HONEST for `keep_inbox` to be empty or have only 1 alert if no real humans emailed.\n"
        "5. Write `briefing`: ONE razor-sharp sentence (< 120 chars) summarizing what actually matters tonight.\n"
        "Return ONLY valid raw JSON: {\"briefing\": \"...\", \"threads\": [...], \"keep_inbox\": [...]}. No markdown fences.\n\n"
        + json.dumps(dossier_obj, indent=2)
    )

    def parse_model(raw: str) -> dict | None:
        try:
            value = json.loads(raw.strip())
        except (ValueError, TypeError):
            return None
        if (isinstance(value, dict) and isinstance(value.get("briefing"), str)
                and value["briefing"].strip() and isinstance(value.get("threads"), list)
                and value["threads"]):
            return value
        return None

    parsed = None
    env = os.environ.copy()
    env["PATH"] = "/Users/shunyaekam/.nvm/versions/node/v22.17.1/bin:/Users/shunyaekam/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
    if Path(CLAUDE_BIN).exists():
        try:
            r = subprocess.run(
                [CLAUDE_BIN, "-p", "--model", "haiku", "--tools", ""],
                input=prompt, capture_output=True, text=True, timeout=35, env=env,
            )
            if r.returncode == 0:
                parsed = parse_model(r.stdout)
            if not parsed:
                print(f"Claude synthesis failed (exit {r.returncode}): {r.stderr.strip()[:500] or 'invalid JSON'}", file=sys.stderr)
        except Exception as exc:
            print(f"Claude synthesis failed: {exc}", file=sys.stderr)
    if not parsed and Path(CODEX_BIN).exists():
        try:
            with tempfile.TemporaryDirectory(prefix="entity-synthesis-") as tmp:
                output = Path(tmp) / "last-message.json"
                r = subprocess.run(
                    [CODEX_BIN, "exec", "--skip-git-repo-check", "--ephemeral", "-o", str(output), "-"],
                    input=prompt, capture_output=True, text=True, timeout=90, env=env,
                )
                if r.returncode == 0 and output.exists():
                    parsed = parse_model(output.read_text())
                if not parsed:
                    print(f"Codex synthesis failed (exit {r.returncode}): {r.stderr.strip()[-500:] or 'invalid JSON'}", file=sys.stderr)
        except Exception as exc:
            print(f"Codex synthesis failed: {exc}", file=sys.stderr)

    if parsed and isinstance(parsed.get("threads"), list) and parsed["threads"]:
        WORLD_CACHE.parent.mkdir(parents=True, exist_ok=True)
        WORLD_CACHE.write_text(json.dumps({"fingerprint": fp, "updated_at": int(now), "model": parsed}, indent=2))
        return parsed

    # Honest minimal fallback only if both CLIs are offline (never fakes 11 equal cards!)
    top = [p for p in projects if (now - p["updated_at"]) < 7 * 86400][:5]
    return {
        "briefing": f"{len(top)} active threads this week; latest work in {top[0]['name'] if top else 'Mac'}.",
        "threads": [
            {
                "id": p["id"],
                "title": p["name"],
                "tier": "live_now" if (now - p["updated_at"]) < 43200 else "active_week",
                "reality": p["summary"],
                "next_action": f"Open {p['name']} live workspace",
                "links": [],
            }
            for p in top
        ],
    }


def build_snapshot() -> dict:
    now = time.time()
    hands, codex_counts = collect_codex_hands(now)
    inbox = collect_smart_gmail()

    projects = []
    for spec in PROJECT_SPECS:
        p = DOCS / spec["rel"]
        if not p.exists():
            continue
        entries = []
        latest_mtime = 0.0
        try:
            for child in p.iterdir():
                if child.name.startswith("."):
                    continue
                try:
                    st = os.lstat(child)
                except OSError:
                    continue
                latest_mtime = max(latest_mtime, st.st_mtime)
                entries.append((st.st_mtime, child.name, stat.S_ISDIR(st.st_mode)))
        except OSError:
            continue

        entries.sort(key=lambda x: x[0], reverse=True)
        recent_files = [{"name": n, "dir": d, "age": rel_age(mt, now)} for mt, n, d in entries[:6]]

        status_doc = ""
        doc_full = ""
        for rel_doc in spec["status_files"]:
            txt = safe_read_text(p / rel_doc, max_bytes=8192)
            if txt:
                status_doc = rel_doc
                doc_full = txt[:4500]
                break

        git_branch, git_dirty, git_diff = safe_git_info(p)
        proj_hands = [h for h in hands if h["project_id"] == spec["id"]]
        if proj_hands:
            latest_mtime = max(latest_mtime, float(proj_hands[0]["updated_at"]))

        thread_count = sum(
            cnt for cwd, cnt in codex_counts.items()
            if any(n.lower() in cwd.lower() for n in spec["thread_match"])
        )

        # Real summary = latest real Codex thread title if recent, NOT boilerplate README!
        if proj_hands and (now - proj_hands[0]["updated_at"]) < 7 * 86400:
            summary = proj_hands[0]["title"]
        else:
            summary = f"{len(entries)} items · last touched {rel_age(latest_mtime, now)} ago"

        age_sec = max(0.0, now - latest_mtime) if latest_mtime else 9e9
        state = "working" if age_sec < 3600 * 6 else "active" if age_sec < 86400 * 4 else "idle"

        projects.append({
            "id": spec["id"],
            "name": spec["name"],
            "domain": spec["domain"],
            "machine": "mac",
            "path": f"~/Documents/{spec['rel'].strip()}",
            "state": state,
            "updated_at": int(latest_mtime),
            "age": rel_age(latest_mtime, now) if latest_mtime else "—",
            "status_doc": status_doc,
            "doc_full": doc_full,
            "git_branch": git_branch,
            "git_dirty": git_dirty,
            "git_diff": git_diff,
            "summary": summary,
            "open_loops": [],
            "recent_files": recent_files,
            "metrics": [
                {"label": "threads", "value": str(thread_count)},
                {"label": "dirty", "value": str(len(git_dirty))},
                {"label": "touched", "value": rel_age(latest_mtime, now) if latest_mtime else "—"},
            ],
            "hands_count": len(proj_hands),
        })

    projects.sort(key=lambda pr: -pr["updated_at"])
    world_model = synthesize_world_model(projects, hands, inbox)

    # Apply LLM executive inbox filter if provided (drops Substack essays / newsletters disguised as humans!)
    if isinstance(world_model.get("keep_inbox"), list):
        keep_map = {k.get("id"): k for k in world_model["keep_inbox"] if isinstance(k, dict) and k.get("id")}
        filtered_inbox = []
        for m in inbox:
            if m["id"] in keep_map:
                k = keep_map[m["id"]]
                m["kind"] = k.get("kind", m.get("kind", "alert"))
                m["can_reply"] = bool(k.get("can_reply", m["kind"] == "human"))
                if k.get("linked_thread"):
                    m["linked_project"] = k["linked_thread"]
                if k.get("action_label"):
                    m["action_label"] = k["action_label"]
                filtered_inbox.append(m)
        inbox = filtered_inbox

    # Enrich matching projects with LLM-synthesized reality + next_action + tier
    by_proj = {}
    for t in world_model.get("threads", []):
        pid = t.get("project_id") or t.get("id")
        if pid and pid not in by_proj:
            by_proj[pid] = t
    for pr in projects:
        if pr["id"] in by_proj:
            t = by_proj[pr["id"]]
            pr["summary"] = t.get("reality") or pr["summary"]
            if t.get("next_action"):
                pr["open_loops"] = [t["next_action"]]
            if t.get("tier") == "live_now":
                pr["state"] = "working"
            elif t.get("tier") == "needs_you":
                pr["state"] = "needs"

    return {
        "generated_at": int(now),
        "machine": "mac",
        "world_model": world_model,
        "projects": projects,
        "hands": hands,
        "inbox": inbox,
    }


def push_snapshot(snap: dict) -> None:
    if not snap.get("projects"):
        print("skipping push: 0 projects readable")
        return
    url = os.environ.get("ENTITY_BRIDGE_HTTP", "https://backdesk.taild5e967.ts.net:7878").rstrip("/")
    tok = os.environ.get("ENTITY_BRIDGE_TOKEN", "").strip()
    if not tok:
        p = HOME / ".entity/secrets/bridge_token"
        if p.exists():
            tok = p.read_text().strip()
    body = json.dumps(snap).encode("utf-8")
    req = urllib.request.Request(
        f"{url}/workspace/snapshot",
        data=body,
        method="POST",
        headers={
            "Content-Type": "application/json",
            **({"Authorization": f"Bearer {tok}"} if tok else {}),
        },
    )
    with urllib.request.urlopen(req, timeout=12) as resp:
        print(f"pushed intelligent snapshot: HTTP {resp.status} ({len(body)} bytes)")


if __name__ == "__main__":
    snap = build_snapshot()
    if "--dry-run" in sys.argv:
        print("=== WORLD MODEL ===")
        print(json.dumps(snap["world_model"], indent=2))
        print("\n=== SMART TRIAGED INBOX ===")
        print(json.dumps(snap["inbox"], indent=2))
    else:
        push_snapshot(snap)
