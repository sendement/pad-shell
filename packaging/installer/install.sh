#!/bin/bash
# pad-shell with Lenta, Polka and kadr on Arch Linux or CachyOS.
#   ./install.sh           the installer's screens
#   ./install.sh --text    the same as plain questions
#   ./install.sh --yes     the suggested answers, no questions
#   … --with a,b --without c   answers given beforehand: lenta polka kadr
#                          steam kernel, and those of pad-shell-setup
# Run it as your own user, from a console or any desktop. It installs packages
# from the distribution and those lying beside it, then runs pad-shell-setup.
set -euo pipefail
export PATH=/usr/bin
cd "$(dirname "$(readlink -f "$0")")"

case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in ru*) ru=1 ;; *) ru= ;; esac
# The bare Linux console has no Cyrillic letters in its usual font.
[ "${TERM:-}" != linux ] || ru=
[ -n "$ru" ] || export LC_MESSAGES=C.UTF-8
t() { if [ -n "$ru" ]; then printf '%s' "$2"; else printf '%s' "$1"; fi; }
say() { printf '  %s\n' "$(t "$1" "$2")"; }
head_() { printf '\n\033[1m%s\033[0m\n' "$(t "$1" "$2")"; }
die() { printf '\033[31m%s\033[0m\n' "$(t "$1" "$2")" >&2; exit 1; }

# The screens (installer/), where there is room for them.
if [ $# = 0 ] && [ -t 0 ] && [ -t 1 ] && [ -x ./pad-shell-install ] && [ "$(id -u)" != 0 ]; then
    c=0; ./pad-shell-install || c=$?
    # 64: not on this terminal.
    [ "$c" = 64 ] || exit "$c"
fi

yes= list= steps= with=, without=, pass=()
while [ $# -gt 0 ]; do
    case "$1" in
    --yes | -y) yes=1; pass+=(--yes) ;;
    --text) ;;
    --steam) with+=steam, ;;
    --no-steam) without+=steam, ;;
    --with) with+="${2:-},"; shift ;;
    --without) without+="${2:-},"; shift ;;
    # For the screens: what fits here, nothing changed; marks between the steps.
    --list) list=1 ;;
    --steps) steps=1 ;;
    -h | --help) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit ;;
    *) die "Unknown: $1" "Не понимаю: $1" ;;
    esac
    shift
done
pass+=(--with "$with" --without "$without")
step() { [ -z "$steps" ] || printf '\n\036%s\n' "$1"; }
[ -z "$list" ] || {
    say() { :; }
    die() { printf 'die|%s\n' "$(t "$1" "$2")"; exit 0; }
}
warn() { if [ -n "$list" ]; then printf 'warn|%s\n' "$(t "$1" "$2")"; else say "$1" "$2"; fi; }
# ask <name> <y|n suggested> <en> <ru>
ask() {
    local a hint name=$1
    shift
    if [ -n "$list" ]; then echo "ask|$name|$1|"; return 0; fi
    case "$with" in *",$name,"*) return 0 ;; esac
    case "$without" in *",$name,"*) return 1 ;; esac
    if [ -n "$yes" ] || [ ! -t 0 ]; then [ "$1" = y ]; return; fi
    if [ "$1" = y ]; then hint=$(t "Y/n" "Д/н"); else hint=$(t "y/N" "д/Н"); fi
    while :; do
        printf '  %s [%s] ' "$(t "$2" "$3")" "$hint"
        read -r a || a=
        case "${a:-$1}" in y* | Y* | д* | Д*) return 0 ;; n* | N* | н* | Н*) return 1 ;; esac
    done
}
has() { pacman -Qq "$1" >/dev/null 2>&1; }

# ---------------------------------------------------------------- may it run here
[ "$(id -u)" != 0 ] || die "Run it as your own user, not as root." "Запустите от своего пользователя, не от root."
[ "$(uname -m)" = x86_64 ] || die "x86-64 only." "Только для x86-64."
command -v pacman >/dev/null || die "This is for Arch Linux and CachyOS." "Это для Arch Linux и CachyOS."
command -v sudo >/dev/null || die "sudo is needed: as root, pacman -S sudo, and give your user the right to use it." "Нужен sudo: от root pacman -S sudo и дайте своему пользователю право на него."
id=$(. /etc/os-release; echo "${ID:-}")
name=$(. /etc/os-release; echo "${PRETTY_NAME:-$ID}")
case "$id" in
arch | cachyos) ;;
*)
    warn "This is $name. It was tried on Arch Linux and CachyOS only." "Это $name. Проверялось только на Arch Linux и CachyOS."
    ask distro n "Go on?" "Продолжить?" || exit 1 ;;
