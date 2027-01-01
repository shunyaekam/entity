#!/usr/bin/env python3
"""Mac Execution Hand (`dev.entity.executor`):
Polls `GET /jobs?machine=mac&status=queued` on backdesk, executes real coding / shell / doc-edit jobs
directly inside Aryan's real Mac project folders, streams live progress + real git diffs back to
`POST /jobs/{id}/update`, and AUTOMATICALLY hands off `claude -> codex` if Claude hits its weekly/rate limit!
"""
from __future__ import annotations

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

HOME = Path.home()
BASE_URL = os.environ.get("ENTITY_BRIDGE_HTTP", "https://backdesk.taild5e967.ts.net:7878").rstrip("/")
CLAUDE_BIN = "/Users/shunyaekam/.local/bin/claude"
CODEX_BIN = "/Users/shunyaekam/.nvm/versions/node/v22.17.1/bin/codex"
SYNC_SCRIPT = "/Users/shunyaekam/Documents/entity/scripts/sync_workspaces.py"
SF_DATALESS = 0x40000000

LIMIT_PATTERNS = re.compile(
    r"(rate.?limit|weekly.?limit|usage.?limit|quota|too many requests|429|overloaded|hit your limit|credit balance)",
    re.IGNORECASE,
)


def token() -> str:
    t = os.environ.get("ENTITY_BRIDGE_TOKEN", "").strip()
    if t:
        return t
    p = HOME / ".entity/secrets/bridge_token"
    return p.read_text().strip() if p.exists() else ""


def api(path: str, method: str = "GET", body: dict | None = None) -> dict:
    headers = {"Accept": "application/json"}
    tok = token()
    if tok:
        headers["Authorization"] = f"Bearer {tok}"
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE_URL + path, data=data, method=method, headers=headers)
    with urllib.request.urlopen(req, timeout=15) as r:
        return json.loads(r.read().decode("utf-8", errors="replace"))


def is_materialized(p: Path) -> bool:
    try:
        st = os.lstat(p)
        return not (getattr(st, "st_flags", 0) & SF_DATALESS)
    except OSError:
        return False


def resolve_cwd(raw: str) -> Path:
    expanded = Path(os.path.expanduser(raw or "~/Documents")).resolve()
    # Handle trailing-space folder like "Dad health " gracefully
    if not expanded.exists():
        cand = Path(str(expanded) + " ")
        if cand.exists():
            return cand
    return expanded if expanded.exists() else (HOME / "Documents")


def safe_git_diff(cwd: Path) -> str:
    try:
        cwd.resolve().relative_to((HOME / "Documents/entity").resolve())
        return ""
    except ValueError:
        pass
    git_head = cwd / ".git/HEAD"
    if not git_head.exists() or not is_materialized(git_head):
        return ""
    try:
        st = subprocess.run(["/usr/bin/git", "-C", str(cwd), "status", "--short"], capture_output=True, text=True, timeout=2.5)
        df = subprocess.run(["/usr/bin/git", "-C", str(cwd), "diff", "--no-color", "--stat"], capture_output=True, text=True, timeout=2.5)
        patch = subprocess.run(["/usr/bin/git", "-C", str(cwd), "diff", "--no-color"], capture_output=True, text=True, timeout=2.5)
        parts = []
        if st.stdout.strip():
            parts.append("=== git status ===\n" + st.stdout.strip())
        if df.stdout.strip():
            parts.append("=== diff stat ===\n" + df.stdout.strip())
        if patch.stdout.strip():
            parts.append("=== unified diff ===\n" + patch.stdout[:7500])
        return "\n\n".join(parts)
    except Exception:
        return ""


def push_update(job_id: str, **kwargs) -> None:
    try:
        api(f"/jobs/{job_id}/update", method="POST", body=kwargs)
    except Exception as e:
        print(f"[update err] {job_id}: {e}", file=sys.stderr)


