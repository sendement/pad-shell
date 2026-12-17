#!/bin/sh
# Install the gamepad code (as root), from the folder this lies in:
#   pkexec sh install-code.sh            remove it: … --remove
# It adds one line to sudo's PAM file, before the password; the password
# stays as it was, also when the service or its program is missing.
# (PAD_CODE_PAM: another file instead, with nothing else done: for a trial.)
set -eu
cd "$(dirname "$0")"
pam=${PAD_CODE_PAM:-/etc/pam.d/sudo}
lib=/usr/local/lib/pad-shell
units=/etc/systemd/system
mark=pad-shell-code
line="auth sufficient pam_exec.so quiet seteuid $lib/pad-shell-code pam"

# Whole or not at all: a half-written file would lock sudo out.
write() {
    chmod 644 "$pam.pad-shell-new"
    mv -f "$pam.pad-shell-new" "$pam"
}
without() {
    grep -v "$mark" "$pam" > "$pam.pad-shell-new" || true
    grep -q '^[^#]*auth' "$pam.pad-shell-new" || { rm -f "$pam.pad-shell-new"; echo "$pam: no auth lines" >&2; exit 1; }
}
pam_off() { if grep -q "$mark" "$pam"; then without; write; fi; }
pam_on() {
    without
    # Before the first auth line.
    awk -v l="$line" '!done && /^[-]?auth[ \t]/ { print l; done = 1 } { print }' "$pam.pad-shell-new" > "$pam.pad-shell-new2"
    mv -f "$pam.pad-shell-new2" "$pam.pad-shell-new"
    [ "$(grep -c "$mark" "$pam.pad-shell-new")" = 1 ] || { rm -f "$pam.pad-shell-new"; echo "$pam: not changed" >&2; exit 1; }
    write
}

if [ "${1:-}" = --remove ]; then
    pam_off
    [ -z "${PAD_CODE_PAM:-}" ] || exit 0
    systemctl disable --now pad-shell-code.socket || true
    systemctl stop pad-shell-code.service || true
    rm -rf $lib/pad-shell-code $units/pad-shell-code.socket $units/pad-shell-code.service /var/lib/pad-shell-code
    rmdir $lib 2>/dev/null || true
    systemctl daemon-reload
    exit
fi
if [ -z "${PAD_CODE_PAM:-}" ]; then
    install -d -o root -g root -m 755 $lib
    install -o root -g root -m 755 pad-shell-code $lib/pad-shell-code
    install -o root -g root -m 644 pad-shell-code.socket pad-shell-code.service $units/
    install -d -o root -g root -m 700 /var/lib/pad-shell-code
    [ -e /var/lib/pad-shell-code/sudo.pam.before ] || cp -p "$pam" /var/lib/pad-shell-code/sudo.pam.before
    systemctl daemon-reload
    systemctl stop pad-shell-code.service
    systemctl enable pad-shell-code.socket
    systemctl restart pad-shell-code.socket
fi
# Last: only once all it calls is there.
pam_on