esac
[ ! -d /run/archiso ] || die "This is the installation medium: install the system first, then run this in it." "Это установочный носитель: сначала установите систему, затем запустите это в ней."
(cd packages && sha256sum --quiet -c SHA256SUMS) || die "The packages are damaged: unpack the archive again." "Пакеты повреждены: распакуйте архив заново."
free=$(df --output=avail -k / | tail -1)
[ "$free" -gt 6000000 ] || die "Less than 6 GB are free on the system disk." "На системном диске меньше 6 ГБ свободно."

if [ -n "$list" ]; then
    echo "system|$name"
    echo "device|$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
else printf '\n\033[1mpad-shell\033[0m → %s\n' "$name"; fi

# ---------------------------------------------------------------- what is wanted
pkgs=(
    hyprland xorg-xwayland xdg-desktop-portal-hyprland xdg-desktop-portal-gtk qt6-wayland polkit
    pipewire pipewire-audio pipewire-pulse pipewire-alsa wireplumber rtkit
    networkmanager bluez bluez-utils upower brightnessctl
    kitty noto-fonts noto-fonts-emoji pacman-contrib fakeroot mesa vulkan-icd-loader
)
# Something else may do its part already.
pacman -T power-profiles-daemon >/dev/null && prof= || prof=1
for p in tlp tuned auto-cpufreq; do if has $p; then prof=; fi; done
[ -z "$prof" ] || pkgs+=(power-profiles-daemon)
# A login manager only where there is none.
dm=
for d in sddm plasmalogin gdm greetd lightdm ly lxdm; do if systemctl is-enabled --quiet $d.service 2>/dev/null; then dm=$d; fi; done
[ -n "$dm" ] || pkgs+=(sddm)
for d in /sys/bus/usb/devices/*/; do
    if [ "$(cat "$d/idVendor" 2>/dev/null || true):$(cat "$d/idProduct" 2>/dev/null || true)" = 1c7a:0588 ]; then pkgs+=(fprintd); fi
done

# The ROG Ally: its gamepad has a driver of its own, and only the handheld
# kernel has that. Without it: no rumble, no right ASUS button, and the back
# buttons are one.
deck=
if grep -qi 'ROG.*Ally' /sys/class/dmi/id/product_name 2>/dev/null && ! has linux-cachyos-deckify; then
    if pacman -Si linux-cachyos-deckify >/dev/null 2>&1; then
        if ask kernel y "This is a ROG Ally. Install the handheld kernel too (linux-cachyos-deckify)? Rumble, the right ASUS button and the back buttons need it." "Это ROG Ally. Поставить и ядро для портативок (linux-cachyos-deckify)? Без него нет вибрации, правой кнопки ASUS и задних кнопок."; then
            deck=1; pkgs+=(linux-cachyos-deckify)
        fi
    else
        warn "This is a ROG Ally: rumble, the right ASUS button and the back buttons need a kernel with its driver (hid-asus-ally)." "Это ROG Ally: для вибрации, правой кнопки ASUS и задних кнопок нужно ядро с её драйвером (hid-asus-ally)."
    fi
fi

# Graphics: only the Vulkan drivers, the kernel's part is not touched.
gpu=$(cat /sys/bus/pci/devices/*/uevent | grep -A1 '^PCI_CLASS=3' | sed -n 's/^PCI_ID=\(....\):.*/\1/p' | sort -u | tr '\n' ' ' || true)
vk=()
case " $gpu " in *" 1002 "*) vk+=(vulkan-radeon) ;; esac
case " $gpu " in *" 8086 "*) vk+=(vulkan-intel) ;; esac
case " $gpu " in *" 10DE "*)
    if has nvidia-utils; then vk+=(nvidia-utils)
    else
        warn "An NVIDIA card, and its driver is not installed. This does not install it: see wiki.archlinux.org/title/NVIDIA." "Видеокарта NVIDIA, а драйвер не установлен. Этот установщик его не ставит: см. wiki.archlinux.org/title/NVIDIA."
    fi ;;
