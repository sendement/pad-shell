#!/bin/bash
# pad-shell by one command: fetches the installer's archive, checks it and
# starts it. What is given to this goes to install.sh:
#   curl -fsSL https://github.com/sendement/pad-shell/releases/latest/download/get.sh | bash
#   curl -fsSL https://github.com/sendement/pad-shell/releases/latest/download/get.sh | bash -s -- --yes
# All of it is in a function: half a download runs nothing.
main() {
    set -euo pipefail
    export PATH=/usr/bin
    local from=${PAD_SHELL_FROM:-https://github.com/sendement/pad-shell/releases/latest/download} name=pad-shell-installer.tar
    local ru= dir part size have n i a b want pids=()
    case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in ru*) [ "${TERM:-}" = linux ] || ru=1 ;; esac
    t() { if [ -n "$ru" ]; then printf '%s' "$2"; else printf '%s' "$1"; fi; }
    die() { printf '\n\033[31m%s\033[0m\n' "$(t "$1" "$2")" >&2; exit 1; }

    [ "$(id -u)" != 0 ] || die "Run it as your own user, not as root." "Запустите от своего пользователя, не от root."
    [ "$(uname -m)" = x86_64 ] || die "x86-64 only." "Только для x86-64."
    command -v pacman >/dev/null || die "This is for Arch Linux and CachyOS." "Это для Arch Linux и CachyOS."
    [ ! -d /run/archiso ] || die "This is the installation medium: install the system first." "Это установочный носитель: сначала установите систему."

    dir=${XDG_CACHE_HOME:-$HOME/.cache}/pad-shell-installer
    mkdir -p "$dir"
    cd "$dir"
    want=$(curl -fsSL --retry 3 "$from/$name.sha256" | cut -d' ' -f1) || die "No connection to the server, try again later." "Нет связи с сервером, попробуйте позже."
    [[ $want =~ ^[0-9a-f]{64}$ ]] || die "The server answered something strange." "Сервер ответил что-то странное."

    right() { [ -f "$name" ] && [ "$(sha256sum "$name" | cut -d' ' -f1)" = "$want" ]; }
    if ! right; then
        # Parts left from another version are of no use.
        [ "$(cat want 2>/dev/null || true)" = "$want" ] || rm -f part.*
        printf '%s' "$want" > want
        # In parts at once: some networks slow each connection down. (One byte
        # asked for tells the size, and whether parts are given at all.)
        size=$(curl -fsSL --retry 3 -r 0-0 -o /dev/null -D - "$from/$name" | tr -d '\r' | sed -n 's/^[Cc]ontent-[Rr]ange: bytes 0-0\///p' | tail -1) || size=
        if [[ $size =~ ^[0-9]+$ ]]; then
            n=8 part=$(((size + 7) / 8))
            for ((i = 0; i < n; i++)); do
                a=$((i * part)) b=$(((i + 1) * part - 1))
                [ $b -lt "$size" ] || b=$((size - 1))
                (
                    for try in 1 2 3 4 5 6; do
                        have=$(stat -c %s part.$i 2>/dev/null || echo 0)
                        [ "$have" -lt $((b - a + 1)) ] || exit 0
                        curl -fsL --connect-timeout 20 --speed-limit 1 --speed-time 30 -r $((a + have))-$b "$from/$name" >> part.$i || sleep $try
                    done
                    [ "$(stat -c %s part.$i 2>/dev/null || echo 0)" = $((b - a + 1)) ]
                ) &
                pids+=($!)
            done
            trap 'kill "${pids[@]}" 2>/dev/null' EXIT
            while :; do
                have=$(cat part.* 2>/dev/null | wc -c) || true
                printf '\r  pad-shell: %d / %d %s ' $((have / 1048576)) $((size / 1048576)) "$(t MiB МиБ)"
                [ -n "$(jobs -rp)" ] || break
                sleep 1
            done
            trap - EXIT
            for i in "${pids[@]}"; do wait "$i" || die "The download broke off. Run it again: it goes on from there." "Загрузка прервалась. Запустите ещё раз: она продолжится."; done
            for ((i = 0; i < n; i++)); do cat part.$i; done > "$name"
            rm -f part.*
            echo
        else
            curl -fL --retry 3 -o "$name" "$from/$name" || die "The download broke off, try again." "Загрузка прервалась, попробуйте ещё раз."
        fi
        right || { rm -f "$name"; die "The archive came damaged, run it again." "Архив скачался повреждённым, запустите ещё раз."; }
    fi

    rm -rf new
    mkdir new
    tar -xf "$name" -C new --strip-components=1
    rm -rf installer
    mv new installer
    cd installer
    # This itself comes by the pipe: the answers are the terminal's.
    if (: < /dev/tty) 2>/dev/null; then exec ./install.sh "$@" < /dev/tty; fi
    [ $# -gt 0 ] || die "No terminal to ask on: add  -s -- --yes" "Нет терминала для вопросов: добавьте  -s -- --yes"
    exec ./install.sh "$@"
}
main "$@"
