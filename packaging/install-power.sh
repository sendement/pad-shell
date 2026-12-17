#!/bin/sh
# Install the power helper (as root), from the folder this lies in:
#   pkexec sh install-power.sh            remove it: … --remove
# A ryzenadj program put beside it is installed with it.
set -eu
cd "$(dirname "$0")"
units=/etc/systemd/system
if [ "${1:-}" = --remove ]; then
    systemctl disable --now pad-shell-power.socket || true
    systemctl stop pad-shell-power.service || true
    rm -f /usr/local/lib/pad-shell/pad-shell-power /usr/local/lib/pad-shell/ryzenadj $units/pad-shell-power.socket $units/pad-shell-power.service
    rmdir /usr/local/lib/pad-shell 2>/dev/null || true
    systemctl daemon-reload
    exit
fi
install -d -o root -g root -m 755 /usr/local/lib/pad-shell
install -o root -g root -m 755 pad-shell-power /usr/local/lib/pad-shell/pad-shell-power
# ryzenadj, when put beside (AMD: peaks below the firmware's least).
[ ! -f ryzenadj ] || install -o root -g root -m 755 ryzenadj /usr/local/lib/pad-shell/ryzenadj
install -o root -g root -m 644 pad-shell-power.socket pad-shell-power.service $units/
systemctl daemon-reload
systemctl stop pad-shell-power.service
systemctl enable pad-shell-power.socket
systemctl restart pad-shell-power.socket
