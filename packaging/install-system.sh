#!/bin/sh
# Install the program that sets up zram and disk compression (as root),
# from the folder this lies in:
#   pkexec sh install-system.sh          remove it: … --remove
# Nothing is changed by installing it; removing it takes back what it set.
set -eu
cd "$(dirname "$0")"
lib=/usr/local/lib/pad-shell
if [ "${1:-}" = --remove ]; then
    [ ! -x $lib/pad-shell-system ] || $lib/pad-shell-system reset
    rm -f $lib/pad-shell-system
    rmdir $lib 2>/dev/null || true
    exit
fi
install -d -o root -g root -m 755 $lib
install -o root -g root -m 755 pad-shell-system $lib/pad-shell-system