esac
[ ${#vk[@]} -gt 0 ] || vk=(vulkan-swrast)
pkgs+=("${vk[@]}")

# Libraries into a Steam game's prefix, from Lenta's menu too.
if has steam || has steam-jupiter-stable; then pkgs+=(protontricks); fi

# Everything of the base, before what is chosen.
base=("${pkgs[@]}")
own=()
for f in packages/*.pkg.tar.zst; do
    # This very version is there: nothing to ask.
    n=${f##*/}; n=${n%-x86_64.pkg.tar.zst}
    if [ -n "$list" ] && [ "$(pacman -Qq 2>/dev/null | grep -cx "${n%-*-*}")" = 1 ] && [ "$(pacman -Q "${n%-*-*}")" = "${n%-*-*} ${n#"${n%-*-*}"-}" ]; then
        case "$n" in lenta-* | polka-*) echo "done|${n%%-*}" ;; kadr-*) echo "done|kadr" ;; esac
        continue
    fi
    case "${f##*/}" in
    lenta-*) ask lenta y "Lenta, the game launcher?" "Лента, запуск игр?" || continue ;;
    polka-*) ask polka y "Polka, the file manager?" "Polka, файловый менеджер?" || continue ;;
    kadr-*) ask kadr y "kadr, screenshots?" "kadr, снимки экрана?" || continue ;;
    esac
    own+=("$f")
done

multilib= steam=
if has steam || has steam-jupiter-stable; then [ -z "$list" ] || echo "done|steam"
elif ask steam y "Install Steam too?" "Поставить и Steam?"; then steam=y; fi
if [ -n "$steam" ]; then
    pkgs+=(steam protontricks)
    for v in "${vk[@]}"; do case "$v" in nvidia-utils) pkgs+=(lib32-nvidia-utils) ;; *) pkgs+=("lib32-$v") ;; esac; done
    pacman-conf --repo-list | grep -qx multilib || multilib=1
fi

if [ -n "$list" ]; then
    echo "need|$(pacman -T "${base[@]}" | grep -vx linux-cachyos-deckify | tr '\n' ' ' || true)"
    exec bash ./pad-shell-setup --list
fi
# (The screens have said it already.)
if [ -z "$steps" ]; then
    head_ "What will be done" "Что будет сделано"
    say "1. The system is brought up to date (pacman -Syu)." "1. Система обновится (pacman -Syu)."
    [ -z "$multilib" ] || say "   Before it the repository multilib is switched on in /etc/pacman.conf, for Steam (a copy is kept)." "   Перед этим в /etc/pacman.conf включится репозиторий multilib, он нужен Steam (копия сохранится)."
    say "2. From the distribution, if missing: ${pkgs[*]}" "2. Из репозиториев, если чего-то нет: ${pkgs[*]}"
    [ -z "$deck" ] || say "   The handheld kernel becomes the default one; yours stays in the boot menu." "   Ядро для портативок станет основным, прежнее останется в меню загрузки."
    say "3. From this folder: $(printf '%s\n' "${own[@]##*/}" | sed 's/-x86_64.*//' | tr '\n' ' ')" "3. Из этой папки: $(printf '%s\n' "${own[@]##*/}" | sed 's/-x86_64.*//' | tr '\n' ' ')"
    say "4. pad-shell-setup: login, Hyprland's config, gamepad code; it asks about each." "4. pad-shell-setup: вход, конфиг Hyprland, код с геймпада; о каждом пункте спросит."
fi
ask begin y "Begin?" "Начинаем?" || exit 0

# ---------------------------------------------------------------- packages
quiet=(); [ -z "$yes" ] || quiet=(--noconfirm)
step system
sudo true
if [ -n "$multilib" ]; then
    sudo cp -p /etc/pacman.conf "/etc/pacman.conf.before-pad-shell"
    if grep -qx '#\[multilib\]' /etc/pacman.conf; then
        sudo sed -i '/^#\[multilib\]$/,/^#Include/s/^#//' /etc/pacman.conf
    else
        printf '\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n' | sudo tee -a /etc/pacman.conf >/dev/null
    fi
    pacman-conf --repo-list | grep -qx multilib || die "multilib could not be switched on." "Не вышло включить multilib."
fi
# Everything at once: a system updated by halves breaks.
sudo pacman -Syu --needed "${quiet[@]}" "${pkgs[@]}"
step programs
sudo pacman -U --needed "${quiet[@]}" "${own[@]}"
if [ -n "$deck" ]; then
    # systemd-boot: the new kernel first, unless something was chosen before.
    # Other loaders have their own order: said below.
    l=/boot/loader/loader.conf
    if sudo test -f $l && sudo test -f /boot/loader/entries/linux-cachyos-deckify.conf; then
        if ! sudo grep -q '^default' $l; then
            sudo cp $l $l.before-pad-shell
            printf '\ndefault linux-cachyos-deckify.conf\n' | sudo tee -a $l >/dev/null
        fi
    fi
    if ! sudo grep -qs '^default linux-cachyos-deckify' $l; then
        say "After the restart choose linux-cachyos-deckify in the boot menu." "После перезагрузки выберите в меню загрузки linux-cachyos-deckify."
    fi
fi
step setup
exec /usr/bin/pad-shell-setup "${pass[@]}"
