#!/bin/sh
# Optional: start the Mac half of entity at login (the mind; backdesk runs the rest 24/7).
#   sh deploy/mac-agent.sh enable    write ~/Library/LaunchAgents/dev.entity.run.plist and load it
#   sh deploy/mac-agent.sh disable   unload and remove it
#   sh deploy/mac-agent.sh status
# Off by default. Runs `entity run --wire` with depth from backdesk; logs to ~/.entity/entity.log.
# Env at enable time: ENTITY_BIN (default ~/.cache/cargo-target/release/entity),
# ENTITY_DEPTH_FROM (default ssh:user01@backdesk), ENTITY_CLAUDE (default: the `claude` on PATH).
set -e
label=dev.entity.run
plist="$HOME/Library/LaunchAgents/$label.plist"
case "$1" in
enable)
  bin="${ENTITY_BIN:-$HOME/.cache/cargo-target/release/entity}"
  [ -x "$bin" ] || { echo "no $bin: build it first (cargo build --release)"; exit 1; }
  claude="${ENTITY_CLAUDE:-$(zsh -lic 'whence -p claude' 2>/dev/null | tail -1)}"
  [ -n "$claude" ] || { echo "claude not found: set ENTITY_CLAUDE=/path/to/claude"; exit 1; }
  mkdir -p "$HOME/Library/LaunchAgents" "$HOME/.entity"
  cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key><array><string>$bin</string><string>run</string><string>--wire</string></array>
  <key>EnvironmentVariables</key><dict>
    <key>ENTITY_DATA</key><string>$HOME/.entity</string>
    <key>ENTITY_DEPTH_FROM</key><string>${ENTITY_DEPTH_FROM:-ssh:user01@backdesk}</string>
    <key>ENTITY_CLAUDE</key><string>$claude</string>
    <key>PATH</key><string>$(dirname "$claude"):$(dirname "$bin"):/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Background</string>
  <key>StandardErrorPath</key><string>$HOME/.entity/entity.log</string>
  <key>StandardOutPath</key><string>$HOME/.entity/entity.log</string>
</dict></plist>
EOF
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
  launchctl bootstrap "gui/$(id -u)" "$plist"
  echo "enabled: $plist (log: ~/.entity/entity.log)";;
disable)
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
  rm -f "$plist"
  echo "disabled";;
status)
  launchctl print "gui/$(id -u)/$label" 2>/dev/null | grep -E "state|pid" || echo "not loaded";;
*) echo "usage: sh deploy/mac-agent.sh enable|disable|status"; exit 2;;
esac
