#!/bin/sh
# Install the gamepad code (as root), from the folder this lies in:
#   pkexec sh install-code.sh            remove it: … --remove
# It adds one line before the password to sudo's PAM file and to polkit's
# (made from the system's own in /usr/lib/pam.d when there is none in
# /etc/pam.d); the password stays as it was, also when the service or its
# program is missing.
# (PAD_CODE_PAM: that one file instead, with nothing else done: for a trial.)
set -eu
cd "$(dirname "$0")"
# From the package the files are pacman's: only PAM and the socket are done.
lib=/usr/local/lib/pad-shell packaged=
[ "$(pwd -P)" != /usr/lib/pad-shell ] || { lib=/usr/lib/pad-shell packaged=1; }
units=/etc/systemd/system
state=/var/lib/pad-shell-code
mark=pad-shell-code
line="auth sufficient pam_exec.so quiet seteuid $lib/pad-shell-code pam"

# Whole or not at all: a half-written file would lock sudo out.
write() {
    chmod 644 "$1.pad-shell-new"
    mv -f "$1.pad-shell-new" "$1"
}
without() {
    grep -v "$mark" "$1" > "$1.pad-shell-new" || true
    grep -q '^[^#]*auth' "$1.pad-shell-new" || { rm -f "$1.pad-shell-new"; echo "$1: no auth lines" >&2; exit 1; }
}
pam_off() {
    [ -e "$1" ] || return 0
    # Made by us from the system's own: back to that.
    if [ -e "$state/$(basename "$1").made" ]; then
        without "$1"
        if cmp -s "$1.pad-shell-new" "/usr/lib/pam.d/$(basename "$1")"; then
            rm -f "$1.pad-shell-new" "$1" "$state/$(basename "$1").made"
            return 0
        fi
        rm -f "$1.pad-shell-new"
    fi
    if grep -q "$mark" "$1"; then without "$1"; write "$1"; fi
}
pam_on() {
    without "$1"
    # Before the first auth line.
    awk -v l="$line" '!done && /^[-]?auth[ \t]/ { print l; done = 1 } { print }' "$1.pad-shell-new" > "$1.pad-shell-new2"
    mv -f "$1.pad-shell-new2" "$1.pad-shell-new"
    [ "$(grep -c "$mark" "$1.pad-shell-new")" = 1 ] || { rm -f "$1.pad-shell-new"; echo "$1: not changed" >&2; exit 1; }
    write "$1"
}

if [ -n "${PAD_CODE_PAM:-}" ]; then
    if [ "${1:-}" = --remove ]; then pam_off "$PAD_CODE_PAM"; else pam_on "$PAD_CODE_PAM"; fi
    exit
fi
if [ "${1:-}" = --remove ]; then
    pam_off /etc/pam.d/polkit-1
    pam_off /etc/pam.d/sudo
    systemctl disable --now pad-shell-code.socket || true
    systemctl stop pad-shell-code.service || true
    rm -rf $state
    if [ -z "$packaged" ]; then
        rm -f $lib/pad-shell-code $units/pad-shell-code.socket $units/pad-shell-code.service
        rmdir $lib 2>/dev/null || true
    fi
    systemctl daemon-reload
    exit
fi
if [ -z "$packaged" ]; then
    install -d -o root -g root -m 755 $lib
    install -o root -g root -m 755 pad-shell-code $lib/pad-shell-code
    install -o root -g root -m 644 pad-shell-code.socket pad-shell-code.service $units/
fi
install -d -o root -g root -m 700 $state
[ -e $state/sudo.pam.before ] || cp -p /etc/pam.d/sudo $state/sudo.pam.before
if [ ! -e /etc/pam.d/polkit-1 ] && [ -e /usr/lib/pam.d/polkit-1 ]; then
    cp -p /usr/lib/pam.d/polkit-1 /etc/pam.d/polkit-1.pad-shell-new
    write /etc/pam.d/polkit-1
    touch $state/polkit-1.made
elif [ -e /etc/pam.d/polkit-1 ] && [ ! -e $state/polkit-1.pam.before ]; then
    cp -p /etc/pam.d/polkit-1 $state/polkit-1.pam.before
fi
systemctl daemon-reload
systemctl stop pad-shell-code.service
systemctl enable pad-shell-code.socket
systemctl restart pad-shell-code.socket
# Last: only once all it calls is there.
pam_on /etc/pam.d/sudo
[ ! -e /etc/pam.d/polkit-1 ] || pam_on /etc/pam.d/polkit-1
