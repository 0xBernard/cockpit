#!/bin/sh
set -eu
umask 077
cd "$(dirname "$0")/.."
[ "$(id -u)" != 0 ] || { echo "Run as the development user, without sudo." >&2; exit 1; }
systemctl --user show-environment >/dev/null
cfg="$HOME/.config/cockpit"
units="$HOME/.config/systemd/user"
bin="$HOME/.local/bin/cockpitd-devbox"
data="$HOME/.local/share/cockpit-devbox"
for file in "$cfg/devbox.key" "$cfg/devbox.toml" "$units/cockpit-devbox.service" "$bin" "$data"; do
  if [ -e "$file" ] || [ -L "$file" ]; then
    echo "Existing installation at $file. See docs/deploy/dev-box.md for updates." >&2
    exit 1
  fi
done
command -v openssl >/dev/null
command -v curl >/dev/null
cargo build --release --locked -p cockpitd
mkdir -p "$cfg" "$units" "$HOME/.local/bin" "$data"
install -m 700 "${CARGO_TARGET_DIR:-target}/release/cockpitd" "$bin"
openssl rand -hex 32 > "$cfg/devbox.key"
printf '[providers]\n\n[daemon]\nauth_token_file = "%s"\n' "$cfg/devbox.key" > "$cfg/devbox.toml"
install -m 600 docs/deploy/cockpit-devbox.service "$units/cockpit-devbox.service"
systemctl --user daemon-reload
systemctl --user enable --now cockpit-devbox.service
for attempt in 1 2 3 4 5 6 7 8 9 10; do
  if systemctl --user is-active --quiet cockpit-devbox.service && [ -s "$data/daemon.json" ] &&
     curl --noproxy '*' -fsS --max-time 2 http://127.0.0.1:7420/api/health >/dev/null 2>&1; then
    echo "Cockpit is listening on 127.0.0.1:7420."
    if [ "$(loginctl show-user "$(id -un)" -p Linger --value)" != yes ]; then
      echo "Enable startup without a login: sudo loginctl enable-linger $(id -un)"
    fi
    exit 0
  fi
  sleep 1
done
echo "Startup failed. Check journalctl --user -u cockpit-devbox.service -n 40" >&2
exit 1
