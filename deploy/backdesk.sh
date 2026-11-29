#!/bin/sh
# Run ON backdesk from the repo clone (~/entity-dev/src): build, install binaries, (re)start entity.
set -e
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
cargo build --release --workspace
mkdir -p ~/entity-dev/bin ~/.config/systemd/user
for b in entity entity-wire entity-hands entity-senses entity-notify entity-store entity-compute; do
  install -m 755 "target/release/$b" ~/entity-dev/bin/
done
install -m 644 deploy/entity.service ~/.config/systemd/user/entity.service
loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable entity
systemctl --user restart entity
systemctl --user --no-pager status entity | head -5