def stream_proc(job_id: str, cmd: list[str], cwd: Path, timeout_s: int = 300) -> tuple[int, str]:
    env = os.environ.copy()
    env["PATH"] = f"/Users/shunyaekam/.nvm/versions/node/v22.17.1/bin:/Users/shunyaekam/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
    try:
        proc = subprocess.Popen(
        cmd,
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
        )
    except OSError as e:
        return 127, str(e)
    buf: list[str] = []
    batch: list[str] = []
    last_flush = time.time()
    start = time.time()
    assert proc.stdout is not None
    try:
        for raw in proc.stdout:
            line = raw.rstrip("\n")
            if not line:
                continue
            # Pretty-extract Claude stream-json events if present
            display = line
            if line.startswith("{"):
                try:
                    ev = json.loads(line)
                    t = ev.get("type", "")
                    if t == "assistant":
                        for b in (ev.get("message", {}).get("content") or []):
                            if isinstance(b, dict):
                                if b.get("type") == "tool_use":
                                    display = f"▸ {b.get('name')} {str(b.get('input', ''))[:110]}"
                                elif b.get("type") == "text" and b.get("text"):
                                    display = b["text"].strip()[:180]
                    elif t == "result" and ev.get("result"):
                        display = str(ev["result"]).strip()
                    else:
                        display = ""
                except Exception:
                    pass
            if display:
                buf.append(display)
                batch.append(display[:220])
            if batch and (time.time() - last_flush >= 0.8 or len(batch) >= 6):
                push_update(job_id, append_logs=batch)
                batch = []
                last_flush = time.time()
            if time.time() - start > timeout_s:
                proc.kill()
                batch.append(f"[timeout after {timeout_s}s]")
                break
        rc = proc.wait(timeout=10)
    except Exception as e:
        proc.kill()
        rc = -1
        batch.append(f"[exec error: {e}]")
    if batch:
        push_update(job_id, append_logs=batch)
    return rc, "\n".join(buf)[-10000:]


def run_doc_edit(job_id: str, cwd: Path, engine: str, brief: str) -> None:
    """Directly edit a real markdown file on Mac (toggle checkbox or append dated item) — instant & atomic."""
    try:
        spec = json.loads(brief)
    except Exception:
        spec = {"file": "ACTION_PLAN_NOW.md", "text": brief}
    rel = spec.get("file", "").lstrip("/")
    target = (cwd / rel).resolve()
    if not str(target).startswith(str(cwd.resolve())) or not target.exists() or not is_materialized(target):
        push_update(job_id, status="failed", exit_code=1, output=f"Cannot access materialized file: {rel}")
        return
    content = target.read_text(encoding="utf-8", errors="replace")
    if engine == "doc_toggle":
        needle = str(spec.get("line", "")).strip()
        lines = content.splitlines()
        changed = False
        for i, l in enumerate(lines):
            if needle and needle in l:
                if "- [ ]" in l:
                    lines[i] = l.replace("- [ ]", "- [x]", 1)
                    changed = True
                    break
                elif "- [x]" in l or "- [X]" in l:
                    lines[i] = re.sub(r"- \[[xX]\]", "- [ ]", l, count=1)
                    changed = True
                    break
                elif l.lstrip().startswith("- "):
                    lines[i] = l.replace("- ", "- [x] ", 1)
                    changed = True
                    break
        if not changed:
            push_update(job_id, status="failed", exit_code=1, output=f"Line not found in {rel}")
            return
        new_content = "\n".join(lines) + "\n"
    else:
        note = str(spec.get("text", "")).strip()
        stamp = time.strftime("%Y-%m-%d %H:%M")
        new_content = content.rstrip() + f"\n- [ ] [{stamp}] {note}\n"

    tmp = target.with_suffix(target.suffix + ".tmp")
    tmp.write_text(new_content, encoding="utf-8")
    tmp.replace(target)
    push_update(job_id, status="done", exit_code=0, output=f"Updated {rel}", diff=safe_git_diff(cwd))
    subprocess.Popen(["/usr/bin/python3", SYNC_SCRIPT])


