#!/bin/sh
# libfprint with the secure channel (SDCP) the Ally X's reader wants: without
# it the reader takes a finger and keeps nothing. From libfprint's own branch
# feature/sdcp-v2, with two faults of its keys mended (sdcp-keys.patch).
#   sh build.sh      makes libfprint-2.so.2 beside this
# Needs: git meson ninja gcc glib2-devel libgusb openssl. Again after an
# update that brings a new libcrypto; not needed once libfprint has SDCP.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git clone -q --branch feature/sdcp-v2 https://gitlab.freedesktop.org/libfprint/libfprint.git "$work/src"
cd "$work/src"
git checkout -q 2d7c527
git apply "$here/sdcp-keys.patch"
meson setup b --prefix=/usr --buildtype=release -Dintrospection=false -Ddoc=false -Dinstalled-tests=false \
    -Dgtk-examples=false -Dudev_rules=disabled -Dudev_hwdb=disabled -Ddrivers=egismoc,virtual_sdcp
ninja -C b
meson test -C b fpi-sdcp fpi-device
strip -o "$here/libfprint-2.so.2" b/libfprint/libfprint-2.so.2.0.0
