#!/bin/sh
# Start the Mac node at login (`--no-mind --no-senses --no-depth --wire` by default because
# backdesk owns the 24/7 mind). Streams live Mac coding-agent sessions (`session.seen`) over
# entity-wire to backdesk/iOS and executes remote `session.continue` requests on this Mac.
#   sh deploy/mac-agent.sh enable    write ~/Library/LaunchAgents/dev.entity.run.plist and load it
#   sh deploy/mac-agent.sh disable   unload and remove it
#   sh deploy/mac-agent.sh status
# Set ENTITY_MIND=on to run the mind locally instead.
set -e
label=dev.entity.run
plist="$HOME/Library/LaunchAgents/$label.plist"
case "$1" in
enable)
  bin="${ENTITY_BIN:-$HOME/.cache/cargo-target/release/entity}"
  [ -x "$bin" ] || { echo "no $bin: build it first (taskpolicy -b cargo gc build --release -j 2 -p entity-mind -p entity-wire)"; exit 1; }
  mind_mode="${ENTITY_MIND:-off}"
  mkdir -p "$HOME/Library/LaunchAgents" "$HOME/.entity"
  cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key><array><string>$bin</string><string>run</string><string>--no-ws</string><string>--no-senses</string><string>--no-depth</string><string>--wire</string></array>
  <key>EnvironmentVariables</key><dict>
    <key>ENTITY_DATA</key><string>$HOME/.entity</string>
    <key>ENTITY_MIND</key><string>$mind_mode</string>
    <key>PATH</key><string>$(dirname "$bin"):$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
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