def execute_job(job: dict) -> None:
    jid = job["id"]
    cwd = resolve_cwd(job.get("cwd", "~/Documents"))
    engine = (job.get("engine") or "auto").lower()
    brief = job.get("brief", "")
    print(f"[exec] {jid} engine={engine} cwd={cwd}")

    if engine in ("doc_toggle", "doc_append"):
        push_update(jid, status="running", active_engine=engine, append_logs=[f"Editing doc in {cwd.name}…"])
        run_doc_edit(jid, cwd, engine, brief)
        return

    if engine == "shell":
        push_update(jid, status="running", active_engine="shell", append_logs=[f"$ {brief}"])
        rc, out = stream_proc(jid, ["/bin/zsh", "-lc", brief], cwd, timeout_s=120)
        push_update(jid, status="done" if rc == 0 else "failed", exit_code=rc, output=out, diff=safe_git_diff(cwd))
        return

    if engine == "freehand":
        binary = shutil.which("freehand")
        if binary:
            push_update(jid, status="running", active_engine="freehand", append_logs=[f"freehand · mac · {cwd.name}"])
            rc, out = stream_proc(jid, [binary, "-p", brief], cwd, timeout_s=300)
            if rc == 0 and not LIMIT_PATTERNS.search(out) and not re.search(r"\b(not logged in|not authenticated|authentication required|please (?:log|sign) in)\b", out, re.I):
                push_update(jid, status="done", exit_code=0, output=out, diff=safe_git_diff(cwd))
                subprocess.Popen(["/usr/bin/python3", SYNC_SCRIPT])
                return
            push_update(jid, active_engine="claude", handoff_from="freehand", append_logs=["FreeHand unavailable or failed; trying Claude, then Codex."])
        engine = "auto"

    if engine == "codex":
        push_update(jid, status="running", active_engine="codex", append_logs=[f"codex · mac · {cwd.name}"])
        rc, out = stream_proc(jid, [CODEX_BIN, "exec", "--full-auto", brief], cwd, timeout_s=300)
        push_update(jid, status="done" if rc == 0 else "failed", exit_code=rc, output=out, diff=safe_git_diff(cwd))
        subprocess.Popen(["/usr/bin/python3", SYNC_SCRIPT])
        return

    # auto / claude -> automatic weekly-limit handoff to codex!
    push_update(jid, status="running", active_engine="claude", append_logs=[f"claude · mac · {cwd.name}"])
    rc, out = stream_proc(
        jid,
        [CLAUDE_BIN, "-p", "--output-format", "stream-json", "--verbose", "--permission-mode", "acceptEdits", brief],
        cwd,
        timeout_s=300,
    )
    if engine == "auto" and (rc != 0 or LIMIT_PATTERNS.search(out)):
        if LIMIT_PATTERNS.search(out) or rc != 0:
            push_update(
                jid,
                active_engine="codex",
                handoff_from="claude",
                append_logs=["⚡ Claude limit/error detected -> seamlessly handing off to Codex on Mac…"],
            )
            handoff_brief = (
                f"Continuing a job handed off from Claude Code in {cwd}.\n"
                f"Original goal: {brief}\n\n"
                f"Prior partial output (if any):\n{out[-1500:]}\n\n"
                f"Complete the goal cleanly and report verified results."
            )
            rc, out = stream_proc(jid, [CODEX_BIN, "exec", "--full-auto", handoff_brief], cwd, timeout_s=300)

    push_update(jid, status="done" if rc == 0 else "failed", exit_code=rc, output=out, diff=safe_git_diff(cwd))
    subprocess.Popen(["/usr/bin/python3", SYNC_SCRIPT])


def main() -> None:
    once = "--once" in sys.argv
    print(f"mac_executor online -> polling {BASE_URL}/jobs?machine=mac&status=queued")
    while True:
        try:
            res = api("/jobs?machine=mac&status=queued&limit=5")
            jobs = res.get("jobs") or []
            for job in reversed(jobs):  # oldest queued first
                execute_job(job)
        except Exception as e:
            print(f"[poll err] {e}", file=sys.stderr)
        if once:
            break
        time.sleep(1.5)


if __name__ == "__main__":
    main()
