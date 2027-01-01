#!/bin/sh
# Run ON backdesk from the repo clone (~/entity-dev/src): build with ~/.rustup toolchain,
# install binaries, and (re)start entity + the connectors timer.
set -e
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
cargo build --release --workspace
mkdir -p ~/entity-dev/bin ~/.config/systemd/user ~/.entity/in
for b in entity entity-wire entity-hands entity-senses entity-notify entity-store entity-compute entity-connect; do
  install -m 755 "target/release/$b" ~/entity-dev/bin/
done
install -m 644 deploy/entity.service ~/.config/systemd/user/entity.service
install -m 644 deploy/entity-connect.service ~/.config/systemd/user/entity-connect.service
install -m 644 deploy/entity-connect.timer ~/.config/systemd/user/entity-connect.timer
install -m 644 deploy/entity-dream.service ~/.config/systemd/user/entity-dream.service
install -m 644 deploy/entity-dream.timer ~/.config/systemd/user/entity-dream.timer
loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable entity entity-connect.timer entity-dream.timer
systemctl --user restart entity
systemctl --user start entity-connect.timer entity-dream.timer
systemctl --user --no-pager status entity | head -6
systemctl --user --no-pager list-timers entity-connect.timer entity-dream.timer
