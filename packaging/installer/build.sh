#!/bin/bash
# Makes the installer: one archive with the packages and install.sh in it.
#   packaging/installer/build.sh [folder]      (./dist by default)
# pad-shell is built from the working tree (what git knows of), the others from
# their latest releases' sources: all for any x86-64, not for this machine.
set -euo pipefail
root=$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)
out=${1:-$root/dist}
ver=$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")
[ -f "$root/packaging/fprint/libfprint-2.so.2" ] || { echo "first: sh packaging/fprint/build.sh" >&2; exit 1; }
work=${PAD_SHELL_BUILD:-$root/target/installer}
# (What cargo fetched stays for the next time.)
mkdir -p "$work"
find "$work" -mindepth 1 -maxdepth 1 ! -name src -exec rm -rf {} +
rm -rf "$work/src/pad-shell"
mkdir -p "$work/src/pad-shell" "$out"
top=pad-shell-installer-$ver
mkdir -p "$work/$top/packages"

(cd "$root" && { git ls-files -co --exclude-standard; echo packaging/fprint/libfprint-2.so.2; } | while read -r f; do [ ! -f "$f" ] || printf '%s\n' "$f"; done | tar -cf - -T -) | tar -xf - -C "$work/src/pad-shell"
cp "$root"/packaging/arch/* "$work/"
# makepkg.conf of CachyOS says "native": such a program falls on an older
# processor (SIGILL). (With a file of our own its makepkg.conf.d is not read.)
conf=$root/target/installer-any.conf
sed -E 's/-march=native/-march=x86-64 -mtune=generic/; /^(RUSTFLAGS|MAKEFLAGS)=/d' /etc/makepkg.conf > "$conf"
printf 'RUSTFLAGS="-C opt-level=3"\nMAKEFLAGS="-j%s"\nPACKAGER="Sendem <18467008+sendement@users.noreply.github.com>"\n' "$(nproc)" >> "$conf"
# Built at a neutral place: makepkg notes the folder in the package.
at=/tmp/pad-shell-build
mkdir -p $at
# (--nodeps: what it needs to run need not be on this machine.)
make_in() { # folder, more for makepkg
    local d=$1
    shift
    bwrap --dev-bind / / --bind "$d" $at --chdir $at env CARGO_HOME=$at/cargo-home PKGDEST=$at/out BUILDDIR=$at SRCDEST=$at \
        makepkg --config "$conf" -f --nodeps "$@"
    # (Counted, not -q: grep leaving early would look like bsdtar failing.)
    [ "$(bsdtar -xOf "$d"/out/*.pkg.tar.zst | grep -acF "$HOME" || true)" = 0 ] || { echo "the package names $HOME" >&2; exit 1; }
}
mkdir -p "$work/out"
make_in "$work" --noextract
cp "$work"/out/*.pkg.tar.zst "$work/$top/packages/"
for r in lenta polka kadr; do
    tag=$(gh api "repos/sendement/$r/releases/latest" --jq .tag_name)
    d=$root/target/installer-others/$r-$tag
    # Built once for each release. (Their tests ran when they were released.)
    if ! ls "$d"/out/*.pkg.tar.zst >/dev/null 2>&1; then
        mkdir -p "$d/out"
        for f in $(gh api "repos/sendement/$r/contents/packaging/arch" --jq '.[].name'); do
            gh api "repos/sendement/$r/contents/packaging/arch/$f" -H 'Accept: application/vnd.github.raw' > "$d/$f"
        done
        [ "v$(sed -n 's/^pkgver=//p' "$d/PKGBUILD")" = "$tag" ] || { echo "$r: PKGBUILD is not of $tag" >&2; exit 1; }
        make_in "$d" --nocheck
    fi
    cp "$d"/out/*.pkg.tar.zst "$work/$top/packages/"
done
rmdir $at
(cd "$work/$top/packages" && sha256sum -- *.pkg.tar.zst > SHA256SUMS)
install -m755 "$root/packaging/installer/install.sh" "$work/$top/install.sh"
# (Asked before the package is there.)
install -m755 "$root/packaging/pad-shell-setup" "$work/$top/pad-shell-setup"
install -m755 "$work/src/pad-shell/target/release/pad-shell-install" "$work/$top/pad-shell-install"
[ "$(grep -acF "$HOME" "$work/$top/pad-shell-install" || true)" = 0 ] || { echo "the installer names $HOME" >&2; exit 1; }
tar -C "$work" --owner=0 --group=0 -cf "$out/$top.tar" "$top"
(cd "$out" && sha256sum "$top.tar" > "$top.tar.sha256" && ls -lh "$top.tar")
# For a release: get.sh asks for these names, whatever the version.
mkdir -p "$out/release"
ln -f "$out/$top.tar" "$out/release/pad-shell-installer.tar"
install -m755 "$root/packaging/installer/get.sh" "$out/release/get.sh"
(cd "$out/release" && sha256sum pad-shell-installer.tar > pad-shell-installer.tar.sha256)
