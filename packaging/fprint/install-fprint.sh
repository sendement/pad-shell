#!/bin/sh
# The fingerprint reader of the ROG Xbox Ally X (Egis 1c7a:0588): as root, from
# the folder this lies in, with libfprint-2.so.2 made by build.sh beside it.
#   sh install-fprint.sh            back to the system's library: … --remove
# The system's own packages stay as they are: fprintd alone is told to take
# this library, and with it gone or unfit only the finger stops working.
set -eu
cd "$(dirname "$0")"
lib=/usr/local/lib/pad-shell/fprint packaged=
[ "$(pwd -P)" != /usr/lib/pad-shell/fprint ] || { lib=/usr/lib/pad-shell/fprint packaged=1; }
conf=/etc/systemd/system/fprintd.service.d
if [ "${1:-}" = --remove ]; then
    rm -f $conf/pad-shell.conf
    [ -n "$packaged" ] || rm -f $lib/libfprint-2.so.2
    rmdir $conf $lib 2>/dev/null || true
else
    install -d -o root -g root -m 755 $conf
    if [ -z "$packaged" ]; then
        install -d -o root -g root -m 755 /usr/local/lib/pad-shell $lib
        # Whole or not at all: the running service has the old one open.
        install -o root -g root -m 755 libfprint-2.so.2 $lib/libfprint-2.so.2.new
        mv -f $lib/libfprint-2.so.2.new $lib/libfprint-2.so.2
    fi
    printf '[Service]\nEnvironment=LD_LIBRARY_PATH=%s\n' $lib > $conf/pad-shell.conf
    chmod 644 $conf/pad-shell.conf
fi
systemctl daemon-reload
systemctl try-restart fprintd
