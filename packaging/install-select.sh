#!/bin/sh
# Install pad-shell's shell chooser as the login (as root), from the folder
# this lies in:   pkexec sh install-select.sh          remove: … --remove
# SDDM logs the user in by itself into the chooser (a file of ours, read
# after CachyOS's own); nothing of CachyOS's is changed, and removing ours
# brings it all back.
set -eu
cd "$(dirname "$0")"
conf=/etc/sddm.conf.d/zzz-pad-shell-select.conf
if [ "${1:-}" = --remove ]; then
    rm -f $conf /usr/share/wayland-sessions/pad-shell-select.desktop /usr/local/bin/pad-shell-select /usr/local/bin/steamos-session-select
    exit
fi
user=$(id -nu "${PKEXEC_UID:-${SUDO_UID:-}}")
[ -n "$user" ] && [ "$user" != root ] || { echo "who is it for?" >&2; exit 1; }
install -o root -g root -m 755 pad-shell-select steamos-session-select /usr/local/bin/
install -o root -g root -m 644 pad-shell-select.desktop /usr/share/wayland-sessions/
install -d -o root -g root -m 755 /etc/sddm.conf.d
printf '[Autologin]\nUser=%s\nSession=pad-shell-select.desktop\nRelogin=true\n' "$user" > $conf.new
chmod 644 $conf.new
mv -f $conf.new $conf
