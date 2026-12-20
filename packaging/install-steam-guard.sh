#!/bin/sh
# Close the debugging port of Steam's interface to everybody but pad-shell's
# helper (as root), from the folder this lies in:
#   pkexec sh install-steam-guard.sh      remove it: … --remove
# It does not open the port. Before removing it, see that Steam does not:
# no .cef-enable-remote-debugging in its folder, and Steam started anew.
set -eu
cd "$(dirname "$0")"
units=/etc/systemd/system lib=/usr/local/lib/pad-shell users=/etc/sysusers.d
if [ "${1:-}" = --remove ]; then
    systemctl disable --now pad-shell-steam-guard.service || true
    nft destroy table inet pad_shell_steam
    rm -f $units/pad-shell-steam-guard.service $lib/pad-shell-steam.nft $users/pad-shell-steam.conf
    rmdir $lib 2>/dev/null || true
    userdel pad-shell-steam || true
    systemctl daemon-reload
    exit
fi
install -d -o root -g root -m 755 $lib $users
install -o root -g root -m 644 pad-shell-steam.sysusers $users/pad-shell-steam.conf
install -o root -g root -m 644 pad-shell-steam.nft $lib/pad-shell-steam.nft
install -o root -g root -m 644 pad-shell-steam-guard.service $units/
systemd-sysusers $users/pad-shell-steam.conf
systemctl daemon-reload
systemctl enable pad-shell-steam-guard.service
systemctl restart pad-shell-steam-guard.service
