#!/bin/sh
# Steam's notifications for pad-shell (as root), from the folder this lies in:
#   pkexec sh install-steam.sh            remove it: … --remove
# First the guard: the debugging port of Steam's interface is closed to
# everybody but the helper. Then the helper itself, pad-shell-steam.
# The port is not opened here: the switch in the settings does that. Before
# removing this turn it off and start Steam anew.
set -eu
cd "$(dirname "$0")"
units=/etc/systemd/system lib=/usr/local/lib/pad-shell users=/etc/sysusers.d
if [ "${1:-}" = --remove ]; then
    systemctl disable --now pad-shell-steam.socket || true
    systemctl stop pad-shell-steam.service || true
    systemctl disable --now pad-shell-steam-guard.service || true
    nft destroy table inet pad_shell_steam
    rm -f $units/pad-shell-steam.socket $units/pad-shell-steam.service $units/pad-shell-steam-guard.service \
        $lib/pad-shell-steam $lib/pad-shell-steam-guard $lib/pad-shell-steam.nft $users/pad-shell-steam.conf
    rmdir $lib 2>/dev/null || true
    userdel pad-shell-steam || true
    systemctl daemon-reload
    exit
fi
install -d -o root -g root -m 755 $lib $users
install -o root -g root -m 644 pad-shell-steam.sysusers $users/pad-shell-steam.conf
install -o root -g root -m 644 pad-shell-steam.nft $lib/pad-shell-steam.nft
install -o root -g root -m 755 pad-shell-steam pad-shell-steam-guard $lib/
install -o root -g root -m 644 pad-shell-steam-guard.service pad-shell-steam.service pad-shell-steam.socket $units/
systemd-sysusers $users/pad-shell-steam.conf
systemctl daemon-reload
systemctl enable pad-shell-steam-guard.service pad-shell-steam.socket
systemctl restart pad-shell-steam-guard.service
systemctl stop pad-shell-steam.service
systemctl restart pad-shell-steam.socket
