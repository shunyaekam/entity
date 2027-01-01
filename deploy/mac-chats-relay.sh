#!/bin/sh
# Lightweight, additive Mac -> Backdesk AI chat relay (no Apple Notes, no Chrome).
# Mirrors only read-only chat transcripts & safe SQLite snapshots into
# backdesk:~/.entity/in/mac-home/ so Entity's unified FTS5 index & /chats UI on
# Backdesk see BOTH Mac and Backdesk chats (Antigravity, Codex, Claude, T3, Gemini, Hermes).
#
#   sh deploy/mac-chats-relay.sh run      run one incremental pass now
#   sh deploy/mac-chats-relay.sh enable   install & load ~/Library/LaunchAgents/dev.entity.chats-relay.plist (every 5 min)
#   sh deploy/mac-chats-relay.sh disable  unload and remove the LaunchAgent
#   sh deploy/mac-chats-relay.sh status   show launchd state and recent log
set -e

label="dev.entity.chats-relay"
plist="$HOME/Library/LaunchAgents/$label.plist"
self_script="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
data="${ENTITY_DATA:-$HOME/.entity}"
stage="$data/relay-stage"
host="${ENTITY_RELAY_HOST:-backdesk}"
rdir="${ENTITY_CHATS_RELAY_DIR:-.entity/in/mac-home}"
every="${ENTITY_CHATS_RELAY_EVERY:-300}"

snapshot_sqlite() {
  src="$1"
  dst="$2"
  [ -f "$src" ] || return 0
  mkdir -p "$(dirname "$dst")"
  tmp="${dst}.tmp.$$"
  if command -v sqlite3 >/dev/null 2>&1; then
    if sqlite3 "$src" ".timeout 2000" ".backup '$tmp'" 2>/dev/null; then
      mv -f "$tmp" "$dst"
      return 0
    fi
    rm -f "$tmp"
  fi
  cp "$src" "$tmp" && mv -f "$tmp" "$dst"
}

run_once() {
  mkdir -p "$data" "$stage"
  lock="$data/.chats-relay.lock"
  if ! mkdir "$lock" 2>/dev/null; then
    old_pid="$(cat "$lock/pid" 2>/dev/null || true)"
    if [ -n "$old_pid" ] && kill -0 "$old_pid" 2>/dev/null; then
      exit 0
    fi
    rm -rf "$lock" && mkdir "$lock"
  fi
  echo "$$" > "$lock/pid"
  trap 'rm -rf "$lock" 2>/dev/null || true' EXIT INT TERM

  ts="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"
  echo "=== mac-chats-relay $ts -> $host:~/$rdir ==="

  # Safe point-in-time SQLite snapshots (never rsync a live WAL DB mid-write)
  snapshot_sqlite "$HOME/.gemini/antigravity/conversation_summaries.db" "$stage/.gemini/antigravity/conversation_summaries.db"
  snapshot_sqlite "$HOME/.gemini/antigravity-cli/conversation_summaries.db" "$stage/.gemini/antigravity-cli/conversation_summaries.db"
  snapshot_sqlite "$HOME/.t3/userdata/statev2.sqlite" "$stage/.t3/userdata/statev2.sqlite"

  # Ensure remote target dirs exist
  ssh -o BatchMode=yes -o ConnectTimeout=8 "$host" "mkdir -p ~/$rdir/.gemini/antigravity/brain ~/$rdir/.gemini/antigravity-cli/cache ~/$rdir/.gemini/tmp ~/$rdir/.codex ~/$rdir/.claude/projects ~/$rdir/.t3/userdata"

  RSYNC="rsync -az --timeout=20"
  if command -v taskpolicy >/dev/null 2>&1; then
    RSYNC="taskpolicy -b $RSYNC"
  fi

  # 1. Safe SQLite snapshots
  $RSYNC "$stage/" "$host:~/$rdir/"

  # 2. Antigravity plain JSONL transcripts only (skip giant .db blobs & media caches)
  if [ -d "$HOME/.gemini/antigravity/brain" ]; then
    $RSYNC --prune-empty-dirs \
      --include='*/' \
      --include='transcript.jsonl' \
      --include='transcript_full.jsonl' \
      --exclude='*' \
      "$HOME/.gemini/antigravity/brain/" "$host:~/$rdir/.gemini/antigravity/brain/"
  fi
  if [ -f "$HOME/.gemini/antigravity-cli/cache/last_conversations.json" ]; then
    $RSYNC "$HOME/.gemini/antigravity-cli/cache/last_conversations.json" "$host:~/$rdir/.gemini/antigravity-cli/cache/"
  fi

  # 3. Codex sessions + titles
  if [ -d "$HOME/.codex/sessions" ]; then
    $RSYNC --include='*/' --include='rollout-*.jsonl' --exclude='*' \
      "$HOME/.codex/sessions/" "$host:~/$rdir/.codex/sessions/"
  fi
  if [ -f "$HOME/.codex/session_index.jsonl" ]; then
    $RSYNC "$HOME/.codex/session_index.jsonl" "$host:~/$rdir/.codex/"
  fi

  # 4. Claude Code project transcripts
  if [ -d "$HOME/.claude/projects" ]; then
    $RSYNC --include='*/' --include='*.jsonl' --exclude='*' \
      "$HOME/.claude/projects/" "$host:~/$rdir/.claude/projects/"
  fi

  # 5. Gemini CLI chats + projects map
  if [ -d "$HOME/.gemini/tmp" ]; then
    $RSYNC --prune-empty-dirs --include='*/' --include='session-*.json' --include='session-*.jsonl' --exclude='*' \
      "$HOME/.gemini/tmp/" "$host:~/$rdir/.gemini/tmp/"
  fi
  if [ -f "$HOME/.gemini/projects.json" ]; then
    $RSYNC "$HOME/.gemini/projects.json" "$host:~/$rdir/.gemini/"
  fi

  echo "=== mac-chats-relay done $(date -u '+%Y-%m-%dT%H:%M:%SZ') ==="
}

case "${1:-run}" in
  run) run_once ;;
  enable)
    mkdir -p "$HOME/Library/LaunchAgents" "$data"
    cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key>
  <array><string>/bin/sh</string><string>$self_script</string><string>run</string></array>
  <key>StartInterval</key><integer>$every</integer>
  <key>RunAtLoad</key><true/>
  <key>LowPriorityBackgroundIO</key><true/>
  <key>StandardOutPath</key><string>$data/chats-relay.log</string>
  <key>StandardErrorPath</key><string>$data/chats-relay.log</string>
</dict>
</plist>
EOF
    launchctl bootout "gui/$(id -u)" "$plist" 2>/dev/null || true
    launchctl bootstrap "gui/$(id -u)" "$plist"
    echo "enabled $label (every ${every}s)"
    ;;
  disable)
    launchctl bootout "gui/$(id -u)" "$plist" 2>/dev/null || true
    rm -f "$plist"
    echo "disabled $label"
    ;;
  status)
    launchctl list "$label" 2>/dev/null || echo "$label not loaded"
    tail -n 15 "$data/chats-relay.log" 2>/dev/null || true
    ;;
  *)
    echo "usage: sh $0 [run|enable|disable|status]" >&2
    exit 2
    ;;
esac
