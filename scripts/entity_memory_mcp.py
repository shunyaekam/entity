#!/usr/bin/env python3
"""Portable Entity Memory MCP Server (stdio JSON-RPC 2.0, zero external dependencies).
Connects Claude Code, Codex, Gemini, Cursor, or any MCP client to one shared, user-owned
Bitter-Lesson L0/L1/L2 memory store on entity's bridge (`backdesk` or localhost).

Tools exposed:
  - entity_forage_search(query, limit?) : L1 high-scent search across L2 event log, 41k files & L0 facts
  - entity_forage_sql(sql)              : Read-only SQL epistemic foraging over `events_raw` / `events_fts`
  - entity_workspace()                  : Live projects, open loops, and agent hands across machines
  - entity_l0_set(key, value, source?)  : Store/supersede a materialized L0 hot fact with provenance
  - entity_l0_invalidate(key, reason?)  : Invalidate a stale L0 fact so it never haunts future sessions
  - entity_runs(limit?)                 : Inspect recent AMS Explore -> Judge reversible run traces
  - entity_delegation()                 : Read active standing delegation rules
"""
from __future__ import annotations

import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

BASE_URL = os.environ.get("ENTITY_BRIDGE_HTTP", "https://backdesk.taild5e967.ts.net:7878").rstrip("/")


def load_token() -> str:
    t = os.environ.get("ENTITY_BRIDGE_TOKEN", "").strip()
    if t:
        return t
    p = Path.home() / ".entity/secrets/bridge_token"
    return p.read_text().strip() if p.exists() else ""


def api(path: str, method: str = "GET", body: dict | None = None) -> dict:
    tok = load_token()
    headers = {"Accept": "application/json"}
    if tok:
        headers["Authorization"] = f"Bearer {tok}"
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE_URL + path, data=data, method=method, headers=headers)
    with urllib.request.urlopen(req, timeout=15) as r:
        return json.loads(r.read().decode("utf-8", errors="replace"))


TOOLS = [
    {
        "name": "entity_forage_search",
        "description": "High-scent L1 search across Entity's lossless L2 immutable event log, 41k indexed files, and active L0 hot facts.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search keywords or topic"},
                "limit": {"type": "integer", "description": "Max hits per bucket (default 12)"},
            },
            "required": ["query"],
        },
    },
    {
        "name": "entity_forage_sql",
        "description": "Run read-only SQL (SELECT/WITH) directly over Entity's lossless event log (`events_raw(id,ts,node,source,kind,body)` and `events_fts`).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sql": {"type": "string", "description": "Read-only SQLite SELECT or WITH query"},
            },
            "required": ["sql"],
        },
    },
    {
        "name": "entity_workspace",
        "description": "Get live projects, status summaries, open loops, and active Codex/Claude hands across machines.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "entity_l0_set",
        "description": "Set or supersede a materialized L0 hot-cache fact with source provenance (e.g. event:id or file path).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "key": {"type": "string"},
                "value": {"type": "string"},
                "source": {"type": "string"},
                "ttl_hours": {"type": "integer"},
            },
            "required": ["key", "value"],
        },
    },
    {
        "name": "entity_l0_invalidate",
        "description": "Invalidate a stale or corrected L0 hot-cache fact.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "key": {"type": "string"},
                "reason": {"type": "string"},
            },
            "required": ["key"],
        },
    },
    {
        "name": "entity_runs",
        "description": "List recent AMS Explore -> Independent Judge reversible run traces.",
        "inputSchema": {
            "type": "object",
            "properties": {"limit": {"type": "integer"}},
        },
    },
    {
        "name": "entity_delegation",
        "description": "List owner-approved standing delegation rules (what may auto-run vs what requires ✓).",
        "inputSchema": {"type": "object", "properties": {}},
    },
]


def call_tool(name: str, args: dict) -> dict:
    if name == "entity_forage_search":
        q = urllib.parse.quote(str(args.get("query", "")))
        lim = int(args.get("limit", 12))
        return api(f"/forage?q={q}&limit={lim}")
    if name == "entity_forage_sql":
        sql = urllib.parse.quote(str(args.get("sql", "")))
        return api(f"/forage?sql={sql}")
    if name == "entity_workspace":
        return api("/workspace")
    if name == "entity_l0_set":
        return api("/forage/l0", method="POST", body={
            "key": args.get("key", ""),
            "value": args.get("value", ""),
            "source": args.get("source", "mcp"),
            "ttl_hours": args.get("ttl_hours"),
        })
    if name == "entity_l0_invalidate":
        return api("/forage/l0", method="POST", body={
            "action": "invalidate",
            "key": args.get("key", ""),
            "reason": args.get("reason", "mcp_invalidated"),
        })
    if name == "entity_runs":
        return api(f"/runs?limit={int(args.get('limit', 10))}")
    if name == "entity_delegation":
        return api("/delegation")
    raise ValueError(f"unknown tool: {name}")


def send(obj: dict) -> None:
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def main() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception:
            continue
        rid = req.get("id")
        method = req.get("method", "")
        if method == "initialize":
            send({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "entity-memory", "version": "1.0.0"},
                },
            })
        elif method == "notifications/initialized":
            continue
        elif method == "tools/list":
            send({"jsonrpc": "2.0", "id": rid, "result": {"tools": TOOLS}})
        elif method == "tools/call":
            params = req.get("params") or {}
            try:
                res = call_tool(params.get("name", ""), params.get("arguments") or {})
                send({
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {"content": [{"type": "text", "text": json.dumps(res, indent=2)}]},
                })
            except Exception as e:
                send({
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {"content": [{"type": "text", "text": f"error: {e}"}], "isError": True},
                })
        elif rid is not None:
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"unknown method {method}"}})


if __name__ == "__main__":
    main()
