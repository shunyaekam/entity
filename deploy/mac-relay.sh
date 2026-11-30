#!/bin/sh
# Relay the Mac's live agent logs (~/.claude/projects, ~/.codex/sessions, ~/.gemini, Cursor)
# and Chrome history/bookmarks to backdesk:~/.entity/in/mac-live/.
#   sh deploy/mac-relay.sh run       run one incremental pass + rsync to backdesk now
#   sh deploy/mac-relay.sh enable    write ~/Library/LaunchAgents/dev.entity.relay.plist and load it
#   sh deploy/mac-relay.sh disable   unload and remove it
#   sh deploy/mac-relay.sh status    show launchd state and recent log
# Off by default. Runs `entity-connect --live --no-mirror` under taskpolicy -b (cool on laptop),
# writing records into ~/.entity/self/<origin>/ and syncing them append-only (no --delete) via
# rsync over ssh to backdesk:~/.entity/in/mac-live/.
# Env: ENTITY_CONNECT_BIN, ENTITY_DATA (~/.entity), ENTITY_RELAY_HOST (backdesk),
# ENTITY_RELAY_DIR (.entity/in/mac-live), ENTITY_RELAY_ORIGIN (mac), ENTITY_RELAY_EVERY (900s).
set -e
label=dev.entity.relay
plist="$HOME/Library/LaunchAgents/$label.plist"
self_script="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
data="${ENTITY_DATA:-$HOME/.entity}"
origin="${ENTITY_RELAY_ORIGIN:-mac}"
host="${ENTITY_RELAY_HOST:-backdesk}"
rdir="${ENTITY_RELAY_DIR:-.entity/in/mac-live}"

find_bin() {
  if [ -n "$ENTITY_CONNECT_BIN" ] && [ -x "$ENTITY_CONNECT_BIN" ]; then
    echo "$ENTITY_CONNECT_BIN"; return
  fi
  for p in \
    "$HOME/.cache/cargo-target/release/entity-connect" \
    "$HOME/.cache/cargo-target/debug/entity-connect" \
    "$(command -v entity-connect 2>/dev/null || true)"; do
    if [ -n "$p" ] && [ -x "$p" ]; then echo "$p"; return; fi
  done
  return 1
}

run_once() {
  bin="$(find_bin)" || { echo "entity-connect not found: build with 'taskpolicy -b cargo gc build -j 2 -p entity-connectors'"; exit 1; }
  mkdir -p "$data"
  lock="$data/.relay.lock"
  if ! mkdir "$lock" 2>/dev/null; then
    old_pid="$(cat "$lock/pid" 2>/dev/null || true)"
    if [ -n "$old_pid" ] && kill -0 "$old_pid" 2>/dev/null; then
      echo "mac-relay: another run is in progress (pid $old_pid)"
      exit 0
    fi
    rm -rf "$lock" && mkdir "$lock"
  fi
  echo "$$" > "$lock/pid"
  trap 'rm -rf "$lock" 2>/dev/null || true' EXIT INT TERM

  ts="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"
  echo "=== mac-relay $ts (origin=$origin -> $host:~/$rdir) ==="
  rc=0
  if command -v taskpolicy >/dev/null 2>&1; then
    ENTITY_DATA="$data" ENTITY_SELF="$data/self" \
      taskpolicy -b "$bin" --live --no-mirror --origin "$origin" || rc=$?
  else
    ENTITY_DATA="$data" ENTITY_SELF="$data/self" \
      "$bin" --live --no-mirror --origin "$origin" || rc=$?
  fi

  # Sync derived records + connector state/health to backdesk (append-only: never --delete).
  ssh -o BatchMode=yes -o ConnectTimeout=10 "$host" "mkdir -p ~/$rdir/self ~/$rdir/connectors"
  if [ -d "$data/self/$origin" ]; then
    rsync -az --partial --timeout=30 "$data/self/$origin/" "$host:$rdir/self/"
  fi
  if [ -d "$data/connectors" ]; then
    rsync -az --partial --timeout=30 "$data/connectors/" "$host:$rdir/connectors/"
  fi
  echo "mac-relay: synced to $host:~/$rdir/ (connect exit=$rc)"
  exit "$rc"
}

case "$1" in
run)
  run_once;;
enable)
  bin="$(find_bin)" || { echo "entity-connect not found: build with 'taskpolicy -b cargo gc build -j 2 -p entity-connectors'"; exit 1; }
  every="${ENTITY_RELAY_EVERY:-900}"
  mkdir -p "$HOME/Library/LaunchAgents" "$data"
  # Copy outside ~/Documents so macOS launchd TCC never blocks /bin/sh from reading the script.
  installed="$data/mac-relay.sh"
  install -m 755 "$self_script" "$installed"
  cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key><array><string>/bin/sh</string><string>$installed</string><string>run</string></array>
  <key>EnvironmentVariables</key><dict>
    <key>ENTITY_DATA</key><string>$data</string>
    <key>ENTITY_CONNECT_BIN</key><string>$bin</string>
    <key>ENTITY_RELAY_HOST</key><string>$host</string>
    <key>ENTITY_RELAY_DIR</key><string>$rdir</string>
    <key>ENTITY_RELAY_ORIGIN</key><string>$origin</string>
    <key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>StartInterval</key><integer>$every</integer>
  <key>ProcessType</key><string>Background</string>
  <key>LowPriorityBackgroundIO</key><true/>
  <key>Nice</key><integer>15</integer>
  <key>StandardErrorPath</key><string>$data/relay.log</string>
  <key>StandardOutPath</key><string>$data/relay.log</string>
</dict></plist>
EOF
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
  launchctl bootstrap "gui/$(id -u)" "$plist"
  echo "enabled: $plist (every ${every}s, log: $data/relay.log)";;
disable)
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
  rm -f "$plist"
  echo "disabled";;
status)
  launchctl print "gui/$(id -u)/$label" 2>/dev/null | grep -E "state|pid|last exit" || echo "not loaded"
  if [ -f "$data/relay.log" ]; then
    echo "--- last log ($data/relay.log) ---"
    tail -n 10 "$data/relay.log"
  fi;;
*)
  echo "usage: sh deploy/mac-relay.sh enable|disable|status|run"; exit 2;;
esac
